use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::job::commands::{
    ALLOW_UNSECURE_COMMANDS_ENV, ALLOW_UNSECURE_STOP_TOKENS_ENV, CommandPolicy, WorkflowCommand,
    is_weak_stop_token, parse_command, resumes_commands,
};
use crate::job::execute::JobState;
use crate::job::issues::IssueContext;
use crate::job::logs::LogSender;
use crate::job::masker::SecretMasker;
use crate::job::matchers::{MatcherRegistry, MatcherSet};

#[derive(Clone, Default)]
pub struct OutputCommands {
    serial: Arc<tokio::sync::Mutex<()>>,
    state: Arc<Mutex<CommandState>>,
}

#[derive(Default)]
struct CommandState {
    matchers: MatcherRegistry,
}

/// Command suspension and buffers belong to one handler, shared by its streams.
/// Matcher registration belongs to the job; matcher capture state is local.
#[derive(Clone)]
pub struct OutputProcessor {
    sender: LogSender,
    masks: SecretMasker,
    env_buf: Arc<tokio::sync::Mutex<Vec<(String, String)>>>,
    path_buf: Arc<tokio::sync::Mutex<Vec<String>>>,
    output_buf: Arc<tokio::sync::Mutex<Vec<(String, String)>>>,
    state_buf: Arc<tokio::sync::Mutex<Vec<(String, String)>>>,
    commands: OutputCommands,
    stop_token: Arc<Mutex<Option<String>>>,
    matcher_set: Arc<Mutex<MatcherSet>>,
    matcher_timeout: Duration,
    issue_context: IssueContext,
    server_url: String,
    command_failed: Arc<AtomicBool>,
    echo: Arc<AtomicBool>,
    debug_enabled: bool,
    enhanced_annotations: bool,
    deprecate_output_commands: bool,
    policy: CommandPolicy,
}

impl OutputProcessor {
    pub fn new(
        sender: LogSender,
        masks: SecretMasker,
        debug_enabled: bool,
        policy: CommandPolicy,
    ) -> Self {
        let commands = OutputCommands::default();
        let matcher_set = commands
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .matchers
            .subscribe();
        Self {
            sender,
            masks,
            debug_enabled,
            policy,
            commands,
            stop_token: Default::default(),
            matcher_set,
            matcher_timeout: Duration::from_secs(1),
            env_buf: Default::default(),
            path_buf: Default::default(),
            output_buf: Default::default(),
            state_buf: Default::default(),
            issue_context: Default::default(),
            server_url: "https://github.com".into(),
            command_failed: Default::default(),
            echo: Arc::new(AtomicBool::new(debug_enabled)),
            enhanced_annotations: true,
            deprecate_output_commands: false,
        }
    }

    pub fn for_job(sender: LogSender, job: &JobState, policy: CommandPolicy) -> Self {
        let mut processor = Self::new(sender, job.masks.clone(), job.debug_enabled, policy);
        processor.commands = job.output_commands.clone();
        processor.matcher_set = processor
            .commands
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .matchers
            .subscribe();
        processor
            .matcher_set
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .set_timeout(job.matcher_timeout);
        processor.matcher_timeout = job.matcher_timeout;
        processor.issue_context = job.issue_context.clone();
        processor.server_url = job
            .context_data
            .get("github")
            .and_then(|github| github.get("server_url"))
            .and_then(serde_json::Value::as_str)
            .filter(|url| !url.is_empty())
            .unwrap_or("https://github.com")
            .into();
        processor.enhanced_annotations = job.enhanced_annotations;
        processor.deprecate_output_commands = job.deprecate_output_commands;
        processor
    }

    pub fn fork_stream(&self) -> Self {
        let mut stream = self.clone();
        stream.matcher_set = self
            .commands
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .matchers
            .subscribe();
        stream
            .matcher_set
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .set_timeout(self.matcher_timeout);
        stream
    }

    pub fn command_failed(&self) -> bool {
        self.command_failed.load(Ordering::Relaxed)
    }

