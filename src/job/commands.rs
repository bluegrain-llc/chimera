use std::collections::HashMap;

use super::issues::{Issue, IssueLevel};

/// Opt-in env var that re-enables `set-env` / `add-path` (CVE-2020-15228), matching the official runner.
pub const ALLOW_UNSECURE_COMMANDS_ENV: &str = "ACTIONS_ALLOW_UNSECURE_COMMANDS";

/// Opt-in env var that allows guessable `stop-commands` tokens, matching the official runner.
pub const ALLOW_UNSECURE_STOP_TOKENS_ENV: &str = "ACTIONS_ALLOW_UNSECURE_STOPCOMMAND_TOKENS";

/// Every command the official runner registers. A stop token equal to one of them
/// would let ordinary command output resume processing, so it counts as weak.
const REGISTERED_COMMANDS: &[&str] = &[
    "add-mask",
    "add-matcher",
    "add-path",
    "debug",
    "echo",
    "endgroup",
    "error",
    "group",
    "notice",
    "remove-matcher",
    "save-state",
    "set-env",
    "set-output",
    "stop-commands",
    "warning",
];

#[derive(Debug, PartialEq)]
pub enum WorkflowCommand {
    SetOutput { name: String, value: String },
    SetEnv { name: String, value: String },
    AddPath(String),
    AddMask(String),
    Debug(String),
    Issue(Issue),
    Echo(String),
    AddMatcher(String),
    RemoveMatcher { owner: String, file: String },
    Group(String),
    EndGroup,
    SaveState { name: String, value: String },
    StopCommands(String),
}

/// Which insecure workflow command behaviours a step has opted into.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CommandPolicy {
    pub allow_unsecure_commands: bool,
    pub allow_unsecure_stop_tokens: bool,
}

impl CommandPolicy {
    /// An opt-in counts when set on the step or on chimera's own process, as with the
    /// official runner, where admins enable it for every job through the runner's environment.
    pub fn from_env(env: &HashMap<String, String>) -> Self {
        Self::from_step_and_runner_env(env, |name| std::env::var(name).ok())
    }

    fn from_step_and_runner_env(
        step_env: &HashMap<String, String>,
        runner_env: impl Fn(&str) -> Option<String>,
    ) -> Self {
        let enabled = |name: &str| {
            is_true(step_env.get(name).map(String::as_str)) || is_true(runner_env(name).as_deref())
        };
        Self {
            allow_unsecure_commands: enabled(ALLOW_UNSECURE_COMMANDS_ENV),
            allow_unsecure_stop_tokens: enabled(ALLOW_UNSECURE_STOP_TOKENS_ENV),
        }
    }
}

fn is_true(value: Option<&str>) -> bool {
    value.is_some_and(|v| v.trim().eq_ignore_ascii_case("true"))
}

/// A token that output could guess or emit by accident: empty, `pause-logging`,
/// or the name of a workflow command.
pub fn is_weak_stop_token(token: &str) -> bool {
    token.is_empty()
        || token.eq_ignore_ascii_case("pause-logging")
        || REGISTERED_COMMANDS
            .iter()
            .any(|command| command.eq_ignore_ascii_case(token))
}

/// Both command syntaxes register the stop token as a temporary command name.
pub fn resumes_commands(line: &str, token: &str) -> bool {
    split_command(line, |name| {
        name.eq_ignore_ascii_case(token) || is_registered(name)
    })
    .is_some_and(|command| command.name.eq_ignore_ascii_case(token))
}

