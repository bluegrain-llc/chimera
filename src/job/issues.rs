use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_repr::Serialize_repr;

use super::masker::SecretMasker;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize_repr)]
#[repr(u8)]
pub enum IssueLevel {
    Error = 1,
    Warning = 2,
    Notice = 3,
}

impl IssueLevel {
    pub fn tag(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warning => "warning",
            Self::Notice => "notice",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Issue {
    #[serde(rename = "type")]
    pub level: IssueLevel,
    pub category: String,
    pub message: String,
    pub data: HashMap<String, String>,
}

#[derive(Clone, Default)]
pub struct IssueContext {
    pub workspace: PathBuf,
    pub repository: String,
    pub container_paths: Vec<(String, PathBuf)>,
}

impl IssueContext {
    pub fn host_path(&self, path: &Path) -> PathBuf {
        for (container, host) in &self.container_paths {
            if let Ok(suffix) = path.strip_prefix(container) {
                return host.join(suffix);
            }
        }
        path.to_path_buf()
    }
}

impl Issue {
    pub fn new(level: IssueLevel, message: String, data: HashMap<String, String>) -> Self {
        Self {
            level,
            category: "General".into(),
            message,
            data,
        }
    }

    pub fn message(level: IssueLevel, message: String) -> Self {
        Self::new(level, message, HashMap::new())
    }

    /// Command annotations accept file names even when the file does not exist.
    /// Path validation for problem matchers is deliberately a separate contract.
    pub fn prepare_command(&mut self, context: &IssueContext) {
        self.data.remove("_internal_telemetry");
        self.validate_locations();
        let Some(file) = self.data.get("file").filter(|file| !file.is_empty()) else {
            return;
        };
        self.category = "Code".into();
        let file = context.host_path(Path::new(file));
        if let Ok(relative) = file.strip_prefix(&context.workspace) {
            if !context.repository.is_empty() {
                self.data.insert("repo".into(), context.repository.clone());
            }
            if !relative.as_os_str().is_empty() {
                self.data.insert(
                    "file".into(),
                    relative
                        .to_string_lossy()
                        .replace(std::path::MAIN_SEPARATOR, "/"),
                );
            } else {
                self.data
                    .insert("file".into(), file.to_string_lossy().into_owned());
            }
        } else {
            self.data
                .insert("file".into(), file.to_string_lossy().into_owned());
        }
    }

    pub fn mask_message(&mut self, masks: &SecretMasker) {
        let masked = masks.mask(&self.message);
        // The reference limit counts UTF-16 code units.
        self.message =
            String::from_utf16_lossy(&masked.encode_utf16().take(4096).collect::<Vec<_>>());
    }

    fn validate_locations(&mut self) {
        let line = self.data.get("line").cloned();
        let end_line = self.data.get("endline").cloned();
        let column = self.data.get("col").cloned();
        let end_column = self.data.get("endcolumn").cloned();
        let line_number = number(line.as_deref());
        let end_line_number = number(end_line.as_deref());
        let column_number = number(column.as_deref());
        let end_column_number = number(end_column.as_deref());
        let has_column = column_number.is_some() || end_column_number.is_some();
        let mut has_line = line_number.is_some();
        let mut line = line;
        if end_line_number.is_some() && !has_line {
            if let Some(value) = &end_line {
                self.data.insert("line".into(), value.clone());
            }
            line = end_line.clone();
            has_line = true;
        }
        if end_column_number.is_some()
            && column_number.is_none()
            && let Some(value) = &end_column
        {
            self.data.insert("col".into(), value.clone());
        }
        if (!has_line && has_column)
            || (end_line_number.is_some() && line != end_line && has_column)
        {
            self.data.remove("col");
            self.data.remove("endcolumn");
        }
        if let Some(end) = end_line_number
            && has_line
            && end < line_number.unwrap_or(0)
        {
            self.data.remove("line");
            self.data.remove("endline");
        }
        if let Some(end) = end_column_number
            && end < column_number.unwrap_or(0)
        {
            self.data.remove("col");
            self.data.remove("endcolumn");
        }
    }

    pub fn annotation(&self, step_number: u32) -> Option<Annotation> {
        let message = if self.message.trim().is_empty() {
            self.data
                .get("message")
                .filter(|message| !message.trim().is_empty())?
                .clone()
        } else {
            self.message.clone()
        };
        let path = self
            .data
            .get("file")
            .filter(|value| !value.trim().is_empty())
            .cloned();
        let mut start_line = number(self.data.get("line").map(String::as_str)).unwrap_or(0);
        let mut end_line =
            number(self.data.get("endline").map(String::as_str)).unwrap_or(start_line);
        let start_column = number(self.data.get("col").map(String::as_str)).unwrap_or(0);
        let end_column =
            number(self.data.get("endcolumn").map(String::as_str)).unwrap_or(start_column);
        if path.is_none()
            && start_line == 0
            && let Some(log_line) = number(self.data.get("logFileLineNumber").map(String::as_str))
        {
            start_line = log_line;
            end_line = log_line;
        }
        Some(Annotation {
            level: match self.level {
                IssueLevel::Error => 3,
                IssueLevel::Warning => 2,
                IssueLevel::Notice => 1,
            },
            message,
            title: self.data.get("title").cloned(),
            path,
            start_line,
            end_line,
            start_column,
            end_column,
            step_number,
        })
    }
}

fn number(value: Option<&str>) -> Option<i32> {
    value?.trim().parse().ok()
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Annotation {
    pub level: u8,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "is_zero")]
    pub start_line: i32,
    #[serde(skip_serializing_if = "is_zero")]
    pub end_line: i32,
    #[serde(skip_serializing_if = "is_zero")]
    pub start_column: i32,
    #[serde(skip_serializing_if = "is_zero")]
    pub end_column: i32,
    #[serde(skip_serializing_if = "is_zero_u32")]
    pub step_number: u32,
}

fn is_zero(value: &i32) -> bool {
    *value == 0
}
fn is_zero_u32(value: &u32) -> bool {
    *value == 0
}

#[cfg(test)]
#[path = "issues_test.rs"]
mod issues_test;
