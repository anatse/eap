    use super::*;

    #[test]
    fn an_acquire_beyond_the_configured_limit_is_refused() {
        let in_flight: Arc<Mutex<HashMap<String, usize>>> = Arc::new(Mutex::new(HashMap::new()));
        let first = try_acquire_validation_slot(&in_flight, "alice", 1).expect("first acquire for a free subject must succeed");
        assert!(try_acquire_validation_slot(&in_flight, "alice", 1).is_none(), "a second concurrent acquire over the limit must be refused");
        drop(first);
    }

    #[test]
    fn releasing_the_guard_frees_the_slot_for_reacquisition() {
        let in_flight: Arc<Mutex<HashMap<String, usize>>> = Arc::new(Mutex::new(HashMap::new()));
        let first = try_acquire_validation_slot(&in_flight, "alice", 1).expect("first acquire must succeed");
        drop(first);
        assert!(try_acquire_validation_slot(&in_flight, "alice", 1).is_some(), "the slot must be free again once the guard holding it is dropped");
    }

    #[test]
    fn two_different_subjects_each_get_their_own_slot() {
        let in_flight: Arc<Mutex<HashMap<String, usize>>> = Arc::new(Mutex::new(HashMap::new()));
        let alice = try_acquire_validation_slot(&in_flight, "alice", 1);
        let bob = try_acquire_validation_slot(&in_flight, "bob", 1);
        assert!(alice.is_some() && bob.is_some(), "one subject's in-flight validation must never block a different subject's own");
    }

    /// The operator limit is configurable: two slots are allowed when the
    /// dynamic parameter says two, not just one.
    #[test]
    fn the_guard_honours_a_configured_limit_above_one() {
        let in_flight: Arc<Mutex<HashMap<String, usize>>> = Arc::new(Mutex::new(HashMap::new()));
        let first = try_acquire_validation_slot(&in_flight, "alice", 2).expect("first slot");
        let second = try_acquire_validation_slot(&in_flight, "alice", 2).expect("second slot");
        assert!(try_acquire_validation_slot(&in_flight, "alice", 2).is_none(), "a third slot is over the configured limit");
        drop(first);
        let third = try_acquire_validation_slot(&in_flight, "alice", 2).expect("a released slot is reusable before the other finishes");
        drop(second);
        assert_eq!(in_flight.lock().unwrap().get("alice").copied(), Some(1), "the remaining guard still counts");
        drop(third);
        assert!(in_flight.lock().unwrap().get("alice").is_none(), "the last guard removes the subject's entry");
    }
