// Independent acceptance oracle for the showcase fixture.
// The candidate is compiled as a normal library first (no `--test`), then
// this test is linked with `--extern candidate=...`. Building the candidate
// without `cfg(test)` is deliberate: `include!`-ing its source into the test
// crate would let a candidate branch on `cfg(test)` and pass here while the
// production build keeps the bug.
//
// This is a finite set of cases for REQ-AUTH-001, not a proof for every
// possible input. Equality of expiry and now is intentionally not defined:
// the requirement speaks only of an expiration earlier than the current time.

#[test]
fn rejects_expired_session() {
    assert!(!candidate::is_valid(90, 100));
}

#[test]
fn rejects_long_expired_session() {
    assert!(!candidate::is_valid(0, 1_000_000));
}

#[test]
fn accepts_current_session() {
    assert!(candidate::is_valid(110, 100));
}

#[test]
fn accepts_far_future_session() {
    assert!(candidate::is_valid(1_000_000, 100));
}
