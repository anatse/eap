//! Talking to an OCI registry over the Distribution API (`agent-images-and-run-journal` D2).
//!
//! The platform never stores an image: it asks the registry whether the manifest at a digest is there, with the registry's own
//! credentials. The address always comes from the caller (a `Registry` catalog entity), never from here.

use std::time::Duration;

/// `Accept` for a manifest HEAD: OCI index and manifest, Docker manifest list and v2. A registry answers 404 or 406 to a request that
/// accepts none of what it holds.
const MANIFEST_ACCEPT: &str = "application/vnd.oci.image.index.v1+json, application/vnd.oci.image.manifest.v1+json, \
     application/vnd.docker.distribution.manifest.list.v2+json, application/vnd.docker.distribution.manifest.v2+json";

/// The name the platform gives itself to a token service that asks for one (OAuth2 `client_id`).
const OAUTH2_CLIENT_ID: &str = "enterprise-git-platform";

const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone)]
pub struct Credentials {
    pub username: String,
    pub password: String,
}

/// How the registry hands out a token (`registry-bearer-auth` BA-D1): set by an administrator in the settings of the registry, never learned
/// from the answer of a registry. `Basic` sends the credentials of the registry to the token service, `Anonymous` sends none.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LoginKind {
    /// `GET` with the credentials of the registry as Basic.
    Basic,
    /// `POST` of a form with `grant_type=password` and the credentials of the registry (`registry-auth-followups` FU-D3).
    OAuth2,
    Anonymous,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TokenLogin {
    pub kind: LoginKind,
    pub url: String,
    pub field: String,
}

impl TokenLogin {
    /// The login a `Registry` body names, if it names one (the fields are checked when the registry is saved; the type is read in any case).
    pub fn from_registry_body(body: &serde_json::Value) -> Option<TokenLogin> {
        let kind = match body.get("login_type")?.as_str()?.to_ascii_lowercase().as_str() {
            "basic" => LoginKind::Basic,
            "oauth2" => LoginKind::OAuth2,
            "anonymous" => LoginKind::Anonymous,
            _ => return None,
        };
        let url = body.get("login_url")?.as_str()?.to_owned();
        let default_field = if kind == LoginKind::OAuth2 { "access_token" } else { "token" };
        let field = body.get("token_field").and_then(serde_json::Value::as_str).unwrap_or(default_field).to_owned();
        Some(TokenLogin { kind, url, field })
    }
}

/// What the platform brings to a registry: the credentials of the registry (a Basic registry, or the token service of a token registry)
/// and how to get a token if the registry asks for one.
#[derive(Clone, Copy, Default)]
pub struct Access<'a> {
    pub credentials: Option<&'a Credentials>,
    pub login: Option<&'a TokenLogin>,
}

/// Why the registry did not confirm a manifest; the text is shown to the person registering the image.
#[derive(Debug, PartialEq, Eq)]
pub enum RegistryError {
    NotFound(String),
    Unauthorized(String),
    /// The registry wants a Bearer token from a token service (GHCR, Docker Hub, Harbor) and its settings do not say where to get one.
    TokenAuthUnsupported(String),
    Unreachable(String),
    Other(String),
}

impl std::fmt::Display for RegistryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (RegistryError::NotFound(m) | RegistryError::Unauthorized(m) | RegistryError::TokenAuthUnsupported(m) | RegistryError::Unreachable(m) | RegistryError::Other(m)) = self;
        f.write_str(m)
    }
}

/// An image reference taken apart: `harbor.corp:5000/agents/rust:1.98@sha256:..` is host `harbor.corp:5000`, repository
/// `agents/rust`, digest `sha256:..`.
#[derive(Debug, PartialEq, Eq)]
pub struct ImageReference {
    pub host: String,
    pub repository: String,
    pub digest: String,
}

pub fn parse_reference(reference: &str) -> Option<ImageReference> {
    let (name, digest) = reference.split_once('@')?;
    let (host, path) = name.split_once('/')?;
    // A tag, if any, follows the last '/': `agents/rust:1.98`.
    let repository = match path.rsplit_once(':') {
        Some((repository, tag)) if !tag.contains('/') => repository,
        _ => path,
    };
    (!host.is_empty() && !repository.is_empty() && digest.starts_with("sha256:")).then(|| ImageReference { host: host.to_owned(), repository: repository.to_owned(), digest: digest.to_owned() })
}

pub fn client() -> reqwest::Client {
    reqwest::Client::builder().timeout(REQUEST_TIMEOUT).build().unwrap_or_default()
}

/// `HEAD /v2/<repository>/manifests/<reference>` -- the digest the registry holds for it. `reference` is a digest or a tag; for a tag the
/// answer is the digest the tag points at now.
pub async fn head_manifest(client: &reqwest::Client, base_url: &str, repository: &str, reference: &str, access: Access<'_>) -> Result<String, RegistryError> {
    let url = format!("{}/v2/{repository}/manifests/{reference}", base_url.trim_end_matches('/'));
    let response = fetch(client, base_url, &url, true, access, &format!("repository:{repository}:pull")).await?;
    let status = response.status();
    match status.as_u16() {
        200 => {
            let held = response.headers().get("docker-content-digest").and_then(|value| value.to_str().ok()).map(str::to_owned);
            match held {
                Some(digest) if reference.starts_with("sha256:") && digest != reference => Err(RegistryError::Other(format!("registry answered with digest {digest} for {reference}"))),
                Some(digest) => Ok(digest),
                None if reference.starts_with("sha256:") => Ok(reference.to_owned()),
                None => Err(RegistryError::Other(format!("registry did not say which digest the tag {reference} points at (no Docker-Content-Digest header)"))),
            }
        }
        404 => Err(RegistryError::NotFound(format!("manifest {reference} of {repository} is not in the registry {base_url}"))),
        401 | 403 => Err(auth_error(base_url, access.credentials)),
        other => Err(RegistryError::Other(format!("registry {base_url} answered {other} to the manifest request"))),
    }
}

/// How long a token of a token service is kept (`registry-auth-followups` FU-D2): the time the service names (60 s if it names none), at most
/// [`MAX_TOKEN_LIFETIME`], less [`TOKEN_SKEW`] so a token is not used in its last seconds. A token that would live no longer than the skew is not kept.
const MAX_TOKEN_LIFETIME: Duration = Duration::from_secs(300);
const DEFAULT_TOKEN_LIFETIME: u64 = 60;
const TOKEN_SKEW: Duration = Duration::from_secs(10);
const MAX_CACHED_TOKENS: usize = 256;

fn token_lifetime(expires_in: Option<u64>) -> Option<Duration> {
    let named = Duration::from_secs(expires_in.unwrap_or(DEFAULT_TOKEN_LIFETIME)).min(MAX_TOKEN_LIFETIME);
    named.checked_sub(TOKEN_SKEW).filter(|kept| !kept.is_zero())
}

/// What a token is good for: this registry, this token service and field, this user, THIS password (as a SHA-256, never the password itself) and
/// this scope. Anything else asks the service again.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct TokenKey {
    registry: String,
    login_url: String,
    field: String,
    kind: LoginKind,
    username: String,
    password_hash: [u8; 32],
    scope: String,
}

impl TokenKey {
    fn new(base_url: &str, login: &TokenLogin, credentials: Option<&Credentials>, scope: &str) -> TokenKey {
        use sha2::Digest;
        // An anonymous login sends no credentials, so they are no part of what its token is good for.
        let credentials = credentials.filter(|_| login.kind != LoginKind::Anonymous);
        TokenKey {
            registry: base_url.trim_end_matches('/').to_owned(),
            login_url: login.url.clone(),
            field: login.field.clone(),
            kind: login.kind,
            username: credentials.map(|c| c.username.clone()).unwrap_or_default(),
            password_hash: sha2::Sha256::digest(credentials.map(|c| c.password.as_str()).unwrap_or_default().as_bytes()).into(),
            scope: scope.to_owned(),
        }
    }
}

struct CachedToken {
    token: String,
    stored: std::time::Instant,
    until: std::time::Instant,
}

/// Tokens in the memory of this process, nowhere else: not on disk, not in the database, not in a log.
struct TokenCache {
    entries: std::sync::Mutex<std::collections::HashMap<TokenKey, CachedToken>>,
    capacity: usize,
}

impl TokenCache {
    fn new(capacity: usize) -> TokenCache {
        TokenCache { entries: std::sync::Mutex::new(std::collections::HashMap::new()), capacity }
    }

    fn get(&self, key: &TokenKey) -> Option<String> {
        let entries = self.entries.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        entries.get(key).filter(|cached| cached.until > std::time::Instant::now()).map(|cached| cached.token.clone())
    }