    pub async fn process_line(&self, line: &str) {
        let serial = self.commands.serial.lock().await;
        let stopped = self
            .stop_token
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        if let Some(token) = stopped {
            if resumes_commands(line, &token) {
                *self
                    .stop_token
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
                self.sender.send(line.to_string()).await;
                return;
            }
            drop(serial);
            self.process_regular(line).await;
            return;
        }
        let Some(command) = parse_command(line) else {
            drop(serial);
            self.process_regular(line).await;
            return;
        };
        if matches!(&command, WorkflowCommand::Issue(issue) if issue.level == super::issues::IssueLevel::Notice)
            && !self.enhanced_annotations
        {
            drop(serial);
            self.process_regular(line).await;
            return;
        }
        if self.echo.load(Ordering::Relaxed)
            && !matches!(
                command,
                WorkflowCommand::Issue(_)
                    | WorkflowCommand::Debug(_)
                    | WorkflowCommand::AddMask(_)
                    | WorkflowCommand::StopCommands(_)
            )
        {
            self.sender.send(line.to_string()).await;
        }
        match command {
            WorkflowCommand::SetEnv { name, value } => {
                if self.reject_unsecure(line, "set-env").await || self.reject_missing_name(line,"set-env",&name).await {return;}
                if name.eq_ignore_ascii_case("NODE_OPTIONS") {
                    self.sender.error("Can't update NODE_OPTIONS environment variable using ::set-env:: command.".into()).await;
                    return;
                }
                self.env_buf.lock().await.push((name,value));
            }
            WorkflowCommand::SetOutput {name,value} => {
                self.deprecated("set-output").await;
                if !self.reject_missing_name(line,"set-output",&name).await {self.output_buf.lock().await.push((name,value));}
            }
            WorkflowCommand::SaveState {name,value} => {
                self.deprecated("save-state").await;
                if !self.reject_missing_name(line,"save-state",&name).await {self.state_buf.lock().await.push((name,value));}
            }
            WorkflowCommand::AddPath(path) => {
                if self.reject_unsecure(line,"add-path").await {return;}
                if path.is_empty() {self.fail_command(line,"Value cannot be null. (Parameter 'path')".into()).await;return;}
                self.path_buf.lock().await.push(path);
            }
            WorkflowCommand::AddMask(secret) => {
                if secret.trim().is_empty() {self.sender.warning("Can't add secret mask for empty string in ##[add-mask] command.".into()).await;return;}
                if self.echo.load(Ordering::Relaxed) {self.sender.send("::add-mask::***".into()).await;}
                self.masks.add(&secret);
                for part in secret.lines().map(str::trim).filter(|part| !part.is_empty()) {self.masks.add(part);}
            }
            WorkflowCommand::Debug(message) => {
                if self.debug_enabled {self.sender.send(format!("##[debug]{message}")).await;}
            }
            WorkflowCommand::Issue(mut issue) => {
                issue.prepare_command(&self.issue_context);
                self.sender.issue(issue,None).await;
            }
            WorkflowCommand::Echo(value) => match value.trim().to_ascii_lowercase().as_str() {
                "on" => self.echo.store(true,Ordering::Relaxed),
                "off" => self.echo.store(false,Ordering::Relaxed),
                _ => self.fail_command(line,format!("Invalid echo command value. Possible values can be: 'on', 'off'. Current value is: '{value}'.")).await,
            },
            WorkflowCommand::Group(title) => self.sender.send(format!("##[group]{title}")).await,
            WorkflowCommand::EndGroup => self.sender.send("##[endgroup]".into()).await,
            WorkflowCommand::StopCommands(token) => self.stop_commands(line,token).await,
            WorkflowCommand::AddMatcher(file) => {
                if file.is_empty() {self.sender.warning("File path must be specified.".into()).await;return;}
                self.change_matchers(line,Some(file),None,false).await;
            }
            WorkflowCommand::RemoveMatcher {owner,file} => {
                if !owner.is_empty() && !file.is_empty() {
                    self.sender.warning("Either specify an owner name or a file path in ##[remove-matcher] command. Both values cannot be set.".into()).await;
                } else if owner.is_empty() && file.is_empty() {
                    self.sender.warning("Either an owner name or a file path must be specified in ##[remove-matcher] command.".into()).await;
                } else {
                    self.change_matchers(line,(!file.is_empty()).then_some(file),(!owner.is_empty()).then_some(owner),true).await;
                }
            }
        }
    }

    async fn deprecated(&self, command: &str) {
        if self.deprecate_output_commands {
            self.sender.warning(format!("The `{command}` command is deprecated and will be disabled soon. Please upgrade to using Environment Files. For more information see: https://github.blog/changelog/2022-10-11-github-actions-deprecating-save-state-and-set-output-commands/")).await;
        }
    }

    async fn reject_missing_name(&self, line: &str, command: &str, name: &str) -> bool {
        if !name.is_empty() {
            return false;
        }
        self.fail_command(
            line,
            format!("Required field 'name' is missing in ##[{command}] command."),
        )
        .await;
        true
    }

