use super::*;
use crate::job::masker::SecretMasker;
use serde_json::{Value, json};

#[tokio::test]
async fn native_processing_matches_assignments_diagnostics_and_conclusions() {
    let fixture: Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/file_commands_native.json"
    ))
    .unwrap();
    for case in fixture["cases"].as_array().unwrap() {
        let input = &case["input"];
        // Context-name guards belong to step finalization, outside the file manager.
        if input.get("contextName").is_some() {
            continue;
        }
        let tmp = tempfile::tempdir().unwrap();
        let workspace = Workspace::create(
            &tmp.path().join("work"),
            &tmp.path().join("tmp"),
            &tmp.path().join("tools"),
            "runner",
            "owner/repo",
        )
        .unwrap();
        let mut job = JobState::new(SecretMasker::default(), HashMap::new(), json!({}));
        job.env =
            serde_json::from_value(input.get("initialEnv").cloned().unwrap_or(json!({}))).unwrap();
        let environment_before = job.env.clone();
        let declared: HashMap<String, String> =
            serde_json::from_value(input.get("declaredEnv").cloned().unwrap_or(json!({}))).unwrap();
        job.set_path_culture(input.get("culture").and_then(Value::as_str))
            .unwrap();
        job.path_prepends =
            serde_json::from_value(input.get("initialPaths").cloned().unwrap_or(json!([])))
                .unwrap();
        let mut environment = HashMap::new();
        let scope = Scope::begin(&job, &workspace, &mut environment, "step-id", "step", false)
            .await
            .unwrap();
        let mut diagnostic_paths = Vec::new();
        for (kind, variable, prefix) in [
            ("env", "GITHUB_ENV", "set_env_"),
            ("path", "GITHUB_PATH", "add_path_"),
            ("state", "GITHUB_STATE", "save_state_"),
            ("output", "GITHUB_OUTPUT", "set_output_"),
        ] {
            let Some(value) = input.get(kind) else {
                continue;
            };
            let path = &environment[variable];
            diagnostic_paths.push((path.clone(), format!("<ROOT>/{prefix}test")));
            if value.get("mode").and_then(Value::as_str) == Some("directory") {
                std::fs::remove_file(path).unwrap();
                std::fs::create_dir(path).unwrap();
            } else {
                std::fs::write(path, value.as_str().unwrap()).unwrap();
            }
        }
        let (tx, _rx) = tokio::sync::mpsc::channel(64);
        let sender = LogSender::new_for_test(tx, SecretMasker::default());

        let result = scope
            .complete(
                &mut job,
                &sender,
                Ok(StepResult {
                    conclusion: StepConclusion::Succeeded,
                }),
            )
            .await
            .unwrap();

        let expected = &case["expected"];
        let base_env = HashMap::new();
        let mut context = crate::job::expression::ExprContext::new(&base_env, &job, false, false);
        context.expression_env =
            Some(job.completed_environment(&environment_before, Some(&declared)));
        let expression_env =
            crate::job::expression::resolve_expression("${{ toJSON(env) }}", &context).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&expression_env).unwrap(),
            expected["expressionEnv"],
            "{} expression env",
            case["name"]
        );

        assert_eq!(
            json!(job.path_prepends),
            expected["paths"],
            "{} paths",
            case["name"]
        );
        assert_eq!(json!(job.env), expected["env"], "{} env", case["name"]);
        let expected_state = if input["embedded"] == true {
            &expected["embeddedState"]["22222222-2222-2222-2222-222222222222"]
        } else {
            &expected["state"]
        };
        assert_eq!(
            json!(job.action_states.get("step").cloned().unwrap_or_default()),
            *expected_state,
            "{} state",
            case["name"]
        );
        let outputs = expected["steps"]["step"]["outputs"]
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert_eq!(
            json!(job.outputs),
            json!(outputs),
            "{} outputs",
            case["name"]
        );
        let issues: Vec<_> = sender
            .issues()
            .into_iter()
            .map(|issue| {
                let mut message = issue.message;
                for (path, normalized) in &diagnostic_paths {
                    message = message.replace(path, normalized);
                }
                json!({"type":"Error","message":message})
            })
            .collect();
        assert_eq!(json!(issues), expected["issues"], "{} issues", case["name"]);
        assert_eq!(
            result.conclusion == StepConclusion::Failed,
            expected["commandResult"] == "Failed",
            "{} result",
            case["name"]
        );
    }
}

#[test]
fn command_files_below_a_nondirectory_parent_are_missing() {
    let temp = tempfile::tempdir().unwrap();
    let parent = temp.path().join("parent");
    std::fs::write(&parent, "not a directory").unwrap();
    for kind in [Kind::Path, Kind::Env, Kind::State, Kind::Output] {
        let parsed = read(kind, &parent.join("command"));
        assert!(parsed.values.is_empty());
        assert!(parsed.error.is_none());
    }
}
