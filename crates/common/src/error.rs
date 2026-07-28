//! Shared error type for every trait crate (`ARCHITECTURE.md` §7:
//! "common: errors, ids, tracing setup — depended on by everyone").
//! Deliberately small — one enum, not a per-crate error zoo — since every
//! trait in §3.4 returns a plain `Result<T>` and callers (mostly
//! `apps/server`) need one error shape to match on, not five.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error("not found: {0}")]
    NotFound(String),

    #[error("invalid input: {0}")]
    InvalidInput(String),

    /// The caller is authenticated but not *authorized* for this action on
    /// this resource (P1-5, `ARCHITECTURE.md` §4.4a). Deliberately distinct
    /// from [`Error::NotFound`] and [`Error::InvalidInput`]: `apps/server`
    /// maps this — and only this — to HTTP 403, so an authorization denial
    /// can never be confused with "you sent us nonsense" at the boundary.
    ///
    /// The message is for *our* logs, not for the caller: handlers return a
    /// fixed, resource-shape-free string to the client, since a detailed
    /// denial reason is itself an information leak about a resource the
    /// caller was just told it may not see.
    #[error("forbidden: {0}")]
    Forbidden(String),

    /// A trait method that exists (the trait is the compass, per
    /// `IMPLEMENTATION_PRINCIPLES.md` §1) but has no real implementation
    /// yet — never a silent stand-in, always a clearly labeled gap tagged
    /// with the task expected to build it for real (see `ARCHITECTURE.md`
    /// §3.4's P1-1 note).
    #[error("not yet implemented: {0}")]
    NotImplemented(&'static str),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("{0}")]
    Other(String),
}

pub type Result<T> = std::result::Result<T, Error>;
