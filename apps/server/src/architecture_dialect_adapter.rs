//! Calling a real, external WASM dialect adapter (task 8e-9,
//! `tasks/architecture-model-8e-correction.md` §4/§10.12) — the host
//! half of `adapters/dialect-properties-wasm` (a genuinely separate
//! Cargo project, outside this workspace, compiled on its own to
//! `wasm32-unknown-unknown`; see that crate's own doc for why).
//!
//! Reuses `crates/plugin::WasmHost::call_bytes_to_bytes` verbatim — the
//! same ABI `webhooks.rs`'s own transform plugins already call through
//! (`§4.1`'s own "`4-P4` unchanged": no new host imports) — and
//! `architecture::decode_wasm_adapter_output` for the bounded-shape
//! check on whatever bytes come back. **No per-org install/registry
//! machinery exists yet** — this module is deliberately just "call one
//! adapter, get one `ConfigDocument`, bounded and validated"; wiring an
//! installed adapter into the real multi-source import pipeline
//! (`architecture_import.rs`, `8e-8`) as a per-dialect choice is real,
//! separate, not-yet-built work (an org-admin install route + audit
//! event + per-org dialect registry), named here rather than silently
//! assumed to exist.

use architecture::{ConfigDocument, DocumentFormat};
use plugin::{WasmHost, WasmLimits};

/// Same budget `webhooks.rs`'s own `TRANSFORM_WASM_LIMITS` uses for an
/// identical reason: generous enough for real work, bounded enough that
/// a runaway or malicious module can't hang or exhaust the host.
#[allow(dead_code)] // real caller is the not-yet-built per-org install/registry, this module's own doc explains
const DIALECT_ADAPTER_WASM_LIMITS: WasmLimits = WasmLimits { fuel: 10_000_000, max_memory_bytes: 16 * 1024 * 1024 };

/// Loads `wasm` fresh (`8e-8`'s own per-file adapter loop re-loads per
/// call rather than reusing a `Store` — `WasmLimits`/fuel are per-load,
/// `crates/plugin`'s own doc explains why), calls it on `bytes`, and
/// validates the result through `architecture::decode_wasm_adapter_output`
/// before it's ever treated as real config data.
///
/// No production caller yet — mechanism now, live caller later, the
/// same "write now, read comes later" precedent `any_repo_readable`
/// already established; see this module's own doc for what wiring a
/// real caller in still needs.
#[allow(dead_code)]
pub fn decode_with_wasm_adapter(host: &WasmHost, wasm: &[u8], path: &str, format: DocumentFormat, bytes: &[u8]) -> Result<ConfigDocument, String> {
    let mut module = host.load(wasm, DIALECT_ADAPTER_WASM_LIMITS).map_err(|e| format!("failed to load the dialect adapter: {e}"))?;
    let raw_output = module.call_bytes_to_bytes(bytes).map_err(|e| format!("dialect adapter transform failed: {e}"))?;
    architecture::decode_wasm_adapter_output(path, format, &raw_output).map_err(|e| e.to_string())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)] // see main.rs's own test-module comment for why
mod tests {
    use super::*;

    /// The real, compiled `adapters/dialect-properties-wasm` artifact —
    /// `cargo build --release --target wasm32-unknown-unknown` run once
    /// by hand and committed here, the same "a real external adapter is
    /// bytes you're handed, not source you compile" framing that crate's
    /// own doc states. Rebuild after editing that crate's source:
    /// `cd adapters/dialect-properties-wasm && cargo build --release
    /// --target wasm32-unknown-unknown`, then copy
    /// `target/wasm32-unknown-unknown/release/dialect_properties_wasm.wasm`
    /// over this file.
    const REAL_ADAPTER_WASM: &[u8] = include_bytes!("../tests/fixtures/dialect_properties_wasm.wasm");