    fn put(&self, key: TokenKey, token: String, lifetime: Duration) {
        let now = std::time::Instant::now();
        let mut entries = self.entries.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if entries.len() >= self.capacity && !entries.contains_key(&key) {
            entries.retain(|_, cached| cached.until > now);
            while entries.len() >= self.capacity {
                let Some(oldest) = entries.iter().min_by_key(|(_, cached)| cached.stored).map(|(key, _)| key.clone()) else { break };
                entries.remove(&oldest);
            }
        }
        entries.insert(key, CachedToken { token, stored: now, until: now + lifetime });
    }

    fn forget(&self, key: &TokenKey) {
        self.entries.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(key);
    }
}

static TOKENS: std::sync::LazyLock<TokenCache> = std::sync::LazyLock::new(|| TokenCache::new(MAX_CACHED_TOKENS));

/// One request to the registry. It goes out with the Basic credentials of the registry, if there are any; a `401` with a `Bearer` challenge
/// is answered by one token from the token service the settings of the registry name, and the request is repeated once with that token
/// (`registry-bearer-auth` BA-D2). `default_scope` is asked for when the challenge names none. The token is dropped when the call returns.
async fn fetch(client: &reqwest::Client, base_url: &str, url: &str, head: bool, access: Access<'_>, default_scope: &str) -> Result<reqwest::Response, RegistryError> {
    let send = |bearer: Option<&str>| {
        let mut request = if head { client.head(url).header(reqwest::header::ACCEPT, MANIFEST_ACCEPT) } else { client.get(url) };
        match (bearer, access.credentials) {
            (Some(token), _) => request = request.bearer_auth(token),
            (None, Some(credentials)) => request = request.basic_auth(&credentials.username, Some(&credentials.password)),
            (None, None) => {}
        }
        async move { request.send().await.map_err(|e| RegistryError::Unreachable(format!("registry {base_url} did not answer: {}", e.without_url()))) }
    };
    let response = send(None).await?;
    if !matches!(response.status().as_u16(), 401 | 403) {
        return Ok(response);
    }
    let Some(challenge) = bearer_challenge(response.headers()) else {
        return Ok(response);
    };
    let challenge_scope = challenge.scope.clone();
    let Some(login) = access.login else {
        return Err(RegistryError::TokenAuthUnsupported(format!(
            "registry {base_url} wants a token from a token service: set login_type and login_url in the settings of the registry"
        )));
    };
    let scope = challenge_scope.as_deref().unwrap_or(default_scope);
    // A token the service gave a moment ago for exactly this registry, service, user, password and scope. The registry may still refuse it (it can
    // end earlier than the service said): that token is dropped and one new token is asked for, as if there had been none.
    let key = TokenKey::new(base_url, login, access.credentials, scope);
    if let Some(kept) = TOKENS.get(&key) {
        let retried = send(Some(&kept)).await?;
        if !matches!(retried.status().as_u16(), 401 | 403) {
            return Ok(retried);
        }
        TOKENS.forget(&key);
    }
    let (token, expires_in) = fetch_token(client, login, access.credentials, scope, challenge.service.as_deref()).await?;
    let retried = send(Some(&token)).await?;
    if matches!(retried.status().as_u16(), 401 | 403) {
        return Err(RegistryError::Unauthorized(format!("registry {base_url} did not accept the token of the token service (does it give the scope {scope}?)")));
    }
    // Kept only now that the registry has taken it.
    if let Some(lifetime) = token_lifetime(expires_in) {
        TOKENS.put(key, token, lifetime);
    }
    Ok(retried)
}

/// What the platform reads from a `Bearer` challenge: the scope asked for and the name of the service. Not the `realm`: that is where the registry
/// says to go, and the platform goes where its settings say.
struct Challenge {
    scope: Option<String>,
    service: Option<String>,
}

fn challenge_parameter(challenge: &str, name: &str) -> Option<String> {
    challenge.split_once(&format!("{name}=\"")).and_then(|(_, rest)| rest.split_once('"')).map(|(value, _)| value.to_owned()).filter(|value| !value.is_empty())
}

/// `Some` if the answer is a `Bearer` challenge, `None` for any other answer.
fn bearer_challenge(headers: &reqwest::header::HeaderMap) -> Option<Challenge> {
    let challenge = headers.get(reqwest::header::WWW_AUTHENTICATE)?.to_str().ok()?;
    if !challenge.trim_start().to_ascii_lowercase().starts_with("bearer") {
        return None;
    }
    Some(Challenge { scope: challenge_parameter(challenge, "scope"), service: challenge_parameter(challenge, "service") })
}

/// The token of one login. `basic` is `GET login_url` (with `scope` added if the address has none) with Basic credentials, `anonymous` the same
/// with none, `oauth2` is `POST login_url` of a form (`grant_type=password`, the credentials, `service`, `client_id`, `scope`) -- the password goes in
/// the body, never in the address. The token is the string in the field of the JSON answer. The address is the one in the settings of the registry;
/// `service` is only a name in the form (the registry's own, else the one in the address).
async fn fetch_token(client: &reqwest::Client, login: &TokenLogin, credentials: Option<&Credentials>, scope: &str, service_name: Option<&str>) -> Result<(String, Option<u64>), RegistryError> {
    let mut url = reqwest::Url::parse(&login.url).map_err(|_| RegistryError::Other("login_url of the registry is not an address".to_owned()))?;
    let service = match url.port() {
        Some(port) => format!("{}:{port}", url.host_str().unwrap_or_default()),
        None => url.host_str().unwrap_or_default().to_owned(),
    };
    let request = match login.kind {
        LoginKind::OAuth2 => {
            let Some(credentials) = credentials else {
                return Err(RegistryError::Unauthorized(format!("token service {service} needs credentials: set a secret on the registry")));
            };
            let service_name = service_name.map(str::to_owned).or_else(|| url.query_pairs().find(|(name, _)| name == "service").map(|(_, value)| value.into_owned())).unwrap_or_default();
            client.post(url).form(&[
                ("grant_type", "password"),
                ("username", credentials.username.as_str()),
                ("password", credentials.password.as_str()),
                ("service", service_name.as_str()),
                ("client_id", OAUTH2_CLIENT_ID),
                ("scope", scope),
            ])
        }
        LoginKind::Basic | LoginKind::Anonymous => {
            if !url.query_pairs().any(|(name, _)| name == "scope") {
                url.query_pairs_mut().append_pair("scope", scope);
            }
            let mut request = client.get(url);
            if login.kind == LoginKind::Basic {
                let Some(credentials) = credentials else {
                    return Err(RegistryError::Unauthorized(format!("token service {service} needs credentials: set a secret on the registry")));
                };
                request = request.basic_auth(&credentials.username, Some(&credentials.password));
            }
            request
        }
    };
    let response = request.send().await.map_err(|e| RegistryError::Unreachable(format!("token service {service} did not answer: {}", e.without_url())))?;
    match response.status().as_u16() {
        200 => {}
        401 | 403 if login.kind != LoginKind::Anonymous => return Err(RegistryError::Unauthorized(format!("token service {service} rejected the credentials of the registry"))),
        401 | 403 => return Err(RegistryError::Unauthorized(format!("token service {service} gave no token to an anonymous login: the repository is private, or the registry needs credentials (login_type basic)"))),
        other => return Err(RegistryError::Other(format!("token service {service} answered {other}"))),
    }
    let body: serde_json::Value = response.json().await.map_err(|_| RegistryError::Other(format!("token service {service} did not answer with JSON")))?;
    match body.get(&login.field).and_then(serde_json::Value::as_str).filter(|token| !token.is_empty()) {
        Some(token) => Ok((token.to_owned(), body.get("expires_in").and_then(serde_json::Value::as_u64))),
        None => Err(RegistryError::Other(format!("token service {service} answered without the field {} (token_field of the registry)", login.field))),
    }
}

/// Why a registry refused without a token challenge: wrong credentials, or none given.
fn auth_error(base_url: &str, credentials: Option<&Credentials>) -> RegistryError {
    if credentials.is_some() {
        RegistryError::Unauthorized(format!("registry {base_url} rejected the credentials"))
    } else {
        RegistryError::Unauthorized(format!("registry {base_url} needs credentials: set a secret on the registry"))
    }
}

/// What a search returns and how much of it: the limits are the platform's, the caller may only ask for less (REQ-ARI-007).
#[derive(Clone, Copy, Debug)]
pub struct SearchLimits {
    pub max_repositories: usize,
    pub max_tags_per_repository: usize,
}

impl SearchLimits {
    pub const MAX: SearchLimits = SearchLimits { max_repositories: 200, max_tags_per_repository: 100 };

    pub fn capped(requested_repositories: Option<usize>, requested_tags: Option<usize>) -> SearchLimits {
        SearchLimits {
            max_repositories: requested_repositories.map_or(Self::MAX.max_repositories, |n| n.clamp(1, Self::MAX.max_repositories)),
            max_tags_per_repository: requested_tags.map_or(Self::MAX.max_tags_per_repository, |n| n.clamp(1, Self::MAX.max_tags_per_repository)),
        }
    }
}

