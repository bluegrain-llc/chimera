use serde::Serialize;
use serde_repr::Serialize_repr;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TimelineRecord {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<TimelineState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<TimelineResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_time: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finish_time: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub order: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub log: Option<TimelineLogRef>,
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    pub issue_summary: Option<IssueSummary>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueSummary {
    pub issues: Vec<super::issues::Issue>,
    pub error_count: usize,
    pub warning_count: usize,
    pub notice_count: usize,
}

impl IssueSummary {
    pub fn new(issues: &[super::issues::Issue], step_number: u32) -> Self {
        use super::issues::IssueLevel;
        let mut values = issues.to_vec();
        for issue in &mut values {
            issue
                .data
                .insert("stepNumber".into(), step_number.to_string());
        }
        Self {
            error_count: values
                .iter()
                .filter(|issue| issue.level == IssueLevel::Error)
                .count(),
            warning_count: values
                .iter()
                .filter(|issue| issue.level == IssueLevel::Warning)
                .count(),
            notice_count: values
                .iter()
                .filter(|issue| issue.level == IssueLevel::Notice)
                .count(),
            issues: values,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize_repr)]
#[repr(u8)]
pub enum TimelineState {
    InProgress = 1,
    Completed = 2,
}

#[derive(Debug, Clone, Copy, Serialize_repr)]
#[repr(u8)]
pub enum TimelineResult {
    Succeeded = 0,
    Failed = 2,
    Cancelled = 3,
    Skipped = 4,
}

#[derive(Debug, Clone, Serialize)]
pub struct TimelineLogRef {
    pub id: u64,
}

#[cfg(test)]
#[path = "timeline_test.rs"]
mod timeline_test;
