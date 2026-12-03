//! Operator-owned service profiles for validation (REQ-VAL-003/005).
//! Repository tasks carry names only; images never come from their declarations.

use std::collections::BTreeSet;

use crate::{jenkins_runner::Runner, ValidationCommand};

const POSTGRES_VECTOR_IMAGE_ENV: &str = "APP_VALIDATION_POSTGRES_VECTOR_IMAGE";

#[derive(Debug, Clone, Default)]
pub struct ValidationServiceProfiles {
    postgres_vector_image: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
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
/// Supported profiles must match the selected runner's actual fixture implementation.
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


pub const POSTGRES_MAINTENANCE_URL: &str = "postgres://validation@127.0.0.1:5432/postgres";
pub const SERVICE_STARTUP_TIMEOUT_SECONDS: u64 = 120;
const SERVICE_PREFLIGHT_SECONDS: u64 = 60;

/// Fail closed on clusters where native sidecars are not a stable API.
pub fn require_native_sidecars(major: &str, minor: &str) -> Result<(), String> {
    let major = major.parse::<u32>().ok();
    let minor = minor.trim_end_matches('+').parse::<u32>().ok();
    if major == Some(1) && minor.is_some_and(|minor| minor >= 33) {
        Ok(())
    } else {
        Err("postgres-vector requires Kubernetes 1.33 or later with native sidecars".into())
    }
}

/// Apply the operator-owned fixture to the actual validation Pod spec. Neither the
/// repository nor its build image can supply a container, host address or credential.
pub fn configure_postgres_runtime(
    pod: &mut serde_json::Value,
    services: &[ResolvedValidationService],
) -> Result<(), String> {
    if services.is_empty() {
        return Ok(());
    }
    if services.len() != 1 || services[0].name != "postgres-vector" || !digest_pinned_image(&services[0].image) {
        return Err("invalid or conflicting resolved validation service profiles".into());
    }
    let image = &services[0].image;
    let mut init = pod["initContainers"].as_array().cloned().ok_or("validation Pod has no init containers")?;
    let startup = "set -eu; initdb -D /tmp/validation-postgres/data -U validation --auth=trust --encoding=UTF8 --no-locale; exec postgres -D /tmp/validation-postgres/data -c listen_addresses=127.0.0.1 -c unix_socket_directories=/tmp/validation-postgres -c shared_buffers=32MB -c max_connections=40";
    let preflight = format!(
        "set -eu; echo 'SERVICE_PREFLIGHT status=started'; deadline=$(($(date +%s) + {SERVICE_PREFLIGHT_SECONDS})); while ! timeout 5s psql -X -v ON_ERROR_STOP=1 -c 'CREATE EXTENSION IF NOT EXISTS vector; CREATE EXTENSION IF NOT EXISTS ltree;' > /tmp/preflight-result 2>&1; do if [ $(date +%s) -ge $deadline ]; then cat /tmp/preflight-result; echo 'SERVICE_PREFLIGHT status=failed reason=postgres_not_ready_or_extensions_unavailable' >&2; exit 1; fi; sleep 1; done; cat /tmp/preflight-result; echo 'SERVICE_PREFLIGHT status=ready'"
    );
    let security = serde_json::json!({
        "runAsNonRoot": true, "runAsUser": 999, "runAsGroup": 999,
        "allowPrivilegeEscalation": false, "readOnlyRootFilesystem": true,
        "capabilities": { "drop": ["ALL"] }
    });
    init.splice(0..0, [
        serde_json::json!({
            "name": "postgres-vector", "image": image, "restartPolicy": "Always",
            "command": ["sh", "-c", startup],
            "securityContext": security,
            "resources": { "requests": { "cpu": "100m", "memory": "128Mi" }, "limits": { "cpu": "1", "memory": "512Mi" } },
            "volumeMounts": [{ "name": "validation-postgres", "mountPath": "/tmp/validation-postgres" }],
            "readinessProbe": { "exec": { "command": ["pg_isready", "-h", "127.0.0.1", "-U", "validation", "-d", "postgres"] }, "periodSeconds": 2, "timeoutSeconds": 1 }
        }),
        serde_json::json!({
            "name": "service-preflight", "image": image, "command": ["sh", "-c", preflight],
            "env": [
                { "name": "PGHOST", "value": "127.0.0.1" },
                { "name": "PGUSER", "value": "validation" },
                { "name": "PGDATABASE", "value": "postgres" },
                { "name": "PGCONNECT_TIMEOUT", "value": "1" }
            ],
            "securityContext": security,
            "resources": { "requests": { "cpu": "50m", "memory": "32Mi" }, "limits": { "cpu": "200m", "memory": "128Mi" } },
            "volumeMounts": [{ "name": "validation-preflight", "mountPath": "/tmp" }]
        }),
    ]);
    pod["initContainers"] = serde_json::json!(init);
    pod["securityContext"]["fsGroup"] = serde_json::json!(1000);
    pod["terminationGracePeriodSeconds"] = serde_json::json!(10);
    let volumes = pod["volumes"].as_array_mut().ok_or("validation Pod has no volumes")?;
    volumes.push(serde_json::json!({ "name": "validation-postgres", "emptyDir": { "sizeLimit": "2Gi" } }));
    volumes.push(serde_json::json!({ "name": "validation-preflight", "emptyDir": { "sizeLimit": "1Mi" } }));
    let containers = pod["containers"].as_array_mut().ok_or("validation Pod has no main containers")?;
    for container in containers {
        let env = container["env"].as_array_mut().ok_or("validation container has no environment")?;
        env.push(serde_json::json!({ "name": "TEST_PG_MAINTENANCE_URL", "value": POSTGRES_MAINTENANCE_URL }));
    }
    Ok(())
}

#[cfg(test)]
mod validation_postgres_config_tests {
    use super::*;

    #[test]
    fn older_or_unknown_clusters_are_rejected() {
        for (major, minor) in [("1", "28"), ("1", "32"), ("", ""), ("2", "0"), ("1", "unknown")] {
            assert!(require_native_sidecars(major, minor).is_err());
        }
        assert!(require_native_sidecars("1", "35").is_ok());
        assert!(require_native_sidecars("1", "33+").is_ok());
    }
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
