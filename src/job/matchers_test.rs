use super::*;
use serde_json::json;

fn config_file(root: &Path, name: &str, config: serde_json::Value) -> PathBuf {
    let path = root.join(name);
    std::fs::write(&path, serde_json::to_vec(&config).unwrap()).unwrap();
    path
}
fn context(root: &Path) -> IssueContext {
    IssueContext {
        workspace: root.to_path_buf(),
        repository: "owner/repo".into(),
        container_paths: vec![],
    }
}
fn process(set: &SharedSet, line: &str, context: &IssueContext) -> Option<Issue> {
    let (issue, warnings) = set
        .lock()
        .unwrap()
        .process(line, context, "https://github.com");
    assert!(warnings.is_empty(), "{warnings:?}");
    issue
}

#[test]
fn registration_survives_processes_but_multiline_capture_state_does_not() {
    let tmp = tempfile::tempdir().unwrap();
    let file = config_file(
        tmp.path(),
        "matcher.json",
        json!({"problemMatcher":[{"owner":"multiline","pattern":[
            {"regexp":"^file: (.*)$","file":1},
            {"regexp":"^error: (.*)$","message":1,"loop":true}
        ]}]}),
    );
    let mut registry = MatcherRegistry::default();
    let first = registry.subscribe();
    registry.add_file(&file).unwrap();
    let context = context(tmp.path());
    assert!(process(&first, "file: absent.rs", &context).is_none());
    let second = registry.subscribe();
    assert!(process(&second, "error: isolated", &context).is_none());
    assert_eq!(
        process(&first, "error: one", &context).unwrap().message,
        "one"
    );
    assert_eq!(
        process(&first, "error: two", &context).unwrap().message,
        "two"
    );
    assert!(process(&first, "interruption", &context).is_none());
    assert!(process(&first, "error: after interruption", &context).is_none());
    registry.remove_owner("MULTILINE");
    assert!(process(&first, "file: absent.rs", &context).is_none());
    assert!(process(&first, "error: removed", &context).is_none());
}

#[test]
fn config_validation_is_atomic_and_owner_replacement_is_case_insensitive() {
    let tmp = tempfile::tempdir().unwrap();
    let mut registry = MatcherRegistry::default();
    let set = registry.subscribe();
    let simple = |owner: &str, severity: &str| json!({"owner":owner,"severity":severity,"pattern":[{"regexp":"^(.*)$","message":1}]});
    let file = config_file(
        tmp.path(),
        "initial.json",
        json!({"problemMatcher":[simple("Owner","warning")]}),
    );
    registry.add_file(&file).unwrap();
    let invalid = config_file(
        tmp.path(),
        "invalid.json",
        json!({"problemMatcher":[simple("Owner","notice"),{"owner":"bad","pattern":[]}]}),
    );
    assert!(registry.add_file(&invalid).is_err());
    assert_eq!(
        process(&set, "message", &context(tmp.path()))
            .unwrap()
            .level,
        IssueLevel::Warning
    );
    let replacement = config_file(
        tmp.path(),
        "replacement.json",
        json!({"problemMatcher":[simple("OWNER","notice")]}),
    );
    registry.add_file(&replacement).unwrap();
    assert_eq!(
        process(&set, "message", &context(tmp.path()))
            .unwrap()
            .level,
        IssueLevel::Notice
    );
    registry.remove_file(&replacement).unwrap();
    assert!(process(&set, "message", &context(tmp.path())).is_none());
}

#[test]
fn rejects_invalid_patterns_capture_fields_owners_and_loop_configs() {
    let tmp = tempfile::tempdir().unwrap();
    for config in [
        json!({"owner":"x","pattern":[{"regexp":"(","message":0}]}),
        json!({"owner":"x","pattern":[{"regexp":"(.)","message":2}]}),
        json!({"owner":"x","pattern":[{"regexp":"(.)","message":1,"loop":true}]}),
        json!({"owner":"x","pattern":[{"regexp":"(.)","file":1}]}),
        json!({"owner":"x","pattern":[{"regexp":"(.)","message":1},{"regexp":"(.)","message":1}]}),
        json!({"owner":"","pattern":[{"regexp":"(.)","message":1}]}),
        json!({"owner":"x","severity":"invalid","pattern":[{"regexp":"(.)","message":1}]}),
    ] {
        let file = config_file(
            tmp.path(),
            "invalid.json",
            json!({"problemMatcher":[config]}),
        );
        assert!(MatcherRegistry::default().add_file(&file).is_err());
    }
}

#[test]
fn matcher_files_require_existing_files_under_the_workflow_repository() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::write(
        repo.join(".git/config"),
        "[remote \"origin\"]\nurl = https://github.com/owner/repo\n",
    )
    .unwrap();
    std::fs::write(repo.join("src/main.rs"), "").unwrap();
    let mut fields = MatchFields::from([
        ("message", "message".into()),
        ("file", "main.rs".into()),
        ("fromPath", "src/build.config".into()),
        ("line", "03".into()),
        ("col", "4".into()),
    ]);
    let issue = to_issue(fields.clone(), &context(&repo), "https://github.com").unwrap();
    assert_eq!(issue.data["file"], "src/main.rs");
    assert_eq!(issue.data["line"], "3");
    fields.insert("file", "missing.rs".into());
    assert!(
        !to_issue(fields.clone(), &context(&repo), "https://github.com")
            .unwrap()
            .data
            .contains_key("file")
    );
    fields.insert("file", "main.rs".into());
    std::fs::write(
        repo.join(".git/config"),
        "url = https://github.com/another/repo\n",
    )
    .unwrap();
    assert!(
        !to_issue(fields, &context(&repo), "https://github.com")
            .unwrap()
            .data
            .contains_key("file")
    );
}