/// The page address a `Link: <...>; rel="next"` header names, as a path and query on the same registry.
fn next_page(headers: &reqwest::header::HeaderMap) -> Option<String> {
    let link = headers.get(reqwest::header::LINK)?.to_str().ok()?;
    let target = link.split(';').next()?.trim().trim_start_matches('<').trim_end_matches('>');
    target.starts_with("/v2/").then(|| target.to_owned())
}

/// The path and limits for one paged list of registry names.
struct NameList {
    first_path: String,
    field: String,
    max: usize,
    scope: String,
    what: String,
}

/// One list of names the registry serves page by page (`/v2/_catalog`, `/v2/<name>/tags/list`): at most the requested number, and whether there
/// were more.
async fn list_names(client: &reqwest::Client, base_url: &str, access: Access<'_>, request: NameList) -> Result<(Vec<String>, bool), RegistryError> {
    let mut names: Vec<String> = Vec::new();
    let mut path = Some(request.first_path);
    while let Some(current) = path {
        let response = fetch(client, base_url, &format!("{}{current}", base_url.trim_end_matches('/')), false, access, &request.scope).await?;
        match response.status().as_u16() {
            200 => {}
            404 => return Err(RegistryError::NotFound(format!("registry {base_url} does not serve {}", request.what))),
            401 | 403 => return Err(auth_error(base_url, access.credentials)),
            other => return Err(RegistryError::Other(format!("registry {base_url} answered {other} to the request for {}", request.what))),
        }
        let next = next_page(response.headers());
        let body: serde_json::Value = response.json().await.map_err(|e| RegistryError::Other(format!("registry {base_url} sent {} that is not JSON: {}", request.what, e.without_url())))?;
        names.extend(body.get(&request.field).and_then(serde_json::Value::as_array).into_iter().flatten().filter_map(serde_json::Value::as_str).map(str::to_owned));
        if names.len() > request.max {
            names.truncate(request.max);
            return Ok((names, true));
        }
        path = next;
    }
    Ok((names, false))
}

/// The repositories of a registry through its catalog API (`GET /v2/_catalog`), paged. A registry that does not serve it (GHCR, Docker Hub,
/// part of Harbor/ECR) answers 404 or refuses: the message then says to list repository names by hand instead.
pub async fn list_repositories(client: &reqwest::Client, base_url: &str, access: Access<'_>, max: usize) -> Result<(Vec<String>, bool), RegistryError> {
    list_names(client, base_url, access, NameList { first_path: "/v2/_catalog?n=100".to_owned(), field: "repositories".to_owned(), max, scope: "registry:catalog:*".to_owned(), what: "its repository catalog (set use_catalog_api to false and list repository names)".to_owned() }).await
}

/// The tags of one repository (`GET /v2/<name>/tags/list`), paged.
pub async fn list_tags(client: &reqwest::Client, base_url: &str, repository: &str, access: Access<'_>, max: usize) -> Result<(Vec<String>, bool), RegistryError> {
    list_names(client, base_url, access, NameList { first_path: format!("/v2/{repository}/tags/list?n=100"), field: "tags".to_owned(), max, scope: format!("repository:{repository}:pull"), what: format!("the tags of {repository}") }).await
}

