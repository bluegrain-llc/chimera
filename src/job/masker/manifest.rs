use anyhow::{Result, anyhow};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;

use super::SecretMasker;
use crate::job::schema::JobManifest;

impl SecretMasker {
    pub(crate) fn add_manifest(&self, manifest: &JobManifest) -> Result<()> {
        for (name, variable) in &manifest.variables {
            if variable.is_secret && !debug_variable(name) {
                self.add_variable(&variable.value);
            }
        }
        if let Some(secrets) = manifest
            .context_data
            .get("secrets")
            .and_then(serde_json::Value::as_object)
        {
            for (name, value) in secrets {
                if !debug_variable(name)
                    && let Some(value) = value.as_str()
                {
                    self.add_variable(value);
                }
            }
        }
        for endpoint in &manifest.resources.endpoints {
            if let Some(authorization) = &endpoint.authorization {
                for value in authorization.parameters.values() {
                    self.add(value);
                }
            }
        }
        if let Some(token) = manifest.github_token() {
            self.add_variable(token);
            self.add(&STANDARD.encode(format!("x-access-token:{token}")));
        }
        let patterns: Vec<_> = manifest
            .mask
            .iter()
            .filter_map(|hint| {
                let kind = hint.get("type").or_else(|| hint.get("Type"));
                let regex = kind.is_some_and(|kind| {
                    kind.as_u64() == Some(2)
                        || kind
                            .as_str()
                            .is_some_and(|value| value.eq_ignore_ascii_case("regex"))
                });
                if !regex {
                    tracing::warn!("Ignoring unsupported secret mask hint type");
                    return None;
                }
                hint.get("value")
                    .or_else(|| hint.get("Value"))
                    .and_then(serde_json::Value::as_str)
            })
            .collect();
        for pattern in &patterns {
            self.add(pattern);
        }
        let mut invalid = false;
        for pattern in patterns {
            invalid |= self.add_regex(pattern).is_err();
        }
        if invalid {
            // Parser diagnostics can contain the secret-bearing pattern itself.
            return Err(anyhow!("Invalid server-provided secret mask"));
        }
        Ok(())
    }
}

fn debug_variable(name: &str) -> bool {
    name.eq_ignore_ascii_case("ACTIONS_STEP_DEBUG")
        || name.eq_ignore_ascii_case("ACTIONS_RUNNER_DEBUG")
}
