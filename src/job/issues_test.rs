use super::*;

fn issue(properties: &[(&str, &str)]) -> Issue {
    Issue::new(
        IssueLevel::Error,
        "message".into(),
        properties
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect(),
    )
}

#[test]
fn repairs_missing_starts_and_drops_invalid_column_ranges() {
    for (properties, line, end_line, column, end_column) in [
        (vec![("endline", "4"), ("endcolumn", "3")], 4, 4, 3, 3),
        (
            vec![("line", "2"), ("endline", "4"), ("col", "3")],
            2,
            4,
            0,
            0,
        ),
        (vec![("line", "4"), ("endline", "2")], 0, 0, 0, 0),
        (
            vec![("line", "4"), ("col", "5"), ("endcolumn", "2")],
            4,
            4,
            0,
            0,
        ),
        (vec![("col", "5")], 0, 0, 0, 0),
    ] {
        let mut issue = issue(&properties);
        issue.prepare_command(&IssueContext::default());
        let annotation = issue.annotation(1).unwrap();
        assert_eq!(
            (
                annotation.start_line,
                annotation.end_line,
                annotation.start_column,
                annotation.end_column
            ),
            (line, end_line, column, end_column),
            "{properties:?}"
        );
    }
}

#[test]
fn translates_container_paths_and_uses_workspace_relative_annotation_path() {
    let context = IssueContext {
        workspace: "/host/workspace".into(),
        repository: "owner/repo".into(),
        container_paths: vec![("/github/workspace".into(), "/host/workspace".into())],
    };
    let mut issue = issue(&[
        ("file", "/github/workspace/src/main.rs"),
        ("line", "3"),
        ("title", "Build"),
    ]);
    issue.prepare_command(&context);
    assert_eq!(issue.data["repo"], "owner/repo");
    assert_eq!(issue.category, "Code");
    assert_eq!(
        issue.annotation(2).unwrap().path.as_deref(),
        Some("src/main.rs")
    );
    let mut issue = super::Issue::message(IssueLevel::Warning, "warning".into());
    issue
        .data
        .insert("file".into(), "/host/workspace-other/main.rs".into());
    issue.prepare_command(&context);
    assert_eq!(issue.data["file"], "/host/workspace-other/main.rs");
    assert!(!issue.data.contains_key("repo"));
}

#[test]
fn transport_uses_log_line_fallback_and_omits_zero_fields() {
    let issue = issue(&[("logFileLineNumber", "8")]);
    let annotation = issue.annotation(2).unwrap();
    assert_eq!(
        serde_json::to_value(annotation).unwrap(),
        serde_json::json!({
            "level": 3, "message": "message", "startLine": 8, "endLine": 8, "stepNumber": 2
        })
    );
}

#[test]
fn messages_are_masked_and_truncated_before_publication() {
    let masks = SecretMasker::new(["synthetic-private"]);
    let mut issue = Issue::message(
        IssueLevel::Notice,
        format!("synthetic-private{}", "x".repeat(4200)),
    );
    issue.mask_message(&masks);
    assert!(issue.message.starts_with("***"));
    assert!(!issue.message.contains("synthetic-private"));
    assert_eq!(issue.message.encode_utf16().count(), 4096);
}
