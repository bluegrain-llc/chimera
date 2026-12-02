mod config;
mod engine;
mod regex;
pub(crate) mod timeout;
mod unicode_blocks;

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use anyhow::{Result, bail};
use serde::Deserialize;

use super::issues::{Issue, IssueContext, IssueLevel};
use regex::PatternRegex;

type SharedSet = Arc<Mutex<MatcherSet>>;

#[derive(Default)]
pub struct MatcherRegistry {
    configs: Vec<Arc<MatcherConfig>>,
    subscribers: Vec<Weak<Mutex<MatcherSet>>>,
}

impl MatcherRegistry {
    pub fn subscribe(&mut self) -> SharedSet {
        let set = Arc::new(Mutex::new(MatcherSet {
            matchers: self
                .configs
                .iter()
                .map(|config| Matcher::new(config.clone()))
                .collect(),
            timeout: Duration::from_secs(1),
        }));
        self.subscribers
            .retain(|subscriber| subscriber.strong_count() > 0);
        self.subscribers.push(Arc::downgrade(&set));
        set
    }

    pub fn add_file(&mut self, file: &Path) -> Result<()> {
        let config: Option<ConfigFile> = config::load(file)?;
        let Some(config) = config else {
            return Ok(());
        };
        let mut configs = Vec::new();
        let mut owners: Vec<String> = Vec::new();
        for config in config.matchers {
            if owners.iter().any(|owner| same_owner(owner, &config.owner)) {
                bail!("Duplicate owner name '{}'", config.owner);
            }
            owners.push(config.owner.clone());
            configs.push(Arc::new(config.compile()?));
        }
        self.configs
            .retain(|old| !configs.iter().any(|new| same_owner(&new.owner, &old.owner)));
        self.configs.splice(0..0, configs.iter().cloned());
        for subscriber in self.subscribers.iter().filter_map(Weak::upgrade) {
            let mut set = subscriber
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            // Native change notifications prepend each config to existing output
            // managers. New managers instead start in registry declaration order.
            for config in &configs {
                set.replace(config.clone());
            }
        }
        Ok(())
    }

    pub fn remove_owner(&mut self, owner: &str) {
        self.configs
            .retain(|config| !same_owner(&config.owner, owner));
        for subscriber in self.subscribers.iter().filter_map(Weak::upgrade) {
            subscriber
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(owner);
        }
    }

    pub fn remove_file(&mut self, file: &Path) -> Result<()> {
        let config: Option<ConfigFile> = config::load(file)?;
        if let Some(config) = config {
            for matcher in config.matchers {
                self.remove_owner(&matcher.owner);
            }
        }
        Ok(())
    }
}

fn same_owner(left: &str, right: &str) -> bool {
    super::expression::eq_ignore_case(left, right)
}

