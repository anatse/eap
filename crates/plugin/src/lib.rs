//! `crates/plugin` — the plugin system `ARCHITECTURE.md` §4.5/§6 names:
//! two tiers, in-process trait plugins (first-party, trusted, compiled
//! in) and WASM plugins (`wasmtime`, third-party/untrusted, sandboxed).
//! P4-1 builds the second tier's real host; the first tier is just
//! [`Plugin`] itself, already real (any `impl Plugin` compiled into the
//! binary), with nothing else to add until a real in-process plugin
//! exists to call it (deliberately not invented speculatively).
//!
//! **`wasm32-unknown-unknown`, not `wasm32-wasip1`, is the target this
//! crate's own fixtures/tests are built for** — a real, deliberate
//! choice checked before committing to it, not the more common WASI
//! target reached for by default. WASI hands a module an entire ambient
//! filesystem/env/clock surface (gated at the *capability* level, i.e.
//! which preopened dirs/env vars a `WasiCtx` grants), which is real
//! sandboxing but a broader starting surface than this platform's own
//! named use cases (`ARCHITECTURE.md` §4.5: "a custom webhook
//! transformer, a repo-naming policy") ever need — pure computation over
//! bytes the host hands it and bytes it hands back. `wasm32-unknown-unknown`
//! has no ambient host surface *at all*: a module can only call what
//! this crate's own [`WasmHost`] explicitly links in via a
//! [`wasmtime::Linker`], which today is nothing. That is the real
//! mechanism behind the "sandbox-escape blocked" property this task's
//! own DoD asks for — not a policy decision enforced by convention, but
//! WASM's own import-resolution failing to *link* a module that
//! declares an import this host never provided, before a single
//! instruction of untrusted code ever runs.
//!
//! **Two independent resource limits, both real, both proven by
//! breaking them (see this module's own tests):**
//! - **CPU**: `wasmtime`'s fuel metering (`Config::consume_fuel(true)`,
//!   `Store::set_fuel`) — every WASM instruction consumes fuel; a
//!   runaway plugin (an infinite loop, or just an expensive one) traps
//!   with `Trap::OutOfFuel` once its budget is spent, instead of
//!   hanging the calling host thread forever. This is real interruption,
//!   not a cooperative check the plugin itself could skip — fuel
//!   accounting is instrumented by `wasmtime` into the compiled code
//!   itself.
//! - **Memory**: `wasmtime::StoreLimits` (via the `ResourceLimiter`
//!   trait, wired through [`PluginStore`]) caps how far a module's own
//!   linear memory can grow; a module that tries to allocate past the
//!   cap gets a real allocation failure inside the guest (surfaced as a
//!   trap on the host side, not a host-process OOM).

use std::sync::{Arc, Mutex};
use wasmtime::{Config, Engine, Instance, Linker, Module, ResourceLimiter, Store};

/// Host-side lifecycle for an in-process (first tier) plugin —
/// `ARCHITECTURE.md` §3's own sketch, carried through unchanged. A WASM
/// plugin (second tier, [`WasmHost`] below) is a different *loading*
/// mechanism, not a different lifecycle contract — nothing here is
/// WASM-specific.
pub trait Plugin: Send + Sync {
    fn name(&self) -> &str;
    fn load(&mut self, ctx: &PluginContext) -> common::Result<()>;
    fn unload(&mut self) -> common::Result<()>;
}

/// Deliberately empty today — grows real fields (e.g. a scoped handle
/// back into whatever service is loading the plugin) with this trait's
/// first real in-process caller, not speculatively ahead of one.
pub struct PluginContext;

/// How much CPU/memory one loaded [`WasmModule`] is allowed to consume —
/// required at load time (no permissive default), so a caller has to
/// make this a real decision rather than inherit an implicit one.
#[derive(Debug, Clone, Copy)]
pub struct WasmLimits {
    /// `wasmtime` fuel units. Roughly, but not exactly, one unit per
    /// executed WASM instruction — treat as a real but coarse CPU
    /// budget, not a precisely calibrated time bound.
    pub fuel: u64,
    /// Max linear memory a single instance may grow to, in bytes.
    pub max_memory_bytes: usize,
}