#[test]
fn lookarounds_backreferences_and_native_utf16_classes_match() {
    for (pattern, line, matched) in [
        (r"^(\w+) \1(?=!)", "same same!", true),
        (r"^(\w+) \1(?=!)", "same other!", false),
        (r"^\w+$", "é", false),
        (r"^\d+$", "٣", false),
        (r"^\W+$", "é", true),
        (r"^.$", "😀", false),
        (r"^..$", "😀", true),
        (r"^😀$", "😀", true),
        (r"^\uD83D\uDE00$", "😀", true),
        (r"^ok$", "ok\n", true),
    ] {
        let regex = PatternRegex::new(pattern).unwrap();
        assert_eq!(
            regex.captures(line).unwrap().is_some(),
            matched,
            "{pattern:?} {line:?}"
        );
    }
}

#[test]
fn named_capture_numbers_follow_native_unnamed_first_order() {
    let regex = PatternRegex::new(r"^(?<named>one)(two)$").unwrap();
    assert_eq!(
        regex.captures("onetwo").unwrap().unwrap(),
        ["onetwo", "two", "one"]
    );
}

#[test]
fn native_configuration_case_nulls_and_primitive_conversions_match() {
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/matcher_config_native.json"
    ))
    .unwrap();
    let tmp = tempfile::tempdir().unwrap();
    for case in fixture["cases"].as_array().unwrap() {
        let file = config_file(tmp.path(), "native.json", case["config"].clone());
        let mut registry = MatcherRegistry::default();
        let result = registry.add_file(&file);
        assert_eq!(
            result.is_ok(),
            case["expected"]["ok"] == true,
            "{case}: {result:?}"
        );
        if result.is_ok() {
            let issue = process(&registry.subscribe(), "abc", &context(tmp.path())).unwrap();
            assert_eq!(
                issue.message, case["expected"]["result"][0]["message"],
                "{case}"
            );
        }
    }
}

#[test]
fn empty_and_null_configuration_files_are_noops_and_duplicate_keys_use_source_order() {
    let tmp = tempfile::tempdir().unwrap();
    let mut registry = MatcherRegistry::default();
    for config in [json!(null), json!({}), json!({"problemMatcher":null})] {
        registry
            .add_file(&config_file(tmp.path(), "empty.json", config))
            .unwrap();
    }
    let path = tmp.path().join("duplicate.json");
    std::fs::write(&path, r#"{"problemMatcher":[{"owner":"x","severity":"error","Severity":"warning","pattern":[{"regexp":"^(.*)$","message":1}]}]}"#).unwrap();
    registry.add_file(&path).unwrap();
    let set = registry.subscribe();
    assert_eq!(
        process(&set, "diagnostic", &context(tmp.path()))
            .unwrap()
            .level,
        IssueLevel::Warning
    );
}

#[test]
fn timed_out_matchers_are_retried_and_removed_only_from_the_current_process() {
    let tmp = tempfile::tempdir().unwrap();
    let file = config_file(
        tmp.path(),
        "slow.json",
        json!({"problemMatcher":[{
            "owner":"slow","pattern":[{"regexp":"^(a+)+(?=b)$","message":0}]
        }]}),
    );
    let mut registry = MatcherRegistry::default();
    registry.add_file(&file).unwrap();
    let set = registry.subscribe();
    let mut set = set.lock().unwrap();
    set.set_timeout(Duration::from_millis(1));
    let (issue, warnings) =
        set.process(&"a".repeat(40), &context(tmp.path()), "https://github.com");
    assert!(issue.is_none());
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("Removing issue matcher 'slow'. Matcher failed 3 times."));
    assert!(set.is_empty());
    assert!(!registry.subscribe().lock().unwrap().is_empty());
}

#[test]
fn large_linear_matches_use_the_fast_path_without_spending_backtracking_budget() {
    let regex = PatternRegex::new(r"^(a+)$").unwrap();
    let line = "a".repeat(1_100_000);
    let captures = regex
        .captures_with_timeout(&line, Duration::from_secs(10))
        .unwrap()
        .unwrap();
    assert_eq!(captures[0], line);
    assert_eq!(captures[1], captures[0]);
}

#[test]
fn native_matcher_file_syntax_and_encodings_match() {
    use base64::Engine;
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/matcher_file_native.json"
    ))
    .unwrap();
    let tmp = tempfile::tempdir().unwrap();
    for case in fixture["cases"].as_array().unwrap() {
        let file = tmp.path().join("native-file.json");
        std::fs::write(
            &file,
            base64::engine::general_purpose::STANDARD
                .decode(case["bytes"].as_str().unwrap())
                .unwrap(),
        )
        .unwrap();
        let mut registry = MatcherRegistry::default();
        let actual = registry.add_file(&file);
        assert_eq!(
            actual.is_ok(),
            case["expected"]["ok"] == true,
            "{case}: {actual:?}"
        );
        if actual.is_ok() {
            let owners: Vec<_> = registry
                .configs
                .iter()
                .map(|config| config.owner.as_str())
                .collect();
            let expected = case["expected"]["result"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            assert_eq!(json!(owners), json!(expected), "{case}");
        }
    }
}
