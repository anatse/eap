//! A real, external `properties`-dialect WASM adapter (task 8e-9,
//! `tasks/architecture-model-8e-correction.md` §4/§10.12) — reproduces
//! `crates/architecture::dialect`'s own built-in `properties` decoder
//! (dot-expansion: `a.b.c=v` → `{"a":{"b":{"c":"v"}}}`), over the exact
//! `alloc`/`transform` ABI `crates/plugin::WasmModule::call_bytes_to_bytes`
//! already speaks (`apps/server/src/webhooks.rs`'s own transform
//! plugins use the identical contract — no new host imports, per §4.1's
//! own "`4-P4` unchanged" requirement).
//!
//! **Deliberately outside the main Cargo workspace.** A real customer's
//! own adapter is code this platform never builds, vendors, or trusts
//! by construction — only loads (`wasmtime::Module::new`) and calls
//! through a bytes-in/bytes-out boundary with no ambient capability at
//! all. Building it as a genuinely separate crate, compiled to
//! `wasm32-unknown-unknown` on its own (`cargo build --release --target
//! wasm32-unknown-unknown` from this directory), keeps that boundary
//! real rather than simulated.
//!
//! **Only emits `structure`, never `path`/`format`/`raw`** — the host
//! already knows which file and which declared dialect it called this
//! adapter for; `crates/architecture::dialect::ConfigDocument`'s own
//! `path`/`format` fields are the *caller's* facts, not something an
//! untrusted adapter should be trusted to assert about itself (and
//! `raw` doesn't exist on that type at all — §10.1/`S-3`).
//!
//! **A simplified decoder, not a byte-for-byte reimplementation of
//! every error path.** The native `dialect::decode_properties` rejects
//! a malformed line (no `=`) or a key that's both a leaf and an object
//! prefix as a real `DecodeNote::Syntax`; this adapter has no error
//! channel to report that through (the ABI is bytes-in/bytes-out with
//! no side channel), so it simply *skips* a malformed or conflicting
//! line rather than failing the whole file. This is fine, and expected:
//! the host's own bounded-shape check on the *returned* JSON tree
//! (§10.12) is the real defense against a misbehaving or lying adapter,
//! not byte-for-byte error parity with the trusted native path. On
//! well-formed input (the case `4-P1`'s own restated parity test
//! exercises) the two decoders agree exactly.

use std::alloc::{alloc as raw_alloc, Layout};

/// Reserves `size` bytes of this module's own linear memory and returns
/// a pointer — called by the host *before* `transform`, to get
/// somewhere to write the input bytes. `0` for a non-positive `size` —
/// there is nothing for the host to write into, and the ABI has no
/// separate way to signal "invalid request" here.
#[no_mangle]
pub extern "C" fn alloc(size: i32) -> i32 {
    if size <= 0 {
        return 0;
    }
    let layout = Layout::from_size_align(size as usize, 1).expect("alloc: size fits a valid Layout");
    unsafe { raw_alloc(layout) as i32 }
}

/// The real transform: decodes `in_len` bytes at `in_ptr` as a
/// properties file, dot-expanding every key, and returns a packed
/// `(out_ptr << 32) | out_len` pointing at the JSON-encoded `structure`
/// — never mutates the host's own input, always a *new* buffer, the
/// same "hand back a new buffer" contract `crates/plugin`'s own test
/// fixtures already document for this ABI.
#[no_mangle]
pub extern "C" fn transform(in_ptr: i32, in_len: i32) -> i64 {
    let input = unsafe { std::slice::from_raw_parts(in_ptr as *const u8, in_len.max(0) as usize) };
    let text = std::str::from_utf8(input).unwrap_or("");
    let structure = decode_properties(text);

    let mut out = serde_json::to_vec(&structure).unwrap_or_else(|_| b"{}".to_vec());
    out.shrink_to_fit();
    let out_len = out.len() as i64;
    let out_ptr = out.as_mut_ptr() as i64;
    // The host reads this buffer directly out of our own linear memory
    // before this instance is ever torn down (one `load` per file,
    // per `8e-8`'s own per-file adapter loop) -- nothing here ever
    // reclaims it, matching the bump-allocator fixtures this same host
    // ABI's own test suite already uses.
    std::mem::forget(out);

    (out_ptr << 32) | (out_len & 0xFFFF_FFFF)
}

fn decode_properties(content: &str) -> serde_json::Value {
    let mut root = serde_json::Value::Object(serde_json::Map::new());
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with('!') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim();
        if key.is_empty() {
            continue;
        }
        let segments: Vec<&str> = key.split('.').collect();
        if segments.iter().any(|s| s.is_empty()) {
            continue;
        }
        insert_dotted(&mut root, &segments, serde_json::Value::String(value.to_string()));
    }
    root
}

fn insert_dotted(root: &mut serde_json::Value, segments: &[&str], value: serde_json::Value) {
    let serde_json::Value::Object(map) = root else {
        return;
    };
    let (head, rest) = segments.split_first().expect("segments is never empty (checked by decode_properties)");
    if rest.is_empty() {
        map.entry(head.to_string()).or_insert(value);
        return;
    }
    let child = map.entry(head.to_string()).or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
    if child.is_object() {
        insert_dotted(child, rest, value);
    }
    // A key that conflicts with an existing scalar (e.g. `a.b=1` then
    // `a.b.c=2`) is silently dropped rather than erroring -- see this
    // module's own doc on why this adapter has no error channel.
}