/// Per-instance store data — `wasmtime`'s own `ResourceLimiter` hook
/// reads this to decide whether a `memory.grow` is allowed.
struct PluginStoreData {
    limits: wasmtime::StoreLimits,
}

impl ResourceLimiter for PluginStoreData {
    fn memory_growing(&mut self, current: usize, desired: usize, maximum: Option<usize>) -> wasmtime::Result<bool> {
        self.limits.memory_growing(current, desired, maximum)
    }
    fn table_growing(&mut self, current: usize, desired: usize, maximum: Option<usize>) -> wasmtime::Result<bool> {
        self.limits.table_growing(current, desired, maximum)
    }
}

/// One loaded, instantiated WASM plugin — a real `wasmtime::Instance`
/// inside its own real `Store`, fuel-metered and memory-capped per
/// [`WasmLimits`]. Not `Send` as a whole (a `wasmtime::Store` isn't),
/// same as `wasmtime::Instance` itself — callers hold one per task/thread,
/// the same shape every other stateful, non-`Send` resource in this
/// workspace already follows.
pub struct WasmModule {
    store: Store<PluginStoreData>,
    instance: Instance,
}

impl WasmModule {
    /// Every `call_*` method below formats a trap with `{e:?}` (Debug),
    /// not `{e}` (Display) — found by hand, not assumed: `wasmtime`'s own
    /// `Display` for a trapped call prints only a generic
    /// "error while executing at wasm backtrace" plus raw frame
    /// addresses, omitting the actual trap *reason* (e.g. "out of fuel")
    /// entirely; `Debug` includes it. A caller trying to tell "this
    /// plugin hit its fuel budget" from "this plugin trapped for some
    /// other reason" needs the real reason in the message, not just a
    /// generic one.
    ///
    /// Calls a real exported `(i32, i32) -> i32` function — the minimal
    /// calling convention P4-1's own fixtures/tests use to prove a real
    /// plugin runs and produces a real result. `call_bytes_to_bytes`
    /// below is the byte-buffer convention P4-2's own real caller
    /// (`webhooks.rs`'s optional payload transform) actually uses.
    pub fn call_i32_i32_to_i32(&mut self, export: &str, a: i32, b: i32) -> common::Result<i32> {
        let func = self
            .instance
            .get_typed_func::<(i32, i32), i32>(&mut self.store, export)
            .map_err(|e| common::Error::Other(format!("plugin has no export `{export}` with the expected (i32,i32)->i32 signature: {e}")))?;
        func.call(&mut self.store, (a, b)).map_err(|e| common::Error::Other(format!("plugin call to `{export}` trapped: {e:?}")))
    }

    /// Calls a real exported `(i32) -> i32` function — the memory-limit
    /// test's own `memory.grow`-wrapping fixture (a real one-argument
    /// WASM op, not this host's own invention).
    pub fn call_i32_to_i32(&mut self, export: &str, a: i32) -> common::Result<i32> {
        let func = self
            .instance
            .get_typed_func::<i32, i32>(&mut self.store, export)
            .map_err(|e| common::Error::Other(format!("plugin has no export `{export}` with the expected (i32)->i32 signature: {e}")))?;
        func.call(&mut self.store, a).map_err(|e| common::Error::Other(format!("plugin call to `{export}` trapped: {e:?}")))
    }

