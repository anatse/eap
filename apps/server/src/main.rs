//! Phase 0 (P0-0) skeleton binary.
//!
//! Deliberately plain — no tokio/axum yet. Those land in P0-1, which turns
//! this into a real HTTP server. Right now this exists only to prove the
//! workspace wires together: `common` compiles, `server` depends on it,
//! `cargo build --workspace` is green.

fn main() {
    println!("{} — server skeleton (Phase 0, P0-0)", common::platform_name());
}
