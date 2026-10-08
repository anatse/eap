//! Talking to an OCI registry over the Distribution API (`agent-images-and-run-journal` D2).
//!
//! The platform never stores an image: it asks the registry whether the manifest at a digest is there, with the registry's own
//! credentials. The address always comes from the caller (a `Registry` catalog entity), never from here.

use std::time::Duration;

/// `Accept` for a manifest HEAD: OCI index and manifest, Docker manifest list and v2. A registry answers 404 or 406 to a request that
/// accepts none of what it holds.
const MANIFEST_ACCEPT: &str = "application/vnd.oci.image.index.v1+json, application/vnd.oci.image.manifest.v1+json, \
     application/vnd.docker.distribution.manifest.list.v2+json, application/vnd.docker.distribution.manifest.v2+json";

const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone)]
pub struct Credentials {
    pub username: String,
    pub password: String,
}

/// Why the registry did not confirm a manifest; the text is shown to the person registering the image.
#[derive(Debug, PartialEq, Eq)]
pub enum RegistryError {
    NotFound(String),
    Unauthorized(String),
    /// The registry wants a Bearer token from a token service (GHCR, Docker Hub, Harbor). Not supported yet.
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
pub async fn head_manifest(client: &reqwest::Client, base_url: &str, repository: &str, reference: &str, credentials: Option<&Credentials>) -> Result<String, RegistryError> {
    let url = format!("{}/v2/{repository}/manifests/{reference}", base_url.trim_end_matches('/'));
    let mut request = client.head(&url).header(reqwest::header::ACCEPT, MANIFEST_ACCEPT);
    if let Some(credentials) = credentials {
        request = request.basic_auth(&credentials.username, Some(&credentials.password));
    }
    let response = request.send().await.map_err(|e| RegistryError::Unreachable(format!("registry {base_url} did not answer: {}", e.without_url())))?;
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
        401 | 403 => Err(auth_error(base_url, response.headers(), credentials)),
        other => Err(RegistryError::Other(format!("registry {base_url} answered {other} to the manifest request"))),
    }
}

/// Why a registry refused: a token service it wants (not supported yet), wrong credentials, or none given.
fn auth_error(base_url: &str, headers: &reqwest::header::HeaderMap, credentials: Option<&Credentials>) -> RegistryError {
    let challenge = headers.get(reqwest::header::WWW_AUTHENTICATE).and_then(|value| value.to_str().ok()).unwrap_or_default().to_ascii_lowercase();
    if challenge.starts_with("bearer") {
        RegistryError::TokenAuthUnsupported(format!("registry {base_url} authenticates with a token service (Bearer), which the platform does not support yet"))
    } else if credentials.is_some() {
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

/// One list of names the registry serves page by page (`/v2/_catalog`, `/v2/<name>/tags/list`): at most `max` of them, and whether there
/// were more. `field` is the JSON key holding the names.
async fn list_names(client: &reqwest::Client, base_url: &str, first_path: String, field: &str, max: usize, credentials: Option<&Credentials>, what: &str) -> Result<(Vec<String>, bool), RegistryError> {
    let mut names: Vec<String> = Vec::new();
    let mut path = Some(first_path);
    while let Some(current) = path {
        let mut request = client.get(format!("{}{current}", base_url.trim_end_matches('/')));
        if let Some(credentials) = credentials {
            request = request.basic_auth(&credentials.username, Some(&credentials.password));
        }
        let response = request.send().await.map_err(|e| RegistryError::Unreachable(format!("registry {base_url} did not answer: {}", e.without_url())))?;
        match response.status().as_u16() {
            200 => {}
            404 => return Err(RegistryError::NotFound(format!("registry {base_url} does not serve {what}"))),
            401 | 403 => return Err(auth_error(base_url, response.headers(), credentials)),
            other => return Err(RegistryError::Other(format!("registry {base_url} answered {other} to the request for {what}"))),
        }
        let next = next_page(response.headers());
        let body: serde_json::Value = response.json().await.map_err(|e| RegistryError::Other(format!("registry {base_url} sent {what} that is not JSON: {}", e.without_url())))?;
        names.extend(body.get(field).and_then(serde_json::Value::as_array).into_iter().flatten().filter_map(serde_json::Value::as_str).map(str::to_owned));
        if names.len() > max {
            names.truncate(max);
            return Ok((names, true));
        }
        path = next;
    }
    Ok((names, false))
}

/// The repositories of a registry through its catalog API (`GET /v2/_catalog`), paged. A registry that does not serve it (GHCR, Docker Hub,
/// part of Harbor/ECR) answers 404 or refuses: the message then says to list repository names by hand instead.
pub async fn list_repositories(client: &reqwest::Client, base_url: &str, credentials: Option<&Credentials>, max: usize) -> Result<(Vec<String>, bool), RegistryError> {
    list_names(client, base_url, "/v2/_catalog?n=100".to_owned(), "repositories", max, credentials, "its repository catalog (set use_catalog_api to false and list repository names)").await
}

/// The tags of one repository (`GET /v2/<name>/tags/list`), paged.
pub async fn list_tags(client: &reqwest::Client, base_url: &str, repository: &str, credentials: Option<&Credentials>, max: usize) -> Result<(Vec<String>, bool), RegistryError> {
    list_names(client, base_url, format!("/v2/{repository}/tags/list?n=100"), "tags", max, credentials, &format!("the tags of {repository}")).await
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
    }

    impl Drop for TestRegistry {
        fn drop(&mut self) {
            let _ = Command::new("podman").args(["rm", "-f", &self.name]).output();
        }
    }

    impl TestRegistry {
        /// Starts a registry on a free local port; with `password` it asks for [`USER`]/[`PASSWORD`].
        pub(crate) async fn start(password: bool) -> Self {
            let name = format!("egp-test-registry-{}", uuid::Uuid::new_v4().simple());
            let auth_dir = password.then(|| {
                let dir = tempfile::tempdir().unwrap();
                std::fs::write(dir.path().join("htpasswd"), HTPASSWD).unwrap();
                dir
            });
            let mut run = Command::new("podman");
            run.args(["run", "-d", "--rm", "--name", &name, "-p", "127.0.0.1::5000", "-e", "REGISTRY_STORAGE_DELETE_ENABLED=true"]);
            if let Some(dir) = &auth_dir {
                run.args(["-v", &format!("{}:/auth:Z", dir.path().display())])
                    .args(["-e", "REGISTRY_AUTH=htpasswd", "-e", "REGISTRY_AUTH_HTPASSWD_REALM=test", "-e", "REGISTRY_AUTH_HTPASSWD_PATH=/auth/htpasswd"]);
            }
            let started = run.arg("docker.io/library/registry:2").output().expect("podman is needed for registry tests");
            assert!(started.status.success(), "podman run registry:2 failed: {}", String::from_utf8_lossy(&started.stderr));
            let mapped = Command::new("podman").args(["port", &name, "5000"]).output().unwrap();
            let port: u16 = String::from_utf8_lossy(&mapped.stdout).lines().next().and_then(|line| line.rsplit(':').next()).and_then(|port| port.trim().parse().ok()).expect("the registry's mapped port");
            let registry = Self { name, port, _auth_dir: auth_dir };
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
            let auth = |request: reqwest::RequestBuilder| if password { request.basic_auth(USER, Some(PASSWORD)) } else { request };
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