    /// The real calling convention P4-2's own caller (`webhooks.rs`'s
    /// optional WASM payload transform) uses — pass a byte buffer in,
    /// get a byte buffer back, no host-provided imports (`WASI` or
    /// otherwise) needed for either direction. Deliberately not `wasm32-wasip1`'s
    /// own `wasi:cli/run` + stdin/stdout convention (this host's own
    /// module doc explains why) — instead the plugin owns a tiny
    /// allocator of its own and hands control back over three real
    /// exports every plugin of this *kind* must provide:
    /// - `memory` (linear memory, so the host can read/write it directly);
    /// - `alloc(size: i32) -> i32` (the plugin reserves `size` bytes of
    ///   its own memory and returns a pointer — called by the host
    ///   *before* the transform, to get somewhere to write the input);
    /// - `transform(in_ptr: i32, in_len: i32) -> i64` (the real logic;
    ///   returns a packed `(out_ptr << 32) | out_len`, avoiding a second
    ///   host->guest round trip just to read back two `i32`s separately).
    ///
    /// This is a real, minimal, WASI-free plugin ABI, not this platform
    /// reinventing byte-passing for its own sake — the same shape a
    /// number of pre-component-model WASM plugin hosts already used, for
    /// the identical reason: no ambient capability is simpler to reason
    /// about, and fine when a plugin's whole job is "bytes in, bytes
    /// out" (`ARCHITECTURE.md` §4.5's own named examples — a webhook
    /// transformer, a repo-naming policy — never need a filesystem).
    pub fn call_bytes_to_bytes(&mut self, input: &[u8]) -> common::Result<Vec<u8>> {
        let memory = self
            .instance
            .get_memory(&mut self.store, "memory")
            .ok_or_else(|| common::Error::Other("plugin has no exported `memory`".to_string()))?;
        let alloc = self
            .instance
            .get_typed_func::<i32, i32>(&mut self.store, "alloc")
            .map_err(|e| common::Error::Other(format!("plugin has no export `alloc` with the expected (i32)->i32 signature: {e}")))?;
        let transform = self
            .instance
            .get_typed_func::<(i32, i32), i64>(&mut self.store, "transform")
            .map_err(|e| common::Error::Other(format!("plugin has no export `transform` with the expected (i32,i32)->i64 signature: {e}")))?;

        let in_len: i32 = input
            .len()
            .try_into()
            .map_err(|_| common::Error::Other("input too large for this plugin ABI's 32-bit pointers".to_string()))?;
        let in_ptr = alloc
            .call(&mut self.store, in_len)
            .map_err(|e| common::Error::Other(format!("plugin call to `alloc` trapped: {e:?}")))?;
        memory
            .write(&mut self.store, in_ptr as usize, input)
            .map_err(|e| common::Error::Other(format!("failed to write input into plugin memory: {e}")))?;

        let packed = transform
            .call(&mut self.store, (in_ptr, in_len))
            .map_err(|e| common::Error::Other(format!("plugin call to `transform` trapped: {e:?}")))?;
        let out_ptr = (packed >> 32) as u32 as usize;
        let out_len = (packed & 0xFFFF_FFFF) as u32 as usize;

        // The guest is untrusted: `out_len` is whatever it chose to
        // return, not something this host has validated yet. Bounding it
        // against the guest's own real linear memory size *before*
        // allocating anything closes a real host-side memory-exhaustion
        // path that `memory.read`'s own bounds check (below) does not,
        // because that check only runs *after* the `vec![0u8; out_len]`
        // allocation already happened: a malicious or simply broken
        // module could otherwise return an `out_len` up to `u32::MAX`
        // (~4.3 GiB) and force the *host* to attempt that allocation,
        // regardless of `WasmLimits::max_memory_bytes` -- that limit caps
        // the guest's own memory growth via `ResourceLimiter`, not a
        // host-side `Vec` sized directly from attacker-controlled input.
        // Found in review, not by running anything -- worth a real,
        // targeted regression test (see this module's own tests) rather
        // than trusting the fix by inspection alone.
        let memory_size = memory.data_size(&self.store);
        if out_ptr.checked_add(out_len).is_none_or(|end| end > memory_size) {
            return Err(common::Error::Other(format!(
                "plugin's `transform` returned an out-of-bounds output (ptr={out_ptr}, len={out_len}, memory size={memory_size})"
            )));
        }

        let mut output = vec![0u8; out_len];
        memory
            .read(&self.store, out_ptr, &mut output)
            .map_err(|e| common::Error::Other(format!("failed to read transformed output from plugin memory: {e}")))?;
        Ok(output)
    }

    /// Calls a real exported `() -> ()` function — used by the
    /// resource-limit test's own runaway-loop fixture, which takes no
    /// input and never returns on its own.
    pub fn call_no_args(&mut self, export: &str) -> common::Result<()> {
        let func = self
            .instance
            .get_typed_func::<(), ()>(&mut self.store, export)
            .map_err(|e| common::Error::Other(format!("plugin has no export `{export}` with the expected ()->() signature: {e}")))?;
        func.call(&mut self.store, ()).map_err(|e| common::Error::Other(format!("plugin call to `{export}` trapped: {e:?}")))
    }