/// Parse every registered public command, including malformed command arguments.
/// The handler reports invalid arguments as a command failure, rather than
/// accidentally treating a recognized but invalid command as ordinary output.
pub fn parse_command(line: &str) -> Option<WorkflowCommand> {
    let command = split_command(line, is_registered)?;
    let mut properties = command.properties;
    let name = properties.remove("name").unwrap_or_default();
    let message = command.data;
    Some(match command.name.to_ascii_lowercase().as_str() {
        "set-output" => WorkflowCommand::SetOutput {
            name,
            value: message,
        },
        "set-env" => WorkflowCommand::SetEnv {
            name,
            value: message,
        },
        "save-state" => WorkflowCommand::SaveState {
            name,
            value: message,
        },
        "add-path" => WorkflowCommand::AddPath(message),
        "add-mask" => WorkflowCommand::AddMask(message),
        "debug" => WorkflowCommand::Debug(message),
        "warning" | "error" | "notice" => {
            let level = match command.name.to_ascii_lowercase().as_str() {
                "warning" => IssueLevel::Warning,
                "notice" => IssueLevel::Notice,
                _ => IssueLevel::Error,
            };
            // `name` is an ordinary annotation property, not a handler argument.
            if !name.is_empty() {
                properties.insert("name".into(), name);
            }
            WorkflowCommand::Issue(Issue::new(level, message, properties))
        }
        "echo" => WorkflowCommand::Echo(message),
        "add-matcher" => WorkflowCommand::AddMatcher(message),
        "remove-matcher" => WorkflowCommand::RemoveMatcher {
            owner: properties.remove("owner").unwrap_or_default(),
            file: message,
        },
        "group" => WorkflowCommand::Group(message),
        "endgroup" => WorkflowCommand::EndGroup,
        "stop-commands" => WorkflowCommand::StopCommands(message),
        _ => return None,
    })
}

struct ParsedCommand<'a> {
    name: &'a str,
    properties: HashMap<String, String>,
    data: String,
}

fn is_registered(name: &str) -> bool {
    REGISTERED_COMMANDS
        .iter()
        .any(|registered| name.eq_ignore_ascii_case(registered))
}

fn split_command(line: &str, registered: impl Fn(&str) -> bool) -> Option<ParsedCommand<'_>> {
    let line = line.trim_end_matches(['\r', '\n']);
    if let Some(rest) = line.trim_start().strip_prefix("::")
        && let Some((info, data)) = rest.split_once("::")
    {
        let (name, params) = info.split_once(' ').unwrap_or((info, ""));
        if registered(name) {
            return Some(ParsedCommand {
                name,
                properties: parse_properties(params.trim(), ',', unescape_property),
                data: unescape_data(data),
            });
        }
    }
    let (_, rest) = line.split_once("##[")?;
    let (info, data) = rest.split_once(']')?;
    let (name, params) = info.split_once(' ').unwrap_or((info, ""));
    if !registered(name) {
        return None;
    }
    Some(ParsedCommand {
        name,
        properties: parse_properties(params, ';', unescape_legacy),
        data: unescape_legacy(data),
    })
}

fn parse_properties(
    params: &str,
    separator: char,
    unescape: fn(&str) -> String,
) -> HashMap<String, String> {
    let mut properties = HashMap::new();
    for property in params.split(separator).filter(|part| !part.is_empty()) {
        if let Some((key, value)) = property.split_once('=')
            && !key.is_empty()
            && !value.is_empty()
        {
            properties.insert(key.to_ascii_lowercase(), unescape(value));
        }
    }
    properties
}

fn unescape_legacy(value: &str) -> String {
    value
        .replace("%3B", ";")
        .replace("%0D", "\r")
        .replace("%0A", "\n")
        .replace("%5D", "]")
        .replace("%25", "%")
}

/// Reverses the escaping `@actions/core` applies to a command's message, without
/// which a value set by `core.setSecret` containing `%` or a newline would never match.
fn unescape_data(data: &str) -> String {
    data.replace("%0D", "\r")
        .replace("%0A", "\n")
        .replace("%25", "%")
}

/// Properties additionally escape the `:` and `,` that delimit them.
fn unescape_property(value: &str) -> String {
    unescape_data(&value.replace("%3A", ":").replace("%2C", ","))
}

#[cfg(test)]
#[path = "commands_test.rs"]
mod commands_test;
