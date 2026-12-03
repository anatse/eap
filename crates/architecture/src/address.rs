//! The address normalization boundary (task 8c-1, plan §11.1/§10.1).
//! **The one function** in the whole system that ever turns a raw
//! address (out of a config file, or a WASM adapter's own output, 8e)
//! into the stored/compared form — called by the built-in inventory
//! parser (this module's own first caller), a future WASM adapter's
//! output (§10.12), and whichever side of a future L2 comparison (8d)
//! reads a fresh config value, so a config-side address and a
//! previously-stored one are guaranteed to normalize identically
//! (`S-30`; without this, §11.1's own worked example applies: normalize
//! only the stored side and `postgres://u:p@db:5432` from a config never
//! matches `postgres://db:5432` already in the database — L2 sverka
//! silently stops finding connections, looking correct while being
//! wrong). A second implementation anywhere in this codebase would be
//! exactly the bug this module exists to make impossible.
//!
//! **§10.1's own three rules, all enforced by construction:**
//! - Userinfo (`user:pass@`) is stripped — never reaches the output.
//! - The query string (and any path) is dropped — only scheme, host, and
//!   port survive.
//! - Raw config content is never the input to anything stored; only this
//!   function's own output ever is (enforced by the caller, this
//!   module has no persistence of its own).
//!
//! **Hand-rolled on purpose, not `url::Url`.** The task here is
//! narrower than general URL parsing — keep scheme/host/port, drop
//! everything else — and a general-purpose parser's much larger surface
//! (relative URLs, `file:`/`data:` special-casing, IDNA, ...) is exactly
//! the kind of machinery `IMPLEMENTATION_PRINCIPLES.md` warns against
//! pulling in for a need this narrow. Never splitting `host:port` apart
//! (kept as one opaque unit, exactly as stored) is also what keeps this
//! safe for an IPv6 literal like `[::1]:5432` without needing to reason
//! about bracket-aware port splitting at all.

/// Normalizes `raw` to `[scheme://]host:port` — credentials, path, and
/// query string all dropped. `None` for an address with nothing left to
/// normalize (empty input, or a bare userinfo/scheme with no host).
pub fn normalize_address(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }

    let (scheme, rest) = match raw.split_once("://") {
        Some((scheme, rest)) => (Some(scheme), rest),
        None => (None, raw),
    };

    // Drop the query string / fragment, then any path -- both come
    // after the host:port, so whichever appears first ends the part
    // this function keeps.
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    let rest = rest.split('/').next().unwrap_or(rest);

    // Drop userinfo: everything up to and including the *last* `@`
    // (an unescaped `@` cannot appear in a bare host:port, only in
    // userinfo, so the last one is always the real boundary even if a
    // password itself happened to contain `@`).
    let host_port = rest.rsplit('@').next().unwrap_or(rest);
    if host_port.is_empty() {
        return None;
    }

    Some(match scheme {
        Some(scheme) => format!("{scheme}://{host_port}"),
        None => host_port.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentials_in_a_connection_string_are_stripped_before_the_address_is_stored() {
        assert_eq!(normalize_address("postgres://svc:pass@db:5432"), Some("postgres://db:5432".to_string()));
    }

    #[test]
    fn a_query_string_in_a_service_url_is_dropped_before_storage() {
        assert_eq!(normalize_address("https://billing.internal:8443/health?api_key=sekret"), Some("https://billing.internal:8443".to_string()));
    }

    #[test]
    fn a_path_is_dropped_the_same_way_a_query_string_is() {
        assert_eq!(normalize_address("https://billing.internal:8443/v1/charge"), Some("https://billing.internal:8443".to_string()));
    }

    #[test]
    fn a_bare_host_port_with_no_scheme_still_has_credentials_stripped() {
        // Real configs sometimes write `LEDGER_HOST=svc:pass@ledger:6379`
        // without a `redis://` prefix at all -- the same credential leak,
        // syntactically, just missing the scheme.
        assert_eq!(normalize_address("svc:pass@ledger:6379"), Some("ledger:6379".to_string()));
    }

    #[test]
    fn an_ipv6_literal_host_is_kept_intact_not_mis_split_on_its_own_colons() {
        assert_eq!(normalize_address("postgres://u:p@[::1]:5432/mydb"), Some("postgres://[::1]:5432".to_string()));
    }

    #[test]
    fn the_normalized_output_never_contains_the_stripped_credential_substring() {
        // A different angle on the same property `S-2` (a finding never
        // quotes a raw config value) needs from the *finding* text later
        // (8d) -- provable here at the normalization function itself: if
        // the credential never survives normalization, no finding built
        // from the normalized value can ever quote it either.
        let normalized = normalize_address("amqp://produser:CorrectHorseBatteryStaple@queue.internal:5672").unwrap();
        assert!(!normalized.contains("produser"), "{normalized}");
        assert!(!normalized.contains("CorrectHorseBatteryStaple"), "{normalized}");
    }

    #[test]
    fn normalizing_an_address_twice_is_idempotent() {
        // S-30's own real shape: the config side and the already-stored
        // side must normalize identically. An address that was already
        // normalized (the stored side) must come out unchanged when the
        // same function is applied to it again (the comparison side),
        // or the two sides could never agree.
        let once = normalize_address("postgres://svc:pass@db:5432/mydb?sslmode=require").unwrap();
        let twice = normalize_address(&once).unwrap();
        assert_eq!(once, twice);
    }

    #[test]
    fn empty_and_credential_only_input_normalizes_to_none() {
        assert_eq!(normalize_address(""), None);
        assert_eq!(normalize_address("   "), None);
        assert_eq!(normalize_address("postgres://svc:pass@"), None);
    }
}