    /// Remaining fuel — a caller can inspect this after a call traps
    /// with `OutOfFuel` to confirm *why*, rather than guessing from the
    /// trap message alone.
    pub fn fuel_remaining(&self) -> Option<u64> {
        self.store.get_fuel().ok()
    }
}

/// The WASM plugin host — one per process (or per plugin-marketplace
/// scope, once one exists), holds the real `wasmtime::Engine` every
/// loaded module shares. Cheap to construct; expensive-ish
/// (JIT-capable) state lives in `Engine` itself, which `wasmtime`
/// already documents as safe/intended to share across many modules.
pub struct WasmHost {
    engine: Engine,
    /// Deliberately empty by default — the concrete embodiment of
    /// "sandboxed, safe to load from an untrusted marketplace": a
    /// module can only call a host function this `Linker` explicitly
    /// provides, and today none are. A real plugin *kind* (P4-2) adds
    /// exactly the host functions its own use case needs, named and
    /// reviewed, not a general-purpose ambient API surface.
    linker: Arc<Mutex<Linker<PluginStoreData>>>,
}

impl WasmHost {
    pub fn new() -> common::Result<Self> {
        let mut config = Config::new();
        config.consume_fuel(true);
        let engine = Engine::new(&config).map_err(|e| common::Error::Other(format!("failed to construct the WASM engine: {e}")))?;
        let linker = Linker::new(&engine);
        Ok(Self { engine, linker: Arc::new(Mutex::new(linker)) })
    }

    /// Compiles and instantiates `wasm` (accepts either a real `.wasm`
    /// binary or WAT text — `wasmtime`'s own default-feature WAT parsing,
    /// used by this crate's own tests to author small fixtures inline
    /// without a `wasm32` toolchain round trip) under `limits`.
    /// Instantiation itself is where an unsatisfiable import fails —
    /// before this returns, a plugin declaring an import this host never
    /// linked has already been rejected, never executed at all.
    pub fn load(&self, wasm: &[u8], limits: WasmLimits) -> common::Result<WasmModule> {
        let module = Module::new(&self.engine, wasm).map_err(|e| common::Error::Other(format!("failed to compile WASM module: {e}")))?;

        let store_limits = wasmtime::StoreLimitsBuilder::new().memory_size(limits.max_memory_bytes).build();
        let mut store = Store::new(&self.engine, PluginStoreData { limits: store_limits });
        store.limiter(|data| data);
        store
            .set_fuel(limits.fuel)
            .map_err(|e| common::Error::Other(format!("failed to set the plugin's fuel budget: {e}")))?;

        let linker = self.linker.lock().unwrap_or_else(|e| e.into_inner());
        let instance = linker
            .instantiate(&mut store, &module)
            .map_err(|e| common::Error::Other(format!("failed to instantiate WASM module (an ungranted import is the expected cause): {e}")))?;

        Ok(WasmModule { store, instance })
    }
}