    /// The restated `4-P1` (§4.1 of the correction doc): a real WASM
    /// dialect adapter and the built-in `properties` dialect produce the
    /// identical `ConfigDocument` for the identical bytes — proven against
    /// the web client's development settings. `web/.env.development` itself
    /// is ignored by `web/.gitignore`, so the same file is committed as a
    /// fixture: the test must not depend on one developer's checkout.
    #[test]
    fn a_real_wasm_adapter_and_the_builtin_properties_dialect_agree_on_a_real_env_file() {
        let host = WasmHost::new().unwrap();
        let content = include_bytes!("../tests/fixtures/web.env.development").to_vec();

        let native = architecture::decode_dialect("web/.env.development", "properties", &content).unwrap();
        let via_adapter = decode_with_wasm_adapter(&host, REAL_ADAPTER_WASM, "web/.env.development", DocumentFormat::Properties, &content).unwrap();

        assert_eq!(via_adapter.structure, native.structure, "the adapter and the built-in decoder must agree on a real customer file, not just a synthetic one");
        assert!(via_adapter.structure["VITE_KEYCLOAK_CLIENT_ID"].is_string(), "sanity: the real file's own known key must actually be present: {:?}", via_adapter.structure);
    }

    #[test]
    fn a_real_wasm_adapter_dot_expands_a_key_exactly_like_the_builtin_decoder() {
        let host = WasmHost::new().unwrap();
        let content = b"a.b.c=1\nplain=hello\n# a comment\n\n";

        let native = architecture::decode_dialect("app.conf", "properties", content).unwrap();
        let via_adapter = decode_with_wasm_adapter(&host, REAL_ADAPTER_WASM, "app.conf", DocumentFormat::Properties, content).unwrap();

        assert_eq!(via_adapter.structure, native.structure);
        assert_eq!(via_adapter.structure, serde_json::json!({"a": {"b": {"c": "1"}}, "plain": "hello"}));
    }

    /// §10.12's own real point: the host never trusts an adapter's
    /// output just because it loaded and ran — a module that returns an
    /// absurdly deep tree is rejected by the bounded-shape check, not
    /// silently accepted because it came from a "real" WASM call.
    #[test]
    fn a_misbehaving_adapters_oversized_output_is_rejected_not_trusted() {
        let host = WasmHost::new().unwrap();
        // A tiny hand-authored WAT module standing in for a
        // real-but-misbehaving adapter: ignores its input entirely and
        // always returns a JSON array with far more entries than the
        // bounded-shape check allows. Same bump-allocator + passive-
        // data-segment + `memory.init` shape `crates/plugin`'s own
        // `a_real_wasm_plugin_transforms_a_real_byte_buffer` test already
        // proves works, not a hand-rolled active data segment.
        let mut oversized_array = "[".to_string();
        for i in 0..6000 {
            if i > 0 {
                oversized_array.push(',');
            }
            oversized_array.push('1');
        }
        oversized_array.push(']');
        let data_len = oversized_array.len();
        let wat = format!(
            r#"
            (module
                (memory (export "memory") 4)
                (data $bomb "{oversized_array}")
                (global $next_free (mut i32) (i32.const 65536))

                (func $alloc (export "alloc") (param $size i32) (result i32)
                    (local $ptr i32)
                    global.get $next_free
                    local.set $ptr
                    global.get $next_free
                    local.get $size
                    i32.add
                    global.set $next_free
                    local.get $ptr)

                (func (export "transform") (param $in_ptr i32) (param $in_len i32) (result i64)
                    (local $out_ptr i32)
                    i32.const {data_len}
                    call $alloc
                    local.set $out_ptr

                    local.get $out_ptr
                    i32.const 0
                    i32.const {data_len}
                    memory.init $bomb

                    local.get $out_ptr
                    i64.extend_i32_u
                    i64.const 32
                    i64.shl
                    i32.const {data_len}
                    i64.extend_i32_u
                    i64.or))
            "#
        );
        let mut module = host.load(wat.as_bytes(), DIALECT_ADAPTER_WASM_LIMITS).unwrap();
        let raw_output = module.call_bytes_to_bytes(b"irrelevant input").unwrap();
        let err = architecture::decode_wasm_adapter_output("app.conf", DocumentFormat::Properties, &raw_output).unwrap_err();
        assert!(matches!(err, architecture::DecodeNote::TooManyKeys { .. }), "{err:?}");
    }
}
