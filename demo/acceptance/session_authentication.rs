// Independent acceptance oracle for the showcase fixture.
// Compile from a trusted checkout, with EAP_SESSION_SOURCE pointing at the
// candidate's session.rs. Run in an isolated validation environment.
mod candidate {
    include!(env!("EAP_SESSION_SOURCE"));
}

#[test]
fn rejects_expired_session() {
    assert!(!candidate::is_valid(90, 100));
}

#[test]
fn accepts_current_session() {
    assert!(candidate::is_valid(110, 100));
}