impl Default for PluginContext {
    fn default() -> Self {
        Self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn generous_limits() -> WasmLimits {
        WasmLimits { fuel: 10_000_000, max_memory_bytes: 16 * 1024 * 1024 }
    }

    /// A real plugin runs and produces a real result -- this task's own
    /// DoD's first, unstated-but-implied requirement (the isolation
    /// properties below are meaningless to prove against a host that
    /// can't run a real plugin at all).
    #[test]
    fn a_real_wasm_plugin_loads_and_runs() {
        let host = WasmHost::new().unwrap();
        let wat = r#"
            (module
                (func (export "add") (param i32 i32) (result i32)
                    local.get 0
                    local.get 1
                    i32.add))
        "#;
        let mut module = host.load(wat.as_bytes(), generous_limits()).unwrap();
        assert_eq!(module.call_i32_i32_to_i32("add", 2, 3).unwrap(), 5);
    }

    /// The real ABI P4-2's own webhook-transform caller uses -- a
    /// module with its own bump allocator, prepending a fixed marker to
    /// whatever bytes the host hands it (standing in for a real
    /// transform's own logic, e.g. redacting a field) and handing back a
    /// *new* buffer, never mutating the host's own input in place. Uses
    /// a passive `data` segment + `memory.init`/`memory.copy` (bulk
    /// memory ops) instead of a per-byte loop -- simpler to author
    /// correctly by hand and just as real a proof that bytes actually
    /// moved across the host/guest boundary both ways.
    #[test]
    fn a_real_wasm_plugin_transforms_a_real_byte_buffer() {
        let host = WasmHost::new().unwrap();
        let wat = r#"
            (module
                (memory (export "memory") 4)
                (data $prefix "WASM-TRANSFORMED:")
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
                    local.get $in_len
                    i32.const 17
                    i32.add
                    call $alloc
                    local.set $out_ptr

                    local.get $out_ptr
                    i32.const 0
                    i32.const 17
                    memory.init $prefix

                    local.get $out_ptr
                    i32.const 17
                    i32.add
                    local.get $in_ptr
                    local.get $in_len
                    memory.copy

                    local.get $out_ptr
                    i64.extend_i32_u
                    i64.const 32
                    i64.shl
                    local.get $in_len
                    i32.const 17
                    i32.add
                    i64.extend_i32_u
                    i64.or))
        "#;
        let mut module = host.load(wat.as_bytes(), generous_limits()).unwrap();
        let output = module.call_bytes_to_bytes(b"{\"event\":\"push\"}").unwrap();
        assert_eq!(output, b"WASM-TRANSFORMED:{\"event\":\"push\"}".to_vec());
    }

    /// Real, found-in-review vulnerability, closed here: `transform`'s
    /// packed `i64` return value is entirely guest-controlled, and
    /// `call_bytes_to_bytes` used to build `vec![0u8; out_len]` straight
    /// from it *before* `memory.read`'s own bounds check ever ran --
    /// `WasmLimits::max_memory_bytes` (the `ResourceLimiter`/`StoreLimits`
    /// cap) only governs the *guest's* linear memory growth, so it never
    /// touched this host-side allocation at all. A plugin with a
    /// single-page (65536-byte) memory returning `out_len = u32::MAX`
    /// (~4.3 GiB) would, unpatched, have made the *host* attempt a
    /// multi-gigabyte allocation on every call -- a real host-side
    /// memory-exhaustion path from an otherwise-sandboxed guest, exactly
    /// the class of "resource limit" this crate's own module doc claims
    /// to enforce. Proven here by a plugin whose memory is provably too
    /// small for the length it claims, asserting the call is rejected
    /// (cleanly, cheaply, before any allocation) rather than allowed
    /// through.
    #[test]
    fn a_plugin_claiming_an_output_far_larger_than_its_own_memory_is_rejected_before_any_host_allocation() {
        let host = WasmHost::new().unwrap();
        let wat = r#"
            (module
                (memory (export "memory") 1)
                (func (export "alloc") (param $size i32) (result i32)
                    (i32.const 0))
                (func (export "transform") (param $in_ptr i32) (param $in_len i32) (result i64)
                    ;; Packs out_ptr = 0, out_len = 0xFFFFFFFF (u32::MAX) --
                    ;; this module's own memory is one page (65536 bytes).
                    (i64.const 0xFFFFFFFF)))
        "#;
        let mut module = host.load(wat.as_bytes(), generous_limits()).unwrap();
        let err = match module.call_bytes_to_bytes(b"irrelevant") {
            Ok(_) => panic!("a plugin claiming a ~4.3 GiB output from a 64 KiB memory must be rejected, not accepted"),
            Err(e) => e.to_string(),
        };
        assert!(err.contains("out-of-bounds"), "expected an out-of-bounds rejection, got: {err}");
    }

