// Independent acceptance oracle for the showcase fixture.
// Compile the candidate as a normal library first (no `--test`), then this
// test with `--extern candidate=<rlib>`. Building the candidate without
// `cfg(test)` is deliberate: `include!`-ing its source into the test crate
// would let a candidate branch on `cfg(test)` and pass here while the
// production build keeps the bug.

#[test]
fn rejects_expired_session() {
    assert!(!candidate::is_valid(90, 100));
}

#[test]
fn accepts_current_session() {
    assert!(candidate::is_valid(110, 100));
}
