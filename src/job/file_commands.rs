use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use tracing::warn;

use super::env_file::Pairs;
use super::execute::{JobState, StepConclusion, StepResult};
use super::logs::LogSender;
use super::summary::runtime::Scope as SummaryScope;
use super::workspace::Workspace;

const EMPTY_NAME_ERROR: &str = "Value cannot be null. (Parameter 'name')";

#[derive(Clone, Copy)]
enum Kind {
    Path,
    Env,
    State,
    Output,
}

impl Kind {
    fn context(self) -> &'static str {
        match self {
            Self::Path => "path",
            Self::Env => "env",
            Self::State => "state",
            Self::Output => "output",
        }
    }
}

struct Parsed {
    kind: Kind,
    values: Vec<(String, String)>,
    error: Option<String>,
}

fn read(kind: Kind, path: &Path) -> Parsed {
    let mut parsed = Parsed {
        kind,
        values: Vec::new(),
        error: None,
    };
    // The path extension uses File.Exists; the key/value extensions open directly.
    if matches!(kind, Kind::Path) && !std::fs::metadata(path).is_ok_and(|file| file.is_file()) {
        return parsed;
    }
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            return parsed;
        }
        Err(error) => {
            parsed.error = Some(match error.kind() {
                std::io::ErrorKind::IsADirectory | std::io::ErrorKind::PermissionDenied => {
                    format!("Access to the path '{}' is denied.", path.display())
                }
                _ => error.to_string(),
            });
            return parsed;
        }
    };
    let text = crate::utils::text::decode_stream_text(&bytes);
    if matches!(kind, Kind::Path) {
        parsed.values = text
            .replace("\r\n", "\n")
            .replace('\r', "\n")
            .split('\n')
            .filter(|line| !line.is_empty())
            .map(|line| (String::new(), line.to_string()))
            .collect();
        return parsed;
    }
    for item in Pairs::new(text) {
        match item {
            Ok(pair) => parsed.values.push(pair),
            Err(error) => {
                parsed.error = Some(error.to_string());
                break;
            }
        }
    }
    parsed
}

pub(crate) struct Scope {
    files: Vec<(Kind, PathBuf)>,
    summary: Option<SummaryScope>,
    state_key: String,
    env_updates_start: usize,
}

impl Scope {
    pub(crate) async fn begin(
        job_state: &JobState,
        workspace: &Workspace,
        environment: &mut HashMap<String, String>,
        step_id: &str,
        state_key: &str,
        in_container: bool,
    ) -> Result<Self> {
        let parent = workspace
            .env_file()
            .parent()
            .context("command file has no parent")?;
        let suffix = uuid::Uuid::new_v4().to_string();
        let definitions = [
            (Some(Kind::Path), "GITHUB_PATH", "add_path_"),
            (Some(Kind::Env), "GITHUB_ENV", "set_env_"),
            (None, "GITHUB_STEP_SUMMARY", "step_summary_"),
            (Some(Kind::State), "GITHUB_STATE", "save_state_"),
            (Some(Kind::Output), "GITHUB_OUTPUT", "set_output_"),
        ];
        let mut created: Vec<PathBuf> = Vec::new();
        let mut files = Vec::new();
        let mut summary = None;
        for (kind, variable, prefix) in definitions {
            let name = format!("{prefix}{suffix}");
            let path = parent.join(&name);
            if let Err(error) = tokio::fs::write(&path, b"").await {
                for path in created {
                    remove(&path).await;
                }
                return Err(error).context("creating file command files");
            }
            created.push(path.clone());
            environment.insert(
                variable.into(),
                if in_container {
                    format!("/github/workflow/{name}")
                } else {
                    path.to_string_lossy().into_owned()
                },
            );
            if let Some(kind) = kind {
                files.push((kind, path));
            } else {
                summary = Some(SummaryScope::new(
                    job_state.summary_publisher.as_ref(),
                    &job_state.masks,
                    step_id,
                    path,
                ));
            }
        }
        Ok(Self {
            files,
            summary,
            state_key: state_key.into(),
            env_updates_start: job_state.env_updates.len(),
        })
    }

    pub(crate) async fn complete(
        mut self,
        job_state: &mut JobState,
        sender: &LogSender,
        mut result: Result<StepResult>,
    ) -> Result<StepResult> {
        // Stream commands run before file commands, including state saved by the
        // same handler. File assignments must win when they use the same name.
        if let Some(state) = job_state.action_states.remove("") {
            for (name, value) in state {
                job_state.save_action_state(&self.state_key, name, value);
            }
        }
        let files = self.files.clone();
        let commands = tokio::task::spawn_blocking(move || {
            files
                .into_iter()
                .map(|(kind, path)| read(kind, &path))
                .collect::<Vec<_>>()
        })
        .await;
        let mut failed = false;
        match commands {
            Ok(commands) => {
                for command in commands {
                    if matches!(command.kind, Kind::State)
                        && let Some(summary) = self.summary.take()
                    {
                        SummaryScope::complete(Some(summary), sender).await;
                    }
                    let mut error = command.error;
                    for (key, value) in command.values {
                        if matches!(command.kind, Kind::Output) && key.is_empty() {
                            error = Some(EMPTY_NAME_ERROR.into());
                            break;
                        }
                        match command.kind {
                            Kind::Path => {
                                if let Err(failure) = job_state.prepend_path(value) {
                                    error = Some(failure.to_string());
                                    break;
                                }
                            }
                            Kind::Env
                                if super::expression::eq_ignore_case(&key, "NODE_OPTIONS") =>
                            {
                                sender
                                    .error("Can't store NODE_OPTIONS output parameter using '$GITHUB_ENV' command.".into())
                                    .await;
                            }
                            Kind::Env => {
                                if key.is_empty() {
                                    job_state.env.insert(key, value);
                                    error = Some(EMPTY_NAME_ERROR.into());
                                    break;
                                }
                                job_state.set_env(key, value);
                            }
                            Kind::State => {
                                job_state.save_action_state(&self.state_key, key, value);
                            }
                            Kind::Output => {
                                job_state.set_output(key, value);
                            }
                        }
                    }
                    if let Some(error) = error {
                        failed = true;
                        sender
                            .error(format!(
                                "Unable to process file command '{}' successfully.",
                                command.kind.context()
                            ))
                            .await;
                        sender.error(error).await;
                    }
                }
            }
            Err(error) => {
                failed = true;
                sender
                    .error(format!("Unable to process file commands: {error}"))
                    .await;
            }
        }
        job_state.last_env_updates = job_state
            .env_updates
            .split_off(self.env_updates_start)
            .into_iter()
            .collect();
        SummaryScope::complete(self.summary.take(), sender).await;
        for (_, path) in self.files {
            remove(&path).await;
        }
        if failed
            && let Ok(step) = &mut result
            && step.conclusion != StepConclusion::Cancelled
        {
            step.conclusion = StepConclusion::Failed;
        }
        result
    }
}

async fn remove(path: &Path) {
    if let Err(error) = tokio::fs::remove_file(path).await
        && error.kind() != std::io::ErrorKind::NotFound
    {
        warn!(error = %error, "removing a file command file failed");
    }
}

#[cfg(test)]
#[path = "file_commands_test.rs"]
mod file_commands_test;
