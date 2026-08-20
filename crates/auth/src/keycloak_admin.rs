//! A minimal, **read-only** Keycloak Admin API client (NF-26) — the
//! concrete enabler behind "minimal user/team model synced from
//! Keycloak": resolving a subject's real identity (username/email) for
//! `UI-17`'s user picker, and a group's current membership for the
//! team-binding expansion `authz::OrgRoleBindingAdapter` performs at
//! policy-load time.
//!
//! **Authenticates as `platform-server`'s own service account**
//! (`client_credentials`) — the same production identity every other
//! server-to-Keycloak call in this codebase already is or would be.
//! `crates/auth/tests/key_rotation.rs`'s bootstrap-admin password grant is
//! a *test*-only pattern for destructive realm setup (rotating a signing
//! key); nothing in production ever holds that credential.
//!
//! **Granted exactly `view-users`/`query-users`/`query-groups` on
//! `realm-management`** (`keycloak/realm-export.json`'s service-account
//! user entry) — deliberately read-only. This client never creates or
//! modifies a user or group, so it never needs `manage-users`/
//! `manage-groups`; confirmed by hand against the real dev Keycloak that a
//! `POST .../groups` with only these three roles is refused with a real
//! 403, not silently allowed by some broader grant.

use crate::{Error, Result};
use common::StaleWhileErrorCache;
use serde::Deserialize;
use std::time::Duration;

/// Same order-of-magnitude as `authz::DEFAULT_MEMO_TTL` — short enough that
/// a token near its real Keycloak-side expiry is refreshed well before a
/// call could fail with a stale one, long enough that a page that lists
/// users and then, moments later, expands a team binding doesn't mint two
/// tokens for one logical operation.
const TOKEN_CACHE_TTL: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct KeycloakUser {
    pub id: String,
    pub username: String,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default, rename = "firstName")]
    pub first_name: Option<String>,
    #[serde(default, rename = "lastName")]
    pub last_name: Option<String>,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct KeycloakGroup {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub path: String,
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
}

pub struct KeycloakAdminClient {
    http: reqwest::Client,
    base_url: String,
    realm: String,
    client_id: String,
    client_secret: String,
    token_cache: StaleWhileErrorCache<(), String>,
}

impl KeycloakAdminClient {
    pub fn new(base_url: String, realm: String, client_id: String, client_secret: String) -> Self {
        Self {
            http: reqwest::Client::new(),
            base_url,
            realm,
            client_id,
            client_secret,
            token_cache: StaleWhileErrorCache::new(TOKEN_CACHE_TTL),
        }
    }

    async fn token(&self) -> Result<String> {
        self.token_cache
            .get_or_refresh((), || async {
                let resp = self
                    .http
                    .post(format!("{}/realms/{}/protocol/openid-connect/token", self.base_url, self.realm))
                    .form(&[
                        ("grant_type", "client_credentials"),
                        ("client_id", self.client_id.as_str()),
                        ("client_secret", self.client_secret.as_str()),
                    ])
                    .send()
                    .await
                    .map_err(|e| Error::Other(format!("keycloak admin token request failed: {e}")))?;
                if !resp.status().is_success() {
                    return Err(Error::Other(format!(
                        "keycloak admin token request returned {}: {}",
                        resp.status(),
                        resp.text().await.unwrap_or_default()
                    )));
                }
                let body: TokenResponse = resp
                    .json()
                    .await
                    .map_err(|e| Error::Other(format!("keycloak admin token response was not valid JSON: {e}")))?;
                Ok(body.access_token)
            })
            .await
    }