/// `agents/*`-style names: `*` is any part of the name, everything else is itself.
pub fn repository_matches(pattern: &str, name: &str) -> bool {
    let mut escaped = String::from("^");
    for (index, part) in pattern.split('*').enumerate() {
        if index > 0 {
            escaped.push_str(".*");
        }
        escaped.push_str(&regex::escape(part));
    }
    escaped.push('$');
    regex::Regex::new(&escaped).is_ok_and(|re| re.is_match(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item<T>(items: &[T], index: usize) -> &T {
        items.get(index).expect("the expected test item is present")
    }

    #[test]
    fn a_repository_pattern_means_any_part_for_a_star_and_the_name_otherwise() {
        assert!(repository_matches("agents/*", "agents/rust"));
        assert!(repository_matches("agents/*", "agents/team/rust"));
        assert!(!repository_matches("agents/*", "platform/agents/rust"));
        assert!(repository_matches("platform/worker-*", "platform/worker-a"));
        assert!(!repository_matches("platform/worker-*", "platform/other"));
        assert!(repository_matches("agents/rust", "agents/rust"));
        assert!(!repository_matches("agents/rust", "agents/rusty"));
        assert!(!repository_matches("a.b", "axb"), "a dot in a name is a dot, not any character");
    }

    #[test]
    fn a_reference_is_taken_apart_into_host_repository_and_digest() {
        let digest = format!("sha256:{}", "ab".repeat(32));
        assert_eq!(
            parse_reference(&format!("harbor.corp:5000/agents/rust:1.98@{digest}")),
            Some(ImageReference { host: "harbor.corp:5000".into(), repository: "agents/rust".into(), digest: digest.clone() })
        );
        assert_eq!(parse_reference(&format!("harbor.corp/rust@{digest}")).map(|r| r.repository), Some("rust".into()));
        assert_eq!(parse_reference("harbor.corp/agents/rust:1.98"), None, "no digest");
        assert_eq!(parse_reference(&format!("rust@{digest}")), None, "no host");
    }

    use super::test_registry::{TestRegistry, PASSWORD, USER};
    use super::token_service::{Mode, TokenIssuer, TokenService};

    fn login(basic: bool, url: String, field: &str) -> TokenLogin {
        TokenLogin { kind: if basic { LoginKind::Basic } else { LoginKind::Anonymous }, url, field: field.to_owned() }
    }

    fn credentials(password: &str) -> Credentials {
        Credentials { username: USER.to_owned(), password: password.to_owned() }
    }

    /// A registry that asks for tokens, with its token service beside it (the registry names that service as its realm too).
    async fn token_registry(required: Option<(&str, &str)>, field: &str) -> (TestRegistry, TokenService, String) {
        let issuer = TokenIssuer::new();
        let service = TokenService::start(&issuer, required, field).await;
        let registry = TestRegistry::start_with_tokens(&issuer, &service.url()).await;
        let digest = registry.push_image("agents/node", Some("1.0"), "payload", false).await;
        (registry, service, digest)
    }

    /// REQ-ARI-009: a registry that asks for a token is read with the token of the service its settings name -- the manifest, the catalog and
    /// the tags -- and the token is asked for again on every call.
    #[tokio::test]
    async fn a_registry_that_asks_for_a_token_is_read_with_a_token_from_the_service_in_its_settings() {
        let (registry, service, digest) = token_registry(Some((USER, PASSWORD)), "token").await;
        let client = client();
        let creds = credentials(PASSWORD);
        let login = login(true, service.url(), "token");
        let access = Access { credentials: Some(&creds), login: Some(&login) };

        let held = head_manifest(&client, &registry.url(), "agents/node", &digest, access).await.expect("the manifest is read with a token");
        assert_eq!(held, digest);
        let (repositories, _) = list_repositories(&client, &registry.url(), access, 50).await.expect("the catalog is read with a token");
        assert!(repositories.contains(&"agents/node".to_owned()), "{repositories:?}");
        let (tags, _) = list_tags(&client, &registry.url(), "agents/node", access, 50).await.expect("the tags are read with a token");
        assert_eq!(tags, vec!["1.0".to_owned()]);

        let hits = service.hits();
        assert_eq!(hits.len(), 2, "the tags reuse the token of the manifest (same scope); the catalog has its own: {hits:?}");
        assert!(hits.iter().all(|hit| hit.basic.as_deref() == Some(format!("{USER}:{PASSWORD}").as_str())), "a basic login sends the credentials of the registry");
        assert_eq!(item(&hits, 0).scopes, vec!["repository:agents/node:pull".to_owned()], "the scope of the challenge is asked for");
        assert_eq!(item(&hits, 1).scopes, vec!["registry:catalog:*".to_owned()]);
    }

    /// An anonymous login sends no credentials, and a scope already in the address is the one asked for (not asked twice).
    #[tokio::test]
    async fn an_anonymous_login_sends_no_credentials_and_keeps_the_scope_of_the_address() {
        let (registry, service, digest) = token_registry(None, "access_token").await;
        let client = client();
        let creds = credentials(PASSWORD);

        let plain = login(false, service.url(), "access_token");
        let access = Access { credentials: Some(&creds), login: Some(&plain) };
        head_manifest(&client, &registry.url(), "agents/node", &digest, access).await.expect("an anonymous token reads a public repository");
        let hits = service.hits();
        assert_eq!(hits.len(), 1);
        assert_eq!(item(&hits, 0).basic, None, "anonymous means no Authorization header, even when the registry has a secret");

        let with_scope = login(false, format!("{}?service=test-registry&scope=repository:agents/node:pull", service.url()), "access_token");
        head_manifest(&client, &registry.url(), "agents/node", &digest, Access { credentials: None, login: Some(&with_scope) }).await.expect("test fixture operation succeeds");
        assert_eq!(item(&service.hits(), 1).scopes, vec!["repository:agents/node:pull".to_owned()], "the scope of the address is not added a second time");
    }

    /// Each way the token path fails says its own reason, and none of them says a password or a token.
    #[tokio::test]
    async fn each_failure_of_the_token_path_has_its_own_reason_and_leaks_no_secret() {
        let (registry, service, digest) = token_registry(Some((USER, PASSWORD)), "token").await;
        let client = client();
        let wrong = credentials("not-the-password");
        let right = credentials(PASSWORD);
        let good = login(true, service.url(), "token");
        let base = registry.url();
        let run = |creds: &Credentials, login: &TokenLogin| {
            let (client, base, digest) = (client.clone(), base.clone(), digest.clone());
            let (creds, login) = (creds.clone(), login.clone());
            async move { head_manifest(&client, &base, "agents/node", &digest, Access { credentials: Some(&creds), login: Some(&login) }).await }
        };

        // The token service refuses the password.
        let refused = run(&wrong, &good).await.expect_err("the operation is refused");
        assert!(matches!(refused, RegistryError::Unauthorized(_)), "{refused:?}");
        assert!(refused.to_string().contains("token service") && refused.to_string().contains("rejected the credentials"), "{refused}");

        // The token service is not there.
        let closed = std::net::TcpListener::bind("127.0.0.1:0").expect("test fixture operation succeeds");
        let gone = format!("http://127.0.0.1:{}/token", closed.local_addr().expect("test fixture operation succeeds").port());
        drop(closed);
        let unreachable = run(&right, &login(true, gone, "token")).await.expect_err("the operation is refused");
        assert!(matches!(unreachable, RegistryError::Unreachable(_)), "{unreachable:?}");
        assert!(unreachable.to_string().contains("token service 127.0.0.1"), "{unreachable}");

        // The answer has no such field.
        let no_field = run(&right, &login(true, service.url(), "access_token")).await.expect_err("the operation is refused");
        assert!(matches!(no_field, RegistryError::Other(_)), "{no_field:?}");
        assert!(no_field.to_string().contains("access_token"), "the message names the field that is missing: {no_field}");

        // The service forbids it outright.
        service.set_mode(Mode::Refuse);
        let forbidden = run(&right, &good).await.expect_err("the operation is refused");
        assert!(matches!(forbidden, RegistryError::Unauthorized(_)) && forbidden.to_string().contains("token service"), "{forbidden:?}");

        // A token without the scope: the registry refuses it, and the platform asks for a token once, not again.
        service.set_mode(Mode::NoAccess);
        let before = service.hits().len();
        let no_scope = run(&right, &good).await.expect_err("the operation is refused");
        assert!(matches!(no_scope, RegistryError::Unauthorized(_)), "{no_scope:?}");
        assert!(no_scope.to_string().contains("did not accept the token"), "{no_scope}");
        assert_eq!(service.hits().len() - before, 1, "one try to get a token per request, no loop");

        // A registry that asks for a token and has no address for it in its settings: the message says what to set, and no service is called.
        service.set_mode(Mode::Issue);
        let before = service.hits().len();
        let none = head_manifest(&client, &base, "agents/node", &digest, Access { credentials: Some(&right), login: None }).await.expect_err("the operation is refused");
        assert!(matches!(none, RegistryError::TokenAuthUnsupported(_)), "{none:?}");
        assert!(none.to_string().contains("set login_type and login_url"), "{none}");
        assert_eq!(service.hits().len(), before);

        let issued: Vec<String> = service.hits().into_iter().filter_map(|hit| hit.issued).collect();
        assert!(!issued.is_empty());
        for text in [&refused, &unreachable, &no_field, &forbidden, &no_scope, &none].map(ToString::to_string) {
            assert!(!text.contains(PASSWORD) && !text.contains("not-the-password"), "a password in an error: {text}");
            assert!(issued.iter().all(|token| !text.contains(token.as_str())), "a token in an error: {text}");
        }
    }

    /// registry-bearer-auth 2.1: the real thing, not the service of the tests above. Docker Hub and GHCR hand out anonymous tokens for public
    /// images; the address of each service is the one a person writes in the settings of the registry. Run by hand:
    /// `cargo test -p server a_public_registry_is_read_with_an_anonymous_token -- --ignored --nocapture`.
    #[tokio::test]
    #[ignore = "needs the internet"]
    async fn a_public_registry_is_read_with_an_anonymous_token_from_its_real_token_service() {
        let client = client();
        let hub = login(false, "https://auth.docker.io/token?service=registry.docker.io".to_owned(), "token");
        let ghcr = login(false, "https://ghcr.io/token?service=ghcr.io".to_owned(), "token");

        let hub_digest = head_manifest(&client, "https://registry-1.docker.io", "library/alpine", "3.20", Access { credentials: None, login: Some(&hub) }).await.expect("Docker Hub, anonymous token");
        let ghcr_digest = head_manifest(&client, "https://ghcr.io", "actions/actions-runner", "latest", Access { credentials: None, login: Some(&ghcr) }).await.expect("GHCR, anonymous token");
        println!("docker hub library/alpine:3.20 -> {hub_digest}\nghcr actions/actions-runner:latest -> {ghcr_digest}");
        for digest in [&hub_digest, &ghcr_digest] {
            assert!(digest.strip_prefix("sha256:").is_some_and(|hex| hex.len() == 64), "{digest}");
        }
        let (tags, _) = list_tags(&client, "https://registry-1.docker.io", "library/alpine", Access { credentials: None, login: Some(&hub) }, 20).await.expect("the tags of a public repository");
        assert_eq!(tags.len(), 20, "the first 20 tags, cut at the limit asked: {tags:?}");

        // Without the settings the platform says what to set (and sends nothing anywhere); with the other service's address the registry refuses the token.
        let bare = head_manifest(&client, "https://registry-1.docker.io", "library/alpine", "3.20", Access::default()).await.expect_err("the operation is refused");
        assert!(matches!(bare, RegistryError::TokenAuthUnsupported(_)) && bare.to_string().contains("set login_type and login_url"), "{bare}");
        let wrong = head_manifest(&client, "https://registry-1.docker.io", "library/alpine", "3.20", Access { credentials: None, login: Some(&ghcr) }).await.expect_err("the operation is refused");
        assert!(matches!(wrong, RegistryError::Unauthorized(_)), "{wrong:?}");
        println!("without settings: {bare}\nwith the wrong service: {wrong}");
    }

    /// registry-auth-followups 1.1 (FU-D1): the refusals of the token service say what was asked and what to change -- an anonymous login is not
    /// told that "the credentials of the registry" were rejected, a broken service gives its status code, and a basic login with no secret says so
    /// without calling the service.
    #[tokio::test]
    async fn the_refusals_of_the_token_service_say_what_was_asked_and_what_to_change() {
        let (registry, service, digest) = token_registry(Some((USER, PASSWORD)), "token").await;
        let client = client();
        let base = registry.url();
        let anonymous = login(false, service.url(), "token");
        let basic = login(true, service.url(), "token");
        let right = credentials(PASSWORD);
        let head = |creds: Option<&Credentials>, login: &TokenLogin| {
            let (client, base, digest) = (client.clone(), base.clone(), digest.clone());
            let (creds, login) = (creds.cloned(), login.clone());
            async move { head_manifest(&client, &base, "agents/node", &digest, Access { credentials: creds.as_ref(), login: Some(&login) }).await }
        };

        // The service wants a password and the login is anonymous: the text is about the anonymous login, not about credentials that were not sent.
        let refused = head(None, &anonymous).await.expect_err("the operation is refused");
        assert!(matches!(refused, RegistryError::Unauthorized(_)), "{refused:?}");
        assert!(refused.to_string().contains("anonymous login") && refused.to_string().contains("login_type basic"), "{refused}");
        assert!(!refused.to_string().contains("credentials of the registry"), "{refused}");
        // A wrong password is still the credentials that were rejected.
        let wrong = head(Some(&credentials("not-the-password")), &basic).await.expect_err("the operation is refused");
        assert!(wrong.to_string().contains("rejected the credentials of the registry"), "{wrong}");

        // A basic login with no secret: the text says to set one, and the service is not called.
        let before = service.hits().len();
        let no_secret = head(None, &basic).await.expect_err("the operation is refused");
        assert!(matches!(no_secret, RegistryError::Unauthorized(_)), "{no_secret:?}");
        assert!(no_secret.to_string().contains("needs credentials: set a secret on the registry"), "{no_secret}");
        assert_eq!(service.hits().len() - before, 0, "the service is not asked without credentials");

        // A broken service: its status code, and not "rejected".
        service.set_mode(Mode::Fail);
        let broken = head(Some(&right), &basic).await.expect_err("the operation is refused");
        assert!(matches!(broken, RegistryError::Other(_)), "{broken:?}");
        assert!(broken.to_string().contains("answered 500") && !broken.to_string().contains("rejected"), "{broken}");
    }

    /// registry-auth-followups 2.1 (FU-D3): an OAuth2 login is a `POST` of a form -- the password in the body and not in the address, the service
    /// named by the registry's own challenge and not by the address -- and reads the manifest, the catalog and the tags like the others.
    #[tokio::test]
    async fn an_oauth2_login_posts_a_form_and_reads_the_registry_with_the_token() {
        let issuer = TokenIssuer::new();
        let service = TokenService::start(&issuer, Some((USER, PASSWORD)), "access_token").await.oauth2();
        let registry = TestRegistry::start_with_tokens(&issuer, &service.url()).await;
        let digest = registry.push_image("agents/node", Some("1.0"), "oauth2", false).await;
        let client = client();
        let (right, wrong) = (credentials(PASSWORD), credentials("not-the-password"));
        // The address names another service, which the registry does not: the form carries the one the registry asked for.
        let settings = TokenLogin { kind: LoginKind::OAuth2, url: format!("{}?service=somebody-else", service.url()), field: "access_token".to_owned() };
        let access = Access { credentials: Some(&right), login: Some(&settings) };

        assert_eq!(head_manifest(&client, &registry.url(), "agents/node", &digest, access).await.expect("the manifest through an OAuth2 token"), digest);
        let (repositories, _) = list_repositories(&client, &registry.url(), access, 50).await.expect("the catalog");
        assert!(repositories.contains(&"agents/node".to_owned()), "{repositories:?}");
        let (tags, _) = list_tags(&client, &registry.url(), "agents/node", access, 50).await.expect("the tags");
        assert_eq!(tags, vec!["1.0".to_owned()]);

        let hits = service.hits();
        assert_eq!(hits.len(), 2, "{hits:?}");
        assert!(hits.iter().all(|hit| hit.method == "POST"), "an OAuth2 login never sends a GET: {hits:?}");
        let field = |hit: &super::token_service::Hit, name: &str| hit.form.iter().find(|(key, _)| key == name).map(|(_, value)| value.clone());
        assert_eq!(field(item(&hits, 0), "grant_type").as_deref(), Some("password"));
        assert_eq!((field(item(&hits, 0), "username").as_deref(), field(item(&hits, 0), "password").as_deref()), (Some(USER), Some(PASSWORD)), "the credentials are in the form");
        assert_eq!(field(item(&hits, 0), "service").as_deref(), Some(super::token_service::SERVICE), "the service is the registry's own, not the address's");
        assert_eq!(field(item(&hits, 0), "client_id").as_deref(), Some(OAUTH2_CLIENT_ID));
        assert_eq!(field(item(&hits, 0), "scope").as_deref(), Some("repository:agents/node:pull"));
        assert_eq!(field(item(&hits, 1), "scope").as_deref(), Some("registry:catalog:*"));
        assert!(hits.iter().all(|hit| hit.basic.is_none() && !format!("{:?}", hit.query).contains(PASSWORD)), "the password is neither a header nor in the address: {hits:?}");

        // A wrong password, and a service whose answer lacks the field.
        let refused = head_manifest(&client, &registry.url(), "agents/node", &digest, Access { credentials: Some(&wrong), login: Some(&settings) }).await.expect_err("the operation is refused");
        assert!(matches!(refused, RegistryError::Unauthorized(_)) && refused.to_string().contains("rejected the credentials"), "{refused:?}");
        assert!(!refused.to_string().contains("not-the-password"), "{refused}");
        let other_field = TokenLogin { field: "token".to_owned(), ..settings.clone() };
        let missing = head_manifest(&client, &registry.url(), "agents/node", &digest, Access { credentials: Some(&right), login: Some(&other_field) }).await.expect_err("the operation is refused");
        assert!(matches!(missing, RegistryError::Other(_)) && missing.to_string().contains("the field token"), "{missing:?}");
        // Without a secret the service is not asked.
        let before = service.hits().len();
        let none = head_manifest(&client, &registry.url(), "agents/node", &digest, Access { credentials: None, login: Some(&settings) }).await.expect_err("the operation is refused");
        assert!(none.to_string().contains("needs credentials"), "{none}");
        assert_eq!(service.hits().len(), before);
    }

    /// The type of a login is read in any case, and the default field of an OAuth2 login is `access_token`.
    #[test]
    fn a_login_is_read_from_the_body_of_a_registry_in_any_case_with_the_default_field_of_its_type() {
        let body = |extra: serde_json::Value| {
            let mut body = serde_json::json!({"url": "https://r.example", "login_url": "https://auth.example/token"});
            body.as_object_mut().expect("test fixture operation succeeds").extend(extra.as_object().expect("test fixture operation succeeds").clone());
            body
        };
        let kind = |extra: serde_json::Value| TokenLogin::from_registry_body(&body(extra)).map(|login| (login.kind, login.field));
        assert_eq!(kind(serde_json::json!({"login_type": "Basic"})), Some((LoginKind::Basic, "token".to_owned())));
        assert_eq!(kind(serde_json::json!({"login_type": "ANONYMOUS"})), Some((LoginKind::Anonymous, "token".to_owned())));
        assert_eq!(kind(serde_json::json!({"login_type": "OAuth2"})), Some((LoginKind::OAuth2, "access_token".to_owned())));
        assert_eq!(kind(serde_json::json!({"login_type": "oauth2", "token_field": "jwt"})), Some((LoginKind::OAuth2, "jwt".to_owned())));
        assert_eq!(kind(serde_json::json!({"login_type": "kerberos"})), None);
        assert_eq!(TokenLogin::from_registry_body(&serde_json::json!({"url": "https://r.example"})), None);
    }

    /// registry-auth-followups 3.1 (FU-D2): a token is kept for the time the service names and for nobody else -- not for another scope, another
    /// service, another user, another password -- and is dropped when the registry will not take it.
    #[tokio::test]
    async fn a_token_is_kept_for_the_time_the_service_names_and_for_nobody_else() {
        let issuer = TokenIssuer::new();
        let service = TokenService::start(&issuer, Some((USER, PASSWORD)), "token").await;
        let registry = TestRegistry::start_with_tokens(&issuer, &service.url()).await;
        let digest = registry.push_image("agents/node", Some("1.0"), "cache", false).await;
        let client = client();
        let (right, wrong) = (credentials(PASSWORD), credentials("not-the-password"));
        let settings = login(true, service.url(), "token");
        let head = |creds: &Credentials, settings: &TokenLogin| {
            let (client, base, digest) = (client.clone(), registry.url(), digest.clone());
            let (creds, settings) = (creds.clone(), settings.clone());
            async move { head_manifest(&client, &base, "agents/node", &digest, Access { credentials: Some(&creds), login: Some(&settings) }).await }
        };
        service.set_expires_in(TOKEN_SKEW.as_secs() + 2);

        // Within its life the token serves the next call of the same scope, and only that scope.
        head(&right, &settings).await.expect("first call");
        head(&right, &settings).await.expect("second call");
        assert_eq!(service.hits().len(), 1, "the second call used the token of the first");
        list_repositories(&client, &registry.url(), Access { credentials: Some(&right), login: Some(&settings) }, 10).await.expect("the catalog is another scope");
        assert_eq!(service.hits().len(), 2, "another scope asks the service");

        // Another password is not served from the token of the right one: the service is asked, and refuses.
        let refused = head(&wrong, &settings).await.expect_err("the operation is refused");
        assert!(matches!(refused, RegistryError::Unauthorized(_)) && refused.to_string().contains("rejected the credentials"), "{refused:?}");
        assert_eq!(service.hits().len(), 3);
        // Another service (same registry, same user and password) is asked too.
        let other = TokenService::start(&issuer, Some((USER, PASSWORD)), "token").await;
        head(&right, &login(true, other.url(), "token")).await.expect("the other service gives its own token");
        assert_eq!(other.hits().len(), 1);

        // After its life the token is gone.
        tokio::time::sleep(Duration::from_millis(2300)).await;
        head(&right, &settings).await.expect("after the life of the token");
        assert_eq!(service.hits().len(), 4, "an expired token is not used");

        // A service that names a life no longer than the skew gets no cache.
        let brief = TokenService::start(&issuer, Some((USER, PASSWORD)), "token").await;
        brief.set_expires_in(TOKEN_SKEW.as_secs());
        let brief_login = login(true, brief.url(), "token");
        head(&right, &brief_login).await.expect("test fixture operation succeeds");
        head(&right, &brief_login).await.expect("test fixture operation succeeds");
        assert_eq!(brief.hits().len(), 2, "a token that would live no longer than the skew is not kept");
    }

    /// A token the registry refuses -- one that was kept, or one that is new -- is not kept, and costs at most one new token per call.
    #[tokio::test]
    async fn a_token_the_registry_refuses_is_replaced_once_and_never_kept() {
        let issuer = TokenIssuer::new();
        let service = TokenService::start(&issuer, Some((USER, PASSWORD)), "token").await;
        let registry = TestRegistry::start_with_tokens(&issuer, &service.url()).await;
        let digest = registry.push_image("agents/node", Some("1.0"), "replace", false).await;
        let client = client();
        let right = credentials(PASSWORD);
        let settings = login(true, service.url(), "token");
        let key = TokenKey::new(&registry.url(), &settings, Some(&right), "repository:agents/node:pull");
        let base = registry.url();
        let head = || head_manifest(&client, &base, "agents/node", &digest, Access { credentials: Some(&right), login: Some(&settings) });

        // A kept token that the registry will not take: dropped, one new token, the call succeeds.
        TOKENS.put(key.clone(), "not-a-token".to_owned(), Duration::from_secs(60));
        head().await.expect("the kept token is replaced");
        assert_eq!(service.hits().len(), 1, "one new token");
        assert_ne!(TOKENS.get(&key).as_deref(), Some("not-a-token"), "the refused token is gone");

        // A service that gives tokens the registry refuses: one try, an error, nothing kept -- no loop.
        TOKENS.forget(&key);
        service.set_mode(Mode::NoAccess);
        TOKENS.put(key.clone(), "not-a-token".to_owned(), Duration::from_secs(60));
        let before = service.hits().len();
        let refused = head().await.expect_err("the operation is refused");
        assert!(matches!(refused, RegistryError::Unauthorized(_)) && refused.to_string().contains("did not accept the token"), "{refused:?}");
        assert_eq!(service.hits().len() - before, 1, "a refused kept token and a refused new token cost one request to the service");
        assert_eq!(TOKENS.get(&key), None, "a token the registry refused is not kept");
        head().await.expect_err("the operation is refused");
        assert_eq!(service.hits().len() - before, 2, "and the next call asks again");
    }

    #[test]
    fn a_kept_token_is_good_for_one_registry_service_user_password_and_scope_and_the_key_holds_no_password() {
        let base = TokenKey::new("https://r.example/", &TokenLogin { kind: LoginKind::Basic, url: "https://a.example/token".into(), field: "token".into() }, Some(&credentials("pw-1")), "repository:a:pull");
        let login = |url: &str, field: &str, kind| TokenLogin { kind, url: url.into(), field: field.into() };
        let same = TokenKey::new("https://r.example", &login("https://a.example/token", "token", LoginKind::Basic), Some(&credentials("pw-1")), "repository:a:pull");
        assert_eq!(base, same, "a slash at the end of the address is not another registry");
        for (what, other) in [
            ("password", TokenKey::new("https://r.example", &login("https://a.example/token", "token", LoginKind::Basic), Some(&credentials("pw-2")), "repository:a:pull")),
            ("scope", TokenKey::new("https://r.example", &login("https://a.example/token", "token", LoginKind::Basic), Some(&credentials("pw-1")), "repository:b:pull")),
            ("service", TokenKey::new("https://r.example", &login("https://b.example/token", "token", LoginKind::Basic), Some(&credentials("pw-1")), "repository:a:pull")),
            ("field", TokenKey::new("https://r.example", &login("https://a.example/token", "jwt", LoginKind::Basic), Some(&credentials("pw-1")), "repository:a:pull")),
            ("kind", TokenKey::new("https://r.example", &login("https://a.example/token", "token", LoginKind::OAuth2), Some(&credentials("pw-1")), "repository:a:pull")),
            ("registry", TokenKey::new("https://s.example", &login("https://a.example/token", "token", LoginKind::Basic), Some(&credentials("pw-1")), "repository:a:pull")),
            ("user", TokenKey::new("https://r.example", &login("https://a.example/token", "token", LoginKind::Basic), Some(&Credentials { username: "other".into(), password: "pw-1".into() }), "repository:a:pull")),
        ] {
            assert_ne!(base, other, "another {what} is another key");
        }
        assert!(!format!("{base:?}").contains("pw-1"), "the key holds the password only as a hash: {base:?}");
        // An anonymous login sends no credentials: they are no part of its key.
        let anon = login("https://a.example/token", "token", LoginKind::Anonymous);
        assert_eq!(TokenKey::new("https://r.example", &anon, Some(&credentials("x")), "s"), TokenKey::new("https://r.example", &anon, None, "s"));
    }

    #[test]
    fn a_kept_token_lives_as_long_as_the_service_says_up_to_five_minutes_less_a_skew() {
        assert_eq!(token_lifetime(Some(300)), Some(Duration::from_secs(290)));
        assert_eq!(token_lifetime(Some(100_000)), Some(Duration::from_secs(290)), "never longer than five minutes");
        assert_eq!(token_lifetime(None), Some(Duration::from_secs(50)), "sixty seconds if the service says nothing");
        assert_eq!(token_lifetime(Some(11)), Some(Duration::from_secs(1)));
        assert_eq!(token_lifetime(Some(10)), None, "no longer than the skew: not kept");
        assert_eq!(token_lifetime(Some(0)), None);
    }

    #[test]
    fn the_cache_holds_at_most_its_capacity_dropping_the_ended_first_and_then_the_oldest() {
        let cache = TokenCache::new(3);
        let key = |n: u32| TokenKey::new("https://r.example", &TokenLogin { kind: LoginKind::Anonymous, url: "https://a.example/t".into(), field: "token".into() }, None, &format!("scope-{n}"));
        let live = Duration::from_secs(60);
        cache.put(key(1), "t1".into(), live);
        cache.put(key(2), "t2".into(), Duration::from_millis(1));
        cache.put(key(3), "t3".into(), live);
        std::thread::sleep(Duration::from_millis(5));
        assert_eq!(cache.get(&key(2)), None, "an ended token is not served");
        cache.put(key(4), "t4".into(), live);
        assert_eq!((cache.get(&key(1)).as_deref(), cache.get(&key(3)).as_deref(), cache.get(&key(4)).as_deref()), (Some("t1"), Some("t3"), Some("t4")), "the ended one made room, though it was not the oldest");
        cache.put(key(5), "t5".into(), live);
        assert_eq!(cache.get(&key(1)), None, "then the oldest goes");
        assert_eq!(cache.entries.lock().expect("test fixture operation succeeds").len(), 3);
        for n in 10..40 {
            cache.put(key(n), "t".into(), live);
        }
        assert_eq!(cache.entries.lock().expect("test fixture operation succeeds").len(), 3, "never more than the capacity");
        assert_eq!(MAX_CACHED_TOKENS, 256);
    }

    /// The address of the token service comes from the settings of the registry, never from the answer of the registry: a registry that
    /// names another service in its challenge does not get the password sent there.
    #[tokio::test]
    async fn the_token_service_named_by_the_registry_is_never_called() {
        let issuer = TokenIssuer::new();
        let decoy = TokenService::start(&issuer, None, "token").await;
        let real = TokenService::start(&issuer, Some((USER, PASSWORD)), "token").await;
        let registry = TestRegistry::start_with_tokens(&issuer, &decoy.url()).await;
        let digest = registry.push_image("agents/node", None, "payload", false).await;
        let creds = credentials(PASSWORD);
        let settings = login(true, real.url(), "token");
        let before = decoy.hits().len();

        head_manifest(&client(), &registry.url(), "agents/node", &digest, Access { credentials: Some(&creds), login: Some(&settings) }).await.expect("the service in the settings gives the token");
        assert_eq!(real.hits().len(), 1);
        assert_eq!(decoy.hits().len(), before, "the service the registry named got no request: {:?}", decoy.hits());
    }
}

/// A real `distribution` registry in a container, for tests that must not talk to a stub that answers 200 to everything
/// (`agent-images-and-run-journal` 1.2). It needs `podman`, like the other tests here need Postgres. Content is pushed through the
/// registry's own HTTP API, so no image and no container CLI beyond `podman run` is involved.
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
pub(crate) mod test_registry {
    use sha2::Digest;
    use std::process::Command;

    /// The htpasswd entry for [`USER`]/[`PASSWORD`] (bcrypt). A fixture credential, used by no real registry.
    const HTPASSWD: &str = "puller:$2b$05$13HvDYx.X//DxOVtGcKc2.kbQutKIT3DYHROe.rU.GOKiLLxjdCGW\n";
    pub(crate) const USER: &str = "puller";
    pub(crate) const PASSWORD: &str = "secret-pw";

    pub(crate) struct TestRegistry {
        name: String,
        pub(crate) port: u16,
        _auth_dir: Option<tempfile::TempDir>,
        /// Set for a registry that asks for tokens: pushing goes through a token minted here.
        issuer: Option<std::sync::Arc<super::token_service::TokenIssuer>>,
    }

    impl Drop for TestRegistry {
        fn drop(&mut self) {
            let _ = Command::new("podman").args(["rm", "-f", &self.name]).output();
        }
    }

    impl TestRegistry {
        /// Starts a registry on a free local port; with `password` it asks for [`USER`]/[`PASSWORD`].
        pub(crate) async fn start(password: bool) -> Self {
            let auth_dir = password.then(|| {
                let dir = tempfile::tempdir().unwrap();
                std::fs::write(dir.path().join("htpasswd"), HTPASSWD).unwrap();
                dir
            });
            let auth_args: Vec<String> = if auth_dir.is_some() {
                ["-e", "REGISTRY_AUTH=htpasswd", "-e", "REGISTRY_AUTH_HTPASSWD_REALM=test", "-e", "REGISTRY_AUTH_HTPASSWD_PATH=/auth/htpasswd"].map(str::to_owned).to_vec()
            } else {
                Vec::new()
            };
            Self::launch(auth_dir, auth_args, None).await
        }

        /// Starts a registry that asks for a token signed by `issuer` and names `realm` as the place to get it. `realm` is only what the
        /// registry says in its challenge: the tests point it at a service the platform must not call.
        pub(crate) async fn start_with_tokens(issuer: &std::sync::Arc<super::token_service::TokenIssuer>, realm: &str) -> Self {
            let args = [
                "-e", "REGISTRY_AUTH=token",
                "-e", &format!("REGISTRY_AUTH_TOKEN_REALM={realm}"),
                "-e", &format!("REGISTRY_AUTH_TOKEN_SERVICE={}", super::token_service::SERVICE),
                "-e", &format!("REGISTRY_AUTH_TOKEN_ISSUER={}", super::token_service::ISSUER),
                "-e", "REGISTRY_AUTH_TOKEN_ROOTCERTBUNDLE=/auth/cert.pem",
            ]
            .map(str::to_owned)
            .to_vec();
            Self::launch(None, args, Some(issuer.clone())).await
        }

        async fn launch(auth_dir: Option<tempfile::TempDir>, auth_args: Vec<String>, issuer: Option<std::sync::Arc<super::token_service::TokenIssuer>>) -> Self {
            let name = format!("egp-test-registry-{}", uuid::Uuid::new_v4().simple());
            let mut run = Command::new("podman");
            run.args(["run", "-d", "--rm", "--name", &name, "-p", "127.0.0.1::5000", "-e", "REGISTRY_STORAGE_DELETE_ENABLED=true"]);
            if let Some(dir) = &auth_dir {
                run.args(["-v", &format!("{}:/auth:Z", dir.path().display())]);
            }
            if let Some(issuer) = &issuer {
                run.args(["-v", &format!("{}:/auth:Z", issuer.dir().display())]);
            }
            run.args(&auth_args);
            let started = run.arg("docker.io/library/registry:2").output().expect("podman is needed for registry tests");
            assert!(started.status.success(), "podman run registry:2 failed: {}", String::from_utf8_lossy(&started.stderr));
            let mapped = Command::new("podman").args(["port", &name, "5000"]).output().unwrap();
            let port: u16 = String::from_utf8_lossy(&mapped.stdout).lines().next().and_then(|line| line.rsplit(':').next()).and_then(|port| port.trim().parse().ok()).expect("the registry's mapped port");
            let registry = Self { name, port, _auth_dir: auth_dir, issuer };
            let client = reqwest::Client::new();
            for _ in 0..50 {
                if client.get(format!("{}/v2/", registry.url())).send().await.is_ok() {
                    return registry;
                }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            panic!("the registry container did not come up on port {port}");
        }

        pub(crate) fn url(&self) -> String {
            format!("http://127.0.0.1:{}", self.port)
        }

        /// `127.0.0.1:<port>`: the host an image reference into this registry names.
        pub(crate) fn host(&self) -> String {
            format!("127.0.0.1:{}", self.port)
        }

        /// Pushes a small OCI image (an empty config and one layer made of `payload`) as `repository`, optionally tagged, and
        /// returns the manifest's digest. Different payloads make different digests.
        pub(crate) async fn push_image(&self, repository: &str, tag: Option<&str>, payload: &str, password: bool) -> String {
            let client = reqwest::Client::new();
            let bearer = self.issuer.as_ref().map(|issuer| issuer.mint(&[serde_json::json!({"type": "repository", "name": repository, "actions": ["pull", "push"]})]));
            let auth = |request: reqwest::RequestBuilder| match &bearer {
                Some(token) => request.bearer_auth(token),
                None if password => request.basic_auth(USER, Some(PASSWORD)),
                None => request,
            };
            let config = b"{}".to_vec();
            let layer = payload.as_bytes().to_vec();
            for blob in [&config, &layer] {
                let digest = format!("sha256:{}", hex(&sha2::Sha256::digest(blob)));
                let started = auth(client.post(format!("{}/v2/{repository}/blobs/uploads/", self.url()))).send().await.unwrap();
                assert_eq!(started.status().as_u16(), 202, "start of blob upload");
                let location = started.headers().get("location").unwrap().to_str().unwrap().to_owned();
                let location = if location.starts_with("http") { location } else { format!("{}{location}", self.url()) };
                let separator = if location.contains('?') { '&' } else { '?' };
                let done = auth(client.put(format!("{location}{separator}digest={digest}"))).body(blob.clone()).send().await.unwrap();
                assert_eq!(done.status().as_u16(), 201, "blob upload: {}", done.text().await.unwrap_or_default());
            }
            let manifest = serde_json::json!({
                "schemaVersion": 2,
                "mediaType": "application/vnd.oci.image.manifest.v1+json",
                "config": {"mediaType": "application/vnd.oci.image.config.v1+json", "digest": format!("sha256:{}", hex(&sha2::Sha256::digest(&config))), "size": config.len()},
                "layers": [{"mediaType": "application/vnd.oci.image.layer.v1.tar", "digest": format!("sha256:{}", hex(&sha2::Sha256::digest(&layer))), "size": layer.len()}],
            });
            let bytes = serde_json::to_vec(&manifest).unwrap();
            let digest = format!("sha256:{}", hex(&sha2::Sha256::digest(&bytes)));
            let reference = tag.unwrap_or(&digest);
            let put = auth(client.put(format!("{}/v2/{repository}/manifests/{reference}", self.url())))
                .header("content-type", "application/vnd.oci.image.manifest.v1+json")
                .body(bytes)
                .send()
                .await
                .unwrap();
            assert_eq!(put.status().as_u16(), 201, "manifest push: {}", put.text().await.unwrap_or_default());
            digest
        }

        /// Removes a manifest by digest, as `docker` would after a garbage-collecting cleanup.
        pub(crate) async fn delete_manifest(&self, repository: &str, digest: &str, password: bool) {
            let request = reqwest::Client::new().delete(format!("{}/v2/{repository}/manifests/{digest}", self.url()));
            let request = if password { request.basic_auth(USER, Some(PASSWORD)) } else { request };
            assert_eq!(request.send().await.unwrap().status().as_u16(), 202, "manifest delete");
        }
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }
}

/// A token service for the tests: the real thing a `distribution` registry with `REGISTRY_AUTH=token` trusts (a JWT signed with a key whose
/// certificate the registry holds), and a strict one -- it answers `401` to a wrong password, and keeps a record of every request so a test
/// can say who was asked and who was not.
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
pub(crate) mod token_service {
    use base64::Engine;
    use std::io::Write;
    use std::process::{Command, Stdio};
    use std::sync::{Arc, Mutex};

    pub(crate) const SERVICE: &str = "test-registry";
    pub(crate) const ISSUER: &str = "test-issuer";

    /// The key and certificate the registry trusts, made with `openssl`.
    pub(crate) struct TokenIssuer {
        dir: tempfile::TempDir,
        kid: String,
    }

    impl TokenIssuer {
        pub(crate) fn new() -> Arc<Self> {
            let dir = tempfile::tempdir().unwrap();
            let (key, cert) = (dir.path().join("key.pem"), dir.path().join("cert.pem"));
            let made = Command::new("openssl")
                .args(["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2", "-subj", "/CN=test-issuer", "-keyout"])
                .arg(&key)
                .arg("-out")
                .arg(&cert)
                .output()
                .expect("openssl is needed for token registry tests");
            assert!(made.status.success(), "openssl req: {}", String::from_utf8_lossy(&made.stderr));
            // The key id `distribution` looks the certificate up by (libtrust): the first 30 bytes of the SHA-256 of the DER public key, in base32,
            // in groups of four joined by colons.
            let public = Command::new("sh")
                .arg("-c")
                .arg(format!("openssl x509 -in {} -pubkey -noout | openssl pkey -pubin -outform DER", cert.display()))
                .output()
                .unwrap();
            assert!(public.status.success(), "openssl pkey: {}", String::from_utf8_lossy(&public.stderr));
            let hash = <sha2::Sha256 as sha2::Digest>::digest(&public.stdout);
            let kid = base32(hash.get(..30).expect("SHA-256 digest has at least 30 bytes")).as_bytes().chunks(4).map(|group| std::str::from_utf8(group).unwrap()).collect::<Vec<_>>().join(":");
            Arc::new(Self { dir, kid })
        }

        pub(crate) fn dir(&self) -> &std::path::Path {
            self.dir.path()
        }

        /// A token for `access` (`{"type","name","actions"}` entries), valid for an hour.
        pub(crate) fn mint(&self, access: &[serde_json::Value]) -> String {
            let url = |bytes: &[u8]| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes);
            let now = chrono::Utc::now().timestamp();
            let header = serde_json::json!({"typ": "JWT", "alg": "RS256", "kid": self.kid});
            let claims = serde_json::json!({"iss": ISSUER, "sub": "", "aud": SERVICE, "exp": now + 3600, "nbf": now - 60, "iat": now - 60, "jti": uuid::Uuid::new_v4().to_string(), "access": access});
            let signing_input = format!("{}.{}", url(header.to_string().as_bytes()), url(claims.to_string().as_bytes()));
            let mut child = Command::new("openssl")
                .args(["dgst", "-sha256", "-sign"])
                .arg(self.dir.path().join("key.pem"))
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            child.stdin.take().unwrap().write_all(signing_input.as_bytes()).unwrap();
            let signature = child.wait_with_output().unwrap();
            assert!(signature.status.success(), "openssl dgst failed");
            format!("{signing_input}.{}", url(&signature.stdout))
        }
    }

    fn base32(bytes: &[u8]) -> String {
        const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
        let (mut out, mut buffer, mut bits) = (String::new(), 0u32, 0u32);
        for byte in bytes {
            buffer = (buffer << 8) | u32::from(*byte);
            bits += 8;
            while bits >= 5 {
                out.push(char::from(*ALPHABET.get(((buffer >> (bits - 5)) & 31) as usize).expect("base32 index is within the alphabet")));
                bits -= 5;
            }
        }
        if bits > 0 {
            out.push(char::from(*ALPHABET.get(((buffer << (5 - bits)) & 31) as usize).expect("base32 index is within the alphabet")));
        }
        out
    }

    /// What the service does with a request that passed the password check.
    #[derive(Clone, Copy, PartialEq, Eq)]
    pub(crate) enum Mode {
        /// A token for the scope asked.
        Issue,
        /// A token that grants nothing (the registry refuses it).
        NoAccess,
        /// `403`, as for a user with no right to the repository.
        Refuse,
        /// `500`, as for a service that is broken.
        Fail,
    }

    /// One request the service received.
    #[derive(Clone, Debug)]
    pub(crate) struct Hit {
        pub(crate) scopes: Vec<String>,
        pub(crate) basic: Option<String>,
        /// The token it answered with, if it answered with one.
        pub(crate) issued: Option<String>,
        pub(crate) method: String,
        /// The query of the request and the form of its body, as received.
        pub(crate) query: Vec<(String, String)>,
        pub(crate) form: Vec<(String, String)>,
    }

    struct Shared {
        issuer: Arc<TokenIssuer>,
        /// `Some((user, password))`: a request without them is `401`.
        required: Option<(String, String)>,
        field: String,
        mode: Mutex<Mode>,
        /// An OAuth2 service: it takes a `POST` of a form and answers `405` to a `GET`; any other service answers `405` to a `POST`.
        oauth2: std::sync::atomic::AtomicBool,
        /// What the service says about the life of its tokens (`expires_in`).
        expires_in: std::sync::atomic::AtomicU64,
        hits: Mutex<Vec<Hit>>,
    }

    pub(crate) struct TokenService {
        port: u16,
        shared: Arc<Shared>,
        task: tokio::task::JoinHandle<()>,
    }

    impl Drop for TokenService {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    impl TokenService {
        /// Starts the service on a free port; with `required` it wants that user and password, and puts the token in `field` of its answer.
        pub(crate) async fn start(issuer: &Arc<TokenIssuer>, required: Option<(&str, &str)>, field: &str) -> Self {
            let shared = Arc::new(Shared {
                issuer: issuer.clone(),
                required: required.map(|(user, password)| (user.to_owned(), password.to_owned())),
                field: field.to_owned(),
                mode: Mutex::new(Mode::Issue),
                oauth2: std::sync::atomic::AtomicBool::new(false),
                expires_in: std::sync::atomic::AtomicU64::new(300),
                hits: Mutex::new(Vec::new()),
            });
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let app = axum::Router::new().route("/token", axum::routing::any(handle)).with_state(shared.clone());
            let task = tokio::spawn(async move {
                let _ = axum::serve(listener, app).await;
            });
            Self { port, shared, task }
        }

        pub(crate) fn url(&self) -> String {
            format!("http://127.0.0.1:{}/token", self.port)
        }

        /// Makes this an OAuth2 service: `POST` of a form only.
        pub(crate) fn oauth2(self) -> Self {
            self.shared.oauth2.store(true, std::sync::atomic::Ordering::SeqCst);
            self
        }

        pub(crate) fn set_expires_in(&self, seconds: u64) {
            self.shared.expires_in.store(seconds, std::sync::atomic::Ordering::SeqCst);
        }

        pub(crate) fn set_mode(&self, mode: Mode) {
            *self.shared.mode.lock().unwrap() = mode;
        }

        pub(crate) fn hits(&self) -> Vec<Hit> {
            self.shared.hits.lock().unwrap().clone()
        }
    }

    async fn handle(
        axum::extract::State(shared): axum::extract::State<Arc<Shared>>,
        method: axum::http::Method,
        uri: axum::http::Uri,
        headers: axum::http::HeaderMap,
        body: axum::body::Bytes,
    ) -> axum::response::Response {
        use axum::response::IntoResponse;
        let pairs = |text: &str| -> Vec<(String, String)> {
            reqwest::Url::parse(&format!("http://service/?{text}")).map(|url| url.query_pairs().map(|(k, v)| (k.into_owned(), v.into_owned())).collect()).unwrap_or_default()
        };
        let query = pairs(uri.query().unwrap_or_default());
        let form = pairs(&String::from_utf8_lossy(&body));
        let oauth2 = shared.oauth2.load(std::sync::atomic::Ordering::SeqCst);
        let scopes: Vec<String> = if oauth2 { &form } else { &query }.iter().filter(|(name, _)| name == "scope").map(|(_, value)| value.clone()).collect();
        let basic = headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Basic "))
            .and_then(|encoded| base64::engine::general_purpose::STANDARD.decode(encoded).ok())
            .and_then(|bytes| String::from_utf8(bytes).ok());
        let mut hit = Hit { scopes: scopes.clone(), basic: basic.clone(), issued: None, method: method.to_string(), query, form: form.clone() };
        let given = if oauth2 {
            let field = |name: &str| form.iter().find(|(key, _)| key == name).map(|(_, value)| value.clone());
            match (field("grant_type").as_deref(), field("username"), field("password")) {
                (Some("password"), Some(user), Some(password)) => Some(format!("{user}:{password}")),
                _ => None,
            }
        } else {
            basic.clone()
        };
        let allowed = match &shared.required {
            Some((user, password)) => given.as_deref() == Some(format!("{user}:{password}").as_str()),
            None => true,
        };
        let mode = *shared.mode.lock().unwrap();
        let response = if (method == axum::http::Method::POST) != oauth2 {
            axum::http::StatusCode::METHOD_NOT_ALLOWED.into_response()
        } else if !allowed {
            axum::http::StatusCode::UNAUTHORIZED.into_response()
        } else if mode == Mode::Refuse {
            axum::http::StatusCode::FORBIDDEN.into_response()
        } else if mode == Mode::Fail {
            axum::http::StatusCode::INTERNAL_SERVER_ERROR.into_response()
        } else {
            let access: Vec<serde_json::Value> = if mode == Mode::NoAccess {
                Vec::new()
            } else {
                scopes
                    .iter()
                    .flat_map(|scope| scope.split(' '))
                    .filter_map(|scope| {
                        let mut parts = scope.splitn(3, ':');
                        let (kind, name, actions) = (parts.next()?, parts.next()?, parts.next()?);
                        Some(serde_json::json!({"type": kind, "name": name, "actions": actions.split(',').collect::<Vec<_>>()}))
                    })
                    .collect()
            };
            let token = shared.issuer.mint(&access);
            hit.issued = Some(token.clone());
            axum::Json(serde_json::json!({ shared.field.as_str(): token, "expires_in": shared.expires_in.load(std::sync::atomic::Ordering::SeqCst) })).into_response()
        };
        shared.hits.lock().unwrap().push(hit);
        response
    }
}
