    use super::*;

    #[test]
    fn a_second_acquire_for_the_same_subject_is_refused_while_the_first_is_held() {
        let in_flight: Arc<Mutex<HashMap<String, ()>>> = Arc::new(Mutex::new(HashMap::new()));
        let first = try_acquire_validation_slot(&in_flight, "alice").expect("first acquire for a free subject must succeed");
        assert!(try_acquire_validation_slot(&in_flight, "alice").is_none(), "a second concurrent acquire for the same subject must be refused");
        drop(first);
    }

    #[test]
    fn releasing_the_guard_frees_the_slot_for_reacquisition() {
        let in_flight: Arc<Mutex<HashMap<String, ()>>> = Arc::new(Mutex::new(HashMap::new()));
        let first = try_acquire_validation_slot(&in_flight, "alice").expect("first acquire must succeed");
        drop(first);
        assert!(try_acquire_validation_slot(&in_flight, "alice").is_some(), "the slot must be free again once the guard holding it is dropped");
    }

    #[test]
    fn two_different_subjects_each_get_their_own_slot() {
        let in_flight: Arc<Mutex<HashMap<String, ()>>> = Arc::new(Mutex::new(HashMap::new()));
        let alice = try_acquire_validation_slot(&in_flight, "alice");
        let bob = try_acquire_validation_slot(&in_flight, "bob");
        assert!(alice.is_some() && bob.is_some(), "one subject's in-flight validation must never block a different subject's own");
    }
