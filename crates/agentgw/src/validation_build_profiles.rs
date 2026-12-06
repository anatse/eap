use std::collections::BTreeMap;

use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ValidationBuildProfile {
    #[serde(default)]
    pub(crate) environment: BTreeMap<String, String>,
    pub(crate) cache: Option<ValidationBuildCache>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ValidationBuildCache {
    pub(crate) claim_name: String,
    pub(crate) mount_path: String,
    #[serde(default)]
    pub(crate) environment: BTreeMap<String, String>,
}

pub(crate) fn parse(raw: &str) -> Result<BTreeMap<String, ValidationBuildProfile>, String> {
    if raw.trim().is_empty() {
        return Ok(BTreeMap::new());
    }
    let profiles: BTreeMap<String, ValidationBuildProfile> = serde_json::from_str(raw)
        .map_err(|error| format!("invalid validation build profiles: {error}"))?;
    for (image, profile) in &profiles {
        if image.trim().is_empty() || image.chars().any(char::is_whitespace) {
            return Err("validation build profile image keys must be non-empty image references".into());
        }
        for name in profile.environment.keys().chain(profile.cache.iter().flat_map(|cache| cache.environment.keys())) {
            if !valid_environment_name(name) {
                return Err(format!("invalid validation build environment variable name {name:?}"));
            }
        }
        if let Some(cache) = &profile.cache {
            if !valid_pvc_name(&cache.claim_name) {
                return Err(format!("invalid cache PVC name {:?}", cache.claim_name));
            }
            if !valid_mount_path(&cache.mount_path) {
                return Err(format!("invalid cache mount path {:?}", cache.mount_path));
            }
        }
    }
    Ok(profiles)
}

fn valid_environment_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some('_' | 'A'..='Z' | 'a'..='z'))
        && chars.all(|ch| matches!(ch, '_' | 'A'..='Z' | 'a'..='z' | '0'..='9'))
}

fn valid_pvc_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 253
        && name.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
                && label.as_bytes().last().is_some_and(u8::is_ascii_alphanumeric)
                && label.bytes().all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == b'-')
        })
}

fn valid_mount_path(value: &str) -> bool {
    let path = std::path::Path::new(value);
    let workspace = std::path::Path::new("/tmp/workspace");
    path.is_absolute()
        && path != std::path::Path::new("/")
        && path.components().all(|part| matches!(part, std::path::Component::RootDir | std::path::Component::Normal(_)))
        && !workspace.starts_with(path)
        && !path.starts_with(workspace)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profiles_are_exact_image_mappings_and_keep_language_env_opaque() {
        let parsed = parse(r#"{"ccache-image:1":{"environment":{"CCACHE_DIR":"/cache"},"cache":{"claim_name":"validation-cache","mount_path":"/cache","environment":{"CXX":"clang++"}}}}"#).unwrap();
        let profile = parsed.get("ccache-image:1").unwrap();
        assert_eq!(profile.environment.get("CCACHE_DIR").map(String::as_str), Some("/cache"));
        assert_eq!(profile.cache.as_ref().unwrap().environment.get("CXX").map(String::as_str), Some("clang++"));
        assert!(parsed.get("ccache-image:2").is_none());
    }

    #[test]
    fn profile_mount_cannot_hide_the_validation_workspace() {
        let result = parse(r#"{"image":{"cache":{"claim_name":"validation-cache","mount_path":"/tmp","environment":{}}}}"#);
        assert!(result.is_err());
    }
}