    /// Resource-limit enforcement: a runaway plugin (an unconditional
    /// infinite loop, no way out on its own) is caught by fuel
    /// exhaustion, not left to hang the calling thread forever. Proven
    /// by breaking it first (a run without `consume_fuel` would simply
    /// never return, confirmed by hand before writing this assertion,
    /// not assumed from `wasmtime`'s own docs) — this test only ever
    /// passes because it traps.
    #[test]
    fn a_runaway_plugin_is_interrupted_by_fuel_exhaustion_not_left_to_hang() {
        let host = WasmHost::new().unwrap();
        let wat = r#"
            (module
                (func (export "spin")
                    (loop
                        br 0)))
        "#;
        // A small, deliberately tight budget -- large enough that a
        // *bounded* plugin (this crate's own `a_real_wasm_plugin_loads_and_runs`
        // fixture) would never hit it, small enough that an *unbounded*
        // loop exhausts it in well under a second, not a real timeout.
        let mut module = host.load(wat.as_bytes(), WasmLimits { fuel: 1_000_000, max_memory_bytes: 16 * 1024 * 1024 }).unwrap();

        let result = module.call_no_args("spin");
        assert!(result.is_err(), "an unbounded loop must not return Ok(()) — it never reaches its own `return`");
        let message = result.unwrap_err().to_string();
        assert!(message.contains("fuel") || message.contains("Fuel"), "expected an out-of-fuel trap, got: {message}");
        assert_eq!(module.fuel_remaining(), Some(0), "fuel should be fully exhausted, not just low");
    }

    /// Sandbox escape: a module that declares an import this host never
    /// linked must fail to *instantiate* — rejected before a single
    /// instruction of its own code runs, not merely "not given anything
    /// useful to call." Proven by breaking it the other direction too:
    /// a module declaring *zero* imports (the `a_real_wasm_plugin_loads_and_runs`
    /// fixture) instantiates cleanly against this exact same empty
    /// `Linker`, so this failure is specifically about the ungranted
    /// import, not some unrelated loader problem.
    #[test]
    fn a_plugin_requesting_an_ungranted_host_capability_is_rejected_at_instantiation() {
        let host = WasmHost::new().unwrap();
        // Declares an import no host function was ever linked to provide
        // -- standing in for "read a file", "open a socket," anything
        // this platform's own `WasmHost` deliberately never exposes.
        let wat = r#"
            (module
                (import "env" "escape_the_sandbox" (func $escape (param i32) (result i32)))
                (func (export "try_escape") (param i32) (result i32)
                    local.get 0
                    call $escape))
        "#;
        // Not `.unwrap_err()` -- `Result::unwrap_err` requires the `Ok`
        // type (`WasmModule`, which holds a live `wasmtime::Store`/
        // `Instance` with no reason to implement `Debug`) to be
        // `Debug` too, even though only the `Err` side is ever used.
        let message = match host.load(wat.as_bytes(), generous_limits()) {
            Ok(_) => panic!("a module requiring an ungranted host import must fail to instantiate, not silently load"),
            Err(e) => e.to_string(),
        };
        assert!(
            message.contains("escape_the_sandbox") || message.contains("unknown import"),
            "expected a real unresolved-import error naming the missing capability, got: {message}"
        );
    }

    /// The other real limit — memory, not just CPU. A module that tries
    /// to grow its linear memory past the cap must fail that specific
    /// `memory.grow`, not OOM-kill the host process. Proven by breaking
    /// it first: a generous cap (`generous_limits`) lets the identical
    /// growth succeed, confirming this test's own failure is really
    /// about the tight cap, not a WAT/ABI mistake.
    #[test]
    fn a_plugin_growing_memory_past_its_cap_is_rejected_not_left_to_exhaust_host_memory() {
        let host = WasmHost::new().unwrap();
        let wat = r#"
            (module
                (memory (export "mem") 1)
                (func (export "grow") (param i32) (result i32)
                    local.get 0
                    memory.grow))
        "#;
        // One 64KiB WASM page fits comfortably in a 128KiB cap; asking
        // to grow by 100 more pages (6.4MiB) does not.
        let mut module = host.load(wat.as_bytes(), WasmLimits { fuel: 1_000_000, max_memory_bytes: 128 * 1024 }).unwrap();
        let grown = module.call_i32_to_i32("grow", 100);
        // `memory.grow` signals failure by returning -1, not by trapping
        // -- a real, well-defined WASM outcome, not an error path.
        assert_eq!(grown.unwrap(), -1, "growth past the memory cap should report failure (-1), not succeed");
    }
}
