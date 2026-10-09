# registry-bearer-auth 2.1: live check against Docker Hub and GHCR (2026-10-09)

Test: `cargo test -p server a_public_registry_is_read_with_an_anonymous_token -- --ignored --nocapture`
(`apps/server/src/oci_registry.rs`, ignored by default: it needs the internet).

The platform client was given the settings a person writes in the registry form: `login_type: anonymous`,
`login_url: https://auth.docker.io/token?service=registry.docker.io` (Docker Hub) and
`login_url: https://ghcr.io/token?service=ghcr.io` (GHCR), `token_field: token`. Both token services are the real ones.

| registry | image | digest the platform got |
|---|---|---|
| registry-1.docker.io | library/alpine:3.20 | sha256:d9e853e87e55526f6b2917df91a2115c36dd7c696a35be12163d44e6e2a4b6bc |
| ghcr.io | actions/actions-runner:latest | sha256:4ffadc0002b2581327e06101fc8c06cd189232baf79fe561fac9caeb76f5e807 |

Independent reference, same minute: `curl` takes a token from the same service and sends `HEAD /v2/<repo>/manifests/<tag>` with
`Authorization: Bearer`; `Docker-Content-Digest` is identical for both images.

Also read through the token: the first 20 tags of `library/alpine` (`list_tags`, limit 20).

Refusals on the real registry:

- no settings: `registry https://registry-1.docker.io wants a token from a token service: set login_type and login_url in the settings of the registry`
- the address of the other service (GHCR for Docker Hub): `token service ghcr.io rejected the credentials of the registry` (the GHCR service itself answers 401 to a scope it does not serve; the registry never saw a token).

Not covered here: a registry with a password (Harbor, private GHCR). That path is proven against a real `distribution` with
`REGISTRY_AUTH=token` in `a_registry_that_asks_for_a_token_is_read_with_a_token_from_the_service_in_its_settings`.