#[derive(Deserialize)]
struct ConfigFile {
    #[serde(default, rename = "problemmatcher")]
    matchers: Vec<Config>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
struct Config {
    #[serde(default)]
    owner: String,
    #[serde(default)]
    severity: String,
    #[serde(default)]
    from_path: String,
    #[serde(default, rename = "pattern")]
    patterns: Vec<PatternConfig>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
struct PatternConfig {
    #[serde(default)]
    regexp: String,
    file: Option<usize>,
    line: Option<usize>,
    column: Option<usize>,
    severity: Option<usize>,
    code: Option<usize>,
    message: Option<usize>,
    from_path: Option<usize>,
    #[serde(default, rename = "loop")]
    repeat: bool,
}

impl PatternConfig {
    fn fields(&self) -> [(&'static str, Option<usize>); 7] {
        [
            ("file", self.file),
            ("line", self.line),
            ("col", self.column),
            ("severity", self.severity),
            ("code", self.code),
            ("message", self.message),
            ("fromPath", self.from_path),
        ]
    }
}

struct MatcherConfig {
    owner: String,
    severity: String,
    from_path: String,
    patterns: Vec<Pattern>,
}

struct Pattern {
    regex: PatternRegex,
    fields: Vec<(&'static str, usize)>,
    repeat: bool,
}

impl Config {
    fn compile(self) -> Result<MatcherConfig> {
        if self.owner.is_empty() {
            bail!("Owner must not be empty");
        }
        if !["", "error", "warning", "notice"]
            .iter()
            .any(|level| self.severity.eq_ignore_ascii_case(level))
        {
            bail!(
                "Matcher '{}' contains unexpected default severity '{}'",
                self.owner,
                self.severity
            );
        }
        if self.patterns.is_empty() {
            bail!("Matcher '{}' does not contain any patterns", self.owner);
        }
        let mut assigned = HashSet::new();
        let mut patterns = Vec::new();
        for (index, pattern) in self.patterns.iter().enumerate() {
            if pattern.repeat && (index == 0 || index != self.patterns.len() - 1) {
                bail!("Only the last pattern in a multiline matcher may set 'loop'");
            }
            if pattern.repeat && pattern.message.is_none() {
                bail!("The loop pattern must set 'message'");
            }
            let regex = PatternRegex::new(&pattern.regexp)?;
            let mut fields = Vec::new();
            for (name, group) in pattern.fields() {
                let Some(group) = group else {
                    continue;
                };
                if !assigned.insert(name) {
                    bail!("The property '{name}' is set twice");
                }
                if group >= regex.captures_len() {
                    bail!("The property '{name}' is set to {group} which is out of range");
                }
                fields.push((name, group));
            }
            patterns.push(Pattern {
                regex,
                fields,
                repeat: pattern.repeat,
            });
        }
        if !assigned.contains("message") {
            bail!("At least one pattern must set 'message'");
        }
        Ok(MatcherConfig {
            owner: self.owner,
            severity: self.severity,
            from_path: self.from_path,
            patterns,
        })
    }
}

pub struct MatcherSet {
    matchers: Vec<Matcher>,
    timeout: Duration,
}

impl Default for MatcherSet {
    fn default() -> Self {
        Self {
            matchers: Vec::new(),
            timeout: Duration::from_secs(1),
        }
    }
}

impl MatcherSet {
    pub fn set_timeout(&mut self, timeout: Duration) {
        self.timeout = timeout;
    }

    pub fn is_empty(&self) -> bool {
        self.matchers.is_empty()
    }

    fn replace(&mut self, config: Arc<MatcherConfig>) {
        self.remove(&config.owner);
        self.matchers.insert(0, Matcher::new(config));
    }
    fn remove(&mut self, owner: &str) {
        self.matchers
            .retain(|matcher| !same_owner(&matcher.config.owner, owner));
    }

