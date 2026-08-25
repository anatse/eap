//! Shared `serde-saphyr` error classification — extracted (task 8c-3)
//! once a second YAML parser in this crate (the inventory format) needed
//! the exact same subtle unwrapping `parser.rs`'s own `map_yaml_error`
//! already worked out for `architecture.yaml`, rather than copying it a
//! second time. See `parser.rs`'s own doc/`tasks/phase-8-context.md`'s
//! 2026-08-25 (8a-2) entry for the full "never trust a green test"
//! investigation that found this in the first place — repeated here only
//! as a summary: `Options::with_snippet` wraps every error in one
//! `Error::WithSnippet` layer (peeled by the crate's own
//! `without_snippet()`), and a bomb built out of aliases additionally
//! re-wraps the true cause in `Error::AliasError` per alias hop with a
//! differing reference/anchor location, flattening the structured
//! `Error::Budget` variant to a rendered message string — so a genuine
//! resource-limit breach is only reliably detected by *also* checking
//! for that rendering's own fixed `"budget breached: "` prefix, not by
//! a purely structural match alone.

pub(crate) enum YamlErrorKind {
    Syntax { message: String, line: Option<u64> },
    ResourceLimit { line: u64 },
}

pub(crate) fn classify_yaml_error(err: serde_saphyr::Error) -> YamlErrorKind {
    let line = err.location().map(|l| l.line());
    let message = err.to_string();
    let is_budget = matches!(err.without_snippet(), serde_saphyr::Error::Budget { .. }) || message.contains("budget breached: ");
    if is_budget {
        YamlErrorKind::ResourceLimit { line: line.unwrap_or(0) }
    } else {
        YamlErrorKind::Syntax { message, line }
    }
}
