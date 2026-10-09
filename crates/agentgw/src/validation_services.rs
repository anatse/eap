//! Operator-owned service profiles for validation (REQ-VAL-003/005).
//! Repository tasks carry names only; images never come from their declarations.

use std::collections::BTreeSet;

use crate::{jenkins_runner::Runner, ValidationCommand};

const POSTGRES_VECTOR_IMAGE_ENV: &str = "APP_VALIDATION_POSTGRES_VECTOR_IMAGE";

#[derive(Debug, Clone, Default)]
pub struct ValidationServiceProfiles {
    postgres_vector_image: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedValidationService {
    pub name: String,
    pub image: String,
}

impl ValidationServiceProfiles {
    pub fn from_env() -> Result<Self, String> {
        let image = match std::env::var(POSTGRES_VECTOR_IMAGE_ENV) {
            Ok(image) => Some(image),
            Err(std::env::VarError::NotPresent) => None,
            Err(std::env::VarError::NotUnicode(_)) => {
                return Err(format!("{POSTGRES_VECTOR_IMAGE_ENV} is not valid UTF-8"));
            }
        };
        Self::from_postgres_vector_image(image)
    }

    pub fn from_postgres_vector_image(image: Option<String>) -> Result<Self, String> {
        if image.as_deref().is_some_and(|image| !digest_pinned_image(image)) {
            return Err(format!("{POSTGRES_VECTOR_IMAGE_ENV} must be an image reference pinned by @sha256:<64 hex digits>"));
        }
        Ok(Self { postgres_vector_image: image })
    }

    /// Resolve the union once for the selected dependency closure. A shared service
    /// requested by two tasks is one fixture, not a duplicate Pod container.
    pub fn resolve(&self, commands: &[ValidationCommand]) -> Result<Vec<ResolvedValidationService>, String> {
        let mut names = BTreeSet::new();
        for command in commands {
            let mut task_names = BTreeSet::new();
            for name in &command.services {
                if name != "postgres-vector" {
                    return Err(format!("task {} declares unknown service profile {name:?}", command.id));
                }
                if !task_names.insert(name) {
                    return Err(format!("task {} declares duplicate service profile {name:?}", command.id));
                }
                names.insert(name);
            }
        }
        names.into_iter().map(|name| {
            let image = self.postgres_vector_image.as_ref()
                .ok_or_else(|| format!("service profile {name:?} is disabled; configure {POSTGRES_VECTOR_IMAGE_ENV}"))?;
            Ok(ResolvedValidationService { name: name.clone(), image: image.clone() })
        }).collect()
    }
}

/// Called before minting clone credentials or invoking either external runner.
/// Task 1.2 supplies the Kubernetes fixture implementation; until that is present
/// no configured profile can silently execute without its promised service.
pub fn admit_service_profiles(
    commands: &[ValidationCommand],
    profiles: &ValidationServiceProfiles,
    runner: Runner,
    supported_local_profiles: &[&str],
) -> Result<Vec<ResolvedValidationService>, String> {
    let resolved = profiles.resolve(commands)?;
    if !resolved.is_empty() && runner == Runner::Jenkins {
        return Err("runner jenkins does not support validation service profiles".into());
    }
    if let Some(profile) = resolved.iter().find(|profile| !supported_local_profiles.contains(&profile.name.as_str())) {
        return Err(format!("runner local does not support validation service profile {:?}", profile.name));
    }
    Ok(resolved)
}

fn digest_pinned_image(image: &str) -> bool {
    let Some((name, digest)) = image.split_once("@sha256:") else { return false };
    !name.is_empty()
        && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"/._-:".contains(&byte))
        && digest.len() == 64
        && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[cfg(test)]
mod validation_service_profiles_tests {
    use super::*;

    fn commands(yaml: &str) -> Vec<ValidationCommand> {
        crate::parse_validation_task_graph(yaml.as_bytes()).expect("repository declaration")
    }

    fn image() -> String {
        format!("registry.internal/pgvector@sha256:{}", "a".repeat(64))
    }

    fn profiles() -> ValidationServiceProfiles {
        ValidationServiceProfiles::from_postgres_vector_image(Some(image())).unwrap()
    }

    #[test]
    fn profiles_are_carried_from_repository_and_resolve_once_for_dependencies() {
        let commands = commands("tasks:\n  - id: setup\n    type: test\n    command: [\"true\"]\n    services: [postgres-vector]\n  - id: test\n    type: test\n    depends_on: [setup]\n    command: [\"true\"]\n    services: [postgres-vector]\n");
        assert_eq!(commands[0].services, ["postgres-vector"]);
        let resolved = admit_service_profiles(&commands, &profiles(), Runner::Local, &["postgres-vector"]).unwrap();
        assert_eq!(resolved, [ResolvedValidationService { name: "postgres-vector".into(), image: image() }]);
    }

    #[test]
    fn disabled_profiles_and_unpinned_operator_images_are_rejected() {
        let commands = commands("tasks:\n  - id: test\n    type: test\n    command: [\"true\"]\n    services: [postgres-vector]\n");
        let error = admit_service_profiles(&commands, &ValidationServiceProfiles::default(), Runner::Local, &["postgres-vector"]).unwrap_err();
        assert!(error.contains("disabled"), "{error}");
        for image in ["postgres:latest", "postgres:17", "postgres@sha256:abc", "postgres@sha256:", "", "user:secret@registry/pg@sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"] {
            assert!(ValidationServiceProfiles::from_postgres_vector_image(Some(image.into())).is_err(), "{image}");
        }
    }

    #[test]
    fn unsupported_jenkins_and_local_runtimes_are_rejected() {
        let commands = commands("tasks:\n  - id: test\n    type: test\n    command: [\"true\"]\n    services: [postgres-vector]\n");
        for runner in [Runner::Jenkins, Runner::Local] {
            let error = admit_service_profiles(&commands, &profiles(), runner, &[]).unwrap_err();
            assert!(error.contains("does not support"), "{error}");
        }
    }

    #[test]
    fn legacy_tasks_need_no_operator_service_configuration() {
        let commands = commands("tasks:\n  - id: test\n    type: test\n    command: [\"true\"]\n");
        for runner in [Runner::Local, Runner::Jenkins] {
            assert!(admit_service_profiles(&commands, &ValidationServiceProfiles::default(), runner, &[]).unwrap().is_empty());
        }
    }

    #[test]
    fn forged_commands_cannot_bypass_profile_validation() {
        let mut commands = commands("tasks:\n  - id: test\n    type: test\n    command: [\"true\"]\n");
        commands[0].services = vec!["production-postgres".into()];
        assert!(profiles().resolve(&commands).unwrap_err().contains("unknown service profile"));
        commands[0].services = vec!["postgres-vector".into(), "postgres-vector".into()];
        assert!(profiles().resolve(&commands).unwrap_err().contains("duplicate service profile"));
    }
}