    async fn change_matchers(
        &self,
        line: &str,
        file: Option<String>,
        owner: Option<String>,
        remove: bool,
    ) {
        let state = self.commands.state.clone();
        let file = file.map(|file| {
            let file = self.issue_context.host_path(std::path::Path::new(&file));
            if file.is_absolute() {
                file
            } else {
                self.issue_context.workspace.join(file)
            }
        });
        let result = tokio::task::spawn_blocking(move || {
            let mut state = state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(owner) = owner {
                state.matchers.remove_owner(&owner);
                return Ok(());
            }
            let Some(file) = file else {
                return Ok(());
            };
            if remove {
                state.matchers.remove_file(&file)
            } else {
                state.matchers.add_file(&file)
            }
        })
        .await;
        match result {
            Ok(Ok(())) => {}
            Ok(Err(error)) => self.fail_command(line, format!("{error:#}")).await,
            Err(error) => {
                self.fail_command(line, format!("Matcher command failed: {error}"))
                    .await
            }
        }
    }

    async fn process_regular(&self, line: &str) {
        let line = line
            .replace("##[start-action", "##[\\start-action")
            .replace("##[end-action", "##[\\end-action");
        if self
            .matcher_set
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_empty()
        {
            self.sender.send(line).await;
            return;
        }
        let stripped = strip_ansi(&line);
        let set = self.matcher_set.clone();
        let context = self.issue_context.clone();
        let server = self.server_url.clone();
        let matched_line = stripped.clone();
        let result = tokio::task::spawn_blocking(move || {
            set.lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .process(&matched_line, &context, &server)
        })
        .await;
        match result {
            Ok((issue, warnings)) => {
                for warning in warnings {
                    self.sender.warning(warning).await;
                }
                if let Some(issue) = issue {
                    self.sender.issue(issue, Some(&stripped)).await;
                    return;
                }
            }
            Err(error) => {
                self.sender
                    .warning(format!("Problem matcher worker failed: {error}"))
                    .await
            }
        }
        self.sender.send(line).await;
    }

    async fn stop_commands(&self, line: &str, token: String) {
        if is_weak_stop_token(&token) && !self.policy.allow_unsecure_stop_tokens {
            self.fail_command(line,format!(
                "You cannot use a endToken that is an empty string, the string 'pause-logging', or another workflow command. For more information see: https://docs.github.com/actions/learn-github-actions/workflow-commands-for-github-actions#example-stopping-and-starting-workflow-commands or opt into insecure command execution by setting the `{ALLOW_UNSECURE_STOP_TOKENS_ENV}` environment variable to `true`."
            )).await;
            return;
        }
        if token.encode_utf16().count() > 6 {
            self.masks.add(&token);
        }
        *self
            .stop_token
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(token);
        self.sender.send(line.to_string()).await;
    }

    async fn reject_unsecure(&self, line: &str, command: &str) -> bool {
        if self.policy.allow_unsecure_commands {
            return false;
        }
        self.fail_command(line,format!(
            "The `{command}` command is disabled. Please upgrade to using Environment Files or opt into unsecure command execution by setting the `{ALLOW_UNSECURE_COMMANDS_ENV}` environment variable to `true`. For more information see: https://github.blog/changelog/2020-10-01-github-actions-deprecating-set-env-and-add-path-commands/"
        )).await;
        true
    }

    async fn fail_command(&self, line: &str, message: String) {
        self.command_failed.store(true, Ordering::Relaxed);
        self.sender
            .error(format!(
                "Unable to process command '{}' successfully.",
                line.trim_end_matches(['\r', '\n'])
            ))
            .await;
        self.sender.error(message).await;
    }

    pub async fn apply_to_job_state(&self, job_state: &mut JobState) {
        for (key, value) in self.env_buf.lock().await.drain(..) {
            job_state.env.insert(key, value);
        }
        for path in self.path_buf.lock().await.drain(..) {
            job_state.path_prepends.retain(|previous| previous != &path);
            job_state.path_prepends.push(path);
        }
        for (key, value) in self.output_buf.lock().await.drain(..) {
            job_state.outputs.insert(key, value);
        }
        for (key, value) in self.state_buf.lock().await.drain(..) {
            job_state
                .action_states
                .entry(String::new())
                .or_default()
                .insert(key, value);
        }
    }
}

fn strip_ansi(line: &str) -> String {
    // v2.338.2 checks for ESC[ but its regex \x0033\[ matches NUL + "33[".
    // Preserve that observable behavior until the pinned reference changes.
    if !line.contains("\u{1b}[") {
        return line.to_owned();
    }
    let mut result = String::new();
    let mut remaining = line;
    while let Some(index) = remaining.find("\0\x33\x33[") {
        result.push_str(&remaining[..index]);
        remaining = &remaining[index + 4..];
        remaining = remaining.trim_start_matches(|ch: char| ch.is_ascii_digit() || ch == ';');
        remaining = remaining.strip_prefix('m').unwrap_or(remaining);
    }
    result.push_str(remaining);
    result
}

#[cfg(test)]
#[path = "output_test.rs"]
mod output_test;