    /// Matching runs on a blocking worker. Config registrations are shared, but
    /// multiline states and timeout eviction are local to this output manager.
    pub fn process(
        &mut self,
        line: &str,
        context: &IssueContext,
        server: &str,
    ) -> (Option<Issue>, Vec<String>) {
        let mut warnings = Vec::new();
        let mut index = 0;
        while index < self.matchers.len() {
            let mut result = None;
            let mut failure = None;
            for _ in 0..3 {
                match self.matchers[index].match_line(line, self.timeout) {
                    Ok(value) => {
                        result = value;
                        failure = None;
                        break;
                    }
                    Err(error) => failure = Some(error),
                }
            }
            if let Some(error) = failure {
                warnings.push(format!(
                    "Removing issue matcher '{}'. Matcher failed 3 times. Error: {error:#}",
                    self.matchers[index].config.owner
                ));
                self.matchers.remove(index);
                continue;
            }
            if let Some(value) = result {
                for (other, matcher) in self.matchers.iter_mut().enumerate() {
                    if other != index {
                        matcher.reset();
                    }
                }
                if let Some(issue) = to_issue(value, context, server) {
                    return (Some(issue), warnings);
                }
            }
            index += 1;
        }
        (None, warnings)
    }
}

type MatchFields = HashMap<&'static str, String>;
struct Matcher {
    config: Arc<MatcherConfig>,
    state: Vec<Option<MatchFields>>,
}
impl Matcher {
    fn new(config: Arc<MatcherConfig>) -> Self {
        let state = vec![None; config.patterns.len().saturating_sub(1)];
        Self { config, state }
    }
    fn reset(&mut self) {
        self.state.fill(None);
    }
    fn match_line(&mut self, line: &str, timeout: Duration) -> Result<Option<MatchFields>> {
        for index in (0..self.config.patterns.len()).rev() {
            let previous = if index > 0 {
                self.state[index - 1].clone()
            } else {
                Some(HashMap::new())
            };
            let Some(mut fields) = previous else {
                continue;
            };
            let pattern = &self.config.patterns[index];
            if let Some(captures) = pattern.regex.captures_with_timeout(line, timeout)? {
                for (name, group) in &pattern.fields {
                    fields
                        .entry(name)
                        .or_insert_with(|| captures[*group].clone());
                }
                if index + 1 == self.config.patterns.len() {
                    let repeat = pattern.repeat;
                    let previous = if repeat {
                        self.state.get(index - 1).cloned().flatten()
                    } else {
                        None
                    };
                    self.reset();
                    if repeat {
                        self.state[index - 1] = previous;
                    }
                    if fields.get("severity").is_none_or(String::is_empty) {
                        fields.insert("severity", self.config.severity.clone());
                    }
                    if fields.get("fromPath").is_none_or(String::is_empty) {
                        fields.insert("fromPath", self.config.from_path.clone());
                    }
                    return Ok(Some(fields));
                }
                self.state[index] = Some(fields);
            } else if index + 1 == self.config.patterns.len() {
                if index > 0 {
                    self.state[index - 1] = None;
                }
            } else {
                self.state[index] = None;
            }
        }
        Ok(None)
    }
}

fn to_issue(mut fields: MatchFields, context: &IssueContext, server: &str) -> Option<Issue> {
    let message = fields.remove("message")?;
    if message.trim().is_empty() {
        return None;
    }
    let level = match fields
        .get("severity")
        .map(String::as_str)
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "" | "error" => IssueLevel::Error,
        "warning" => IssueLevel::Warning,
        "notice" => IssueLevel::Notice,
        _ => return None,
    };
    let mut issue = Issue::message(level, message);
    for name in ["line", "col"] {
        if let Some(value) = fields.get(name)
            && !value.is_empty()
            && value.bytes().all(|b| b.is_ascii_digit())
            && let Ok(number) = value.parse::<i32>()
        {
            issue.data.insert(name.into(), number.to_string());
        }
    }
    if let Some(code) = fields.get("code").filter(|code| !code.trim().is_empty()) {
        issue.data.insert("code".into(), code.trim().into());
    }
    if let Some(file) = fields.get("file").filter(|file| !file.trim().is_empty()) {
        let mut file = PathBuf::from(file);
        if !file.is_absolute()
            && let Some(from) = fields
                .get("fromPath")
                .filter(|value| !value.trim().is_empty())
            && let Some(directory) = Path::new(from).parent()
        {
            file = directory.join(file);
        }
        let translate = file.is_absolute();
        if !translate {
            file = context.workspace.join(file);
        }
        let file = normalize_path(if translate {
            context.host_path(&file)
        } else {
            file
        });
        if file.is_file()
            && let Some(repository) = repository_path(&file, context, server)
            && let Ok(relative) = file.strip_prefix(repository)
        {
            issue.data.insert(
                "file".into(),
                relative
                    .to_string_lossy()
                    .replace(std::path::MAIN_SEPARATOR, "/"),
            );
        }
    }
    Some(issue)
}

fn normalize_path(path: PathBuf) -> PathBuf {
    let mut result = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                result.pop();
            }
            _ => result.push(part.as_os_str()),
        }
    }
    result
}

fn repository_path(file: &Path, context: &IssueContext, server: &str) -> Option<PathBuf> {
    let mut directory = file.parent()?;
    for _ in 0..=50 {
        let config = directory.join(".git/config");
        if config.is_file() {
            let content = std::fs::read_to_string(config).ok()?;
            let host = reqwest::Url::parse(server).ok()?.host_str()?.to_string();
            let patterns = [
                format!("url = {server}/{}", context.repository),
                format!("url = git@{host}:{}.git", context.repository),
            ];
            return content
                .lines()
                .any(|line| {
                    patterns
                        .iter()
                        .any(|pattern| same_owner(line.trim(), pattern))
                })
                .then(|| directory.to_path_buf());
        }
        directory = directory.parent()?;
    }
    None
}

#[cfg(test)]
#[path = "matchers_test.rs"]
mod matchers_test;