    /// `GET /admin/realms/{realm}/users?search=...` — Keycloak's own fuzzy
    /// match across username/email/first/last name. `None` lists every
    /// user (fine at this project's real scale; a production deployment
    /// with a large realm would want this to always carry a query, not a
    /// concern this task's own DoD asks to solve).
    pub async fn list_users(&self, search: Option<&str>) -> Result<Vec<KeycloakUser>> {
        let token = self.token().await?;
        let mut req = self.http.get(format!("{}/admin/realms/{}/users", self.base_url, self.realm)).bearer_auth(token);
        if let Some(q) = search {
            req = req.query(&[("search", q)]);
        }
        let resp = req.send().await.map_err(|e| Error::Other(format!("keycloak list-users request failed: {e}")))?;
        if !resp.status().is_success() {
            return Err(Error::Other(format!(
                "keycloak list-users request returned {}: {}",
                resp.status(),
                resp.text().await.unwrap_or_default()
            )));
        }
        resp.json().await.map_err(|e| Error::Other(format!("keycloak list-users response was not valid JSON: {e}")))
    }

    /// `GET /admin/realms/{realm}/groups` — every top-level and nested
    /// group, flattened by Keycloak's own default `briefRepresentation`.
    pub async fn list_groups(&self) -> Result<Vec<KeycloakGroup>> {
        let token = self.token().await?;
        let resp = self
            .http
            .get(format!("{}/admin/realms/{}/groups", self.base_url, self.realm))
            .bearer_auth(token)
            .send()
            .await
            .map_err(|e| Error::Other(format!("keycloak list-groups request failed: {e}")))?;
        if !resp.status().is_success() {
            return Err(Error::Other(format!(
                "keycloak list-groups request returned {}: {}",
                resp.status(),
                resp.text().await.unwrap_or_default()
            )));
        }
        resp.json().await.map_err(|e| Error::Other(format!("keycloak list-groups response was not valid JSON: {e}")))
    }

