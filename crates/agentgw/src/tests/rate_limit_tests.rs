    use super::{
        AgentGateway, AgentRunBudgetConfig, RateLimitConfig, TokenBucket,
        agent_run_action_budget_exhausted, agent_run_policy_verdict,
        effective_agent_run_action_budget,
    };

    #[test]
    fn exhausted_bucket_reports_a_retry_delay() {
        let mut bucket = TokenBucket::with_config(RateLimitConfig::default());
        bucket.tokens = 0.0;
        let retry_after = bucket.try_consume().expect_err("an empty bucket must refuse immediately");
        assert_eq!(retry_after, 1, "at the default refill of one call per second the next token is one second away, got {retry_after}");
    }

    #[test]
    fn accepts_a_fast_demo_configuration_without_changing_the_default() {
        let config = RateLimitConfig::new(2.0, 1.0).expect("positive finite settings should be accepted");
        let mut bucket = TokenBucket::with_config(config);
        assert!(bucket.try_consume().is_ok());
        assert!(bucket.try_consume().is_ok());
        assert_eq!(bucket.try_consume().unwrap_err(), 1);
        assert_eq!(RateLimitConfig::default(), RateLimitConfig { burst: 300.0, refill_per_sec: 1.0 });
    }

    #[test]
    fn rejects_non_positive_or_non_finite_configuration() {
        assert!(RateLimitConfig::new(0.0, 1.0).is_err());
        assert!(RateLimitConfig::new(1.0, 0.0).is_err());
        assert!(RateLimitConfig::new(f64::NAN, 1.0).is_err());
        assert!(RateLimitConfig::new(1.0, f64::INFINITY).is_err());
    }

    #[test]
    fn agent_run_budget_is_positive_and_risk_specific() {
        let config = AgentRunBudgetConfig::new(7, 5, 2).expect("positive action budgets should be accepted");
        assert_eq!(config.low_actions, 7);
        assert_eq!(config.medium_actions, 5);
        assert_eq!(config.high_actions, 2);
        assert!(AgentRunBudgetConfig::new(0, 5, 2).is_err());
        assert!(AgentRunBudgetConfig::new(7, -1, 2).is_err());
        assert_eq!(AgentRunBudgetConfig::default(), AgentRunBudgetConfig { low_actions: 100, medium_actions: 50, high_actions: 10 });
    }

    #[test]
    fn repository_action_budget_overrides_are_live_per_risk_and_zero_is_unlimited() {
        let defaults = AgentRunBudgetConfig::default();
        let overrides = Some((Some(0), Some(3), None));
        assert_eq!(effective_agent_run_action_budget(overrides, metadata::RiskClass::Low, defaults), 0);
        assert_eq!(effective_agent_run_action_budget(overrides, metadata::RiskClass::Medium, defaults), 3);
        assert_eq!(effective_agent_run_action_budget(overrides, metadata::RiskClass::High, defaults), 10);
        assert_eq!(effective_agent_run_action_budget(None, metadata::RiskClass::Medium, defaults), 50);
        assert!(!agent_run_action_budget_exhausted(0, 10_000));
        assert!(agent_run_action_budget_exhausted(3, 3));
        assert!(!agent_run_action_budget_exhausted(3, 2));
        assert_eq!(
            agent_run_policy_verdict("human_gate", "approval required".to_string(), false, 10_000, 0, None),
            ("human_gate".to_string(), "approval required".to_string()),
            "an unlimited budget must not override the existing human gate",
        );
    }

    #[test]
    fn sandbox_profile_selects_runtime_class_and_fails_closed_for_gated_runs() {
        assert_eq!(AgentGateway::runtime_class_for_sandbox_profile("isolated", None).unwrap(), None);
        assert_eq!(AgentGateway::runtime_class_for_sandbox_profile("isolated", Some("kata-qemu")).unwrap().as_deref(), Some("kata-qemu"));
        assert!(AgentGateway::runtime_class_for_sandbox_profile("isolated-human-gated", None).is_err());
        assert_eq!(AgentGateway::runtime_class_for_sandbox_profile("isolated-human-gated", Some("kata-qemu")).unwrap().as_deref(), Some("kata-qemu"));
        assert!(AgentGateway::runtime_class_for_sandbox_profile("untrusted", Some("kata-qemu")).is_err());
    }