    /// `GET /admin/realms/{realm}/groups/{group_id}/members` — the current
    /// membership `authz::OrgRoleBindingAdapter` expands a `team:<group_id>`
    /// policy line into at load time (NF-26's own resolved "expansion over
    /// casbin groups" fork). A group that doesn't exist (deleted in
    /// Keycloak after a binding referenced it) comes back as a real
    /// Keycloak 404, surfaced as `Error::Other` — the adapter's own caller
    /// treats that the same as "no members," not a hard failure, since a
    /// dangling team reference must not take down the whole policy load.
    pub async fn list_group_members(&self, group_id: &str) -> Result<Vec<KeycloakUser>> {
        let token = self.token().await?;
        let resp = self
            .http
            .get(format!("{}/admin/realms/{}/groups/{}/members", self.base_url, self.realm, group_id))
            .bearer_auth(token)
            .send()
            .await
            .map_err(|e| Error::Other(format!("keycloak list-group-members request failed: {e}")))?;
        if !resp.status().is_success() {
            return Err(Error::Other(format!(
                "keycloak list-group-members request returned {}: {}",
                resp.status(),
                resp.text().await.unwrap_or_default()
            )));
        }
        resp.json().await.map_err(|e| Error::Other(format!("keycloak list-group-members response was not valid JSON: {e}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE_URL: &str = "http://127.0.0.1:8081";
    const REALM: &str = "platform";

    fn client() -> KeycloakAdminClient {
        // `platform-server`'s own service account, granted exactly
        // view-users/query-users/query-groups against the real dev
        // Keycloak (`keycloak/realm-export.json`'s service-account user
        // entry) -- the real production credential path, not the
        // bootstrap admin `key_rotation.rs` uses for destructive setup.
        KeycloakAdminClient::new(
            BASE_URL.to_string(),
            REALM.to_string(),
            "platform-server".to_string(),
            "platform-server-secret".to_string(),
        )
    }

    /// The master-realm bootstrap admin (`docker-compose.yml`'s
    /// `KEYCLOAK_ADMIN`/`KEYCLOAK_ADMIN_PASSWORD`) -- used only to set up a
    /// real, disposable group+member fixture for
    /// `list_groups`/`list_group_members` to read back; never the
    /// credential the code under test itself uses.
    async fn admin_token() -> String {
        #[derive(Deserialize)]
        struct TokenResponse {
            access_token: String,
        }
        reqwest::Client::new()
            .post(format!("{BASE_URL}/realms/master/protocol/openid-connect/token"))
            .form(&[("grant_type", "password"), ("client_id", "admin-cli"), ("username", "admin"), ("password", "admin")])
            .send()
            .await
            .expect("admin token request should complete")
            .json::<TokenResponse>()
            .await
            .expect("admin token response should be JSON")
            .access_token
    }

    /// Creates a real, uniquely-named group with one real member (`demo`,
    /// the realm's own seed user) via the bootstrap admin, and returns the
    /// group's real Keycloak id.
    async fn create_test_group_with_demo_as_member(admin_token: &str) -> String {
        let http = reqwest::Client::new();
        let name = format!("nf26-test-group-{}", uuid::Uuid::new_v4().simple());
        let create_resp = http
            .post(format!("{BASE_URL}/admin/realms/{REALM}/groups"))
            .bearer_auth(admin_token)
            .json(&serde_json::json!({ "name": name }))
            .send()
            .await
            .expect("group creation request should complete");
        assert!(create_resp.status().is_success(), "group creation should succeed, got {}", create_resp.status());
        // Keycloak returns the new group's id only in the Location header,
        // not the (empty) response body.
        let location = create_resp.headers().get("location").expect("group creation should return a Location header").to_str().unwrap().to_string();
        let group_id = location.rsplit('/').next().unwrap().to_string();

        let users: serde_json::Value = http
            .get(format!("{BASE_URL}/admin/realms/{REALM}/users?username=demo&exact=true"))
            .bearer_auth(admin_token)
            .send()
            .await
            .expect("user lookup should complete")
            .json()
            .await
            .expect("user lookup response should be JSON");
        let demo_id = users[0]["id"].as_str().expect("demo user should exist").to_string();

        let join_resp = http
            .put(format!("{BASE_URL}/admin/realms/{REALM}/users/{demo_id}/groups/{group_id}"))
            .bearer_auth(admin_token)
            .send()
            .await
            .expect("group-join request should complete");
        assert!(join_resp.status().is_success(), "adding demo to the test group should succeed, got {}", join_resp.status());

        group_id
    }

    /// Real proof the service account's own real grant actually works —
    /// not just that the client compiles against a mocked shape. `demo`
    /// (`keycloak/realm-export.json`'s seed user) is real, stable content
    /// every environment that imports this realm has.
    #[tokio::test]
    async fn list_users_finds_the_real_seed_user_by_search() {
        let users = client().list_users(Some("demo")).await.unwrap();
        let demo = users.iter().find(|u| u.username == "demo").unwrap_or_else(|| panic!("expected to find demo among {users:?}"));
        assert_eq!(demo.email.as_deref(), Some("demo@platform.dev"));
    }

    #[tokio::test]
    async fn list_users_with_no_search_still_returns_the_real_seed_user() {
        let users = client().list_users(None).await.unwrap();
        assert!(users.iter().any(|u| u.username == "demo"), "expected demo among {users:?}");
    }

    /// The real round trip `authz::OrgRoleBindingAdapter`'s team-binding
    /// expansion depends on: a real group, created and populated through
    /// Keycloak's own real Admin API (never faked), comes back from
    /// `list_group_members` with the real member's real `sub`.
    #[tokio::test]
    async fn list_group_members_returns_the_real_member_of_a_real_group() {
        let token = admin_token().await;
        let group_id = create_test_group_with_demo_as_member(&token).await;

        let members = client().list_group_members(&group_id).await.unwrap();
        assert!(members.iter().any(|m| m.username == "demo"), "expected demo among the real group's members: {members:?}");
    }

    #[tokio::test]
    async fn list_groups_includes_a_real_freshly_created_group() {
        let token = admin_token().await;
        let group_id = create_test_group_with_demo_as_member(&token).await;

        let groups = client().list_groups().await.unwrap();
        assert!(groups.iter().any(|g| g.id == group_id), "expected the freshly created group among {groups:?}");
    }
}
