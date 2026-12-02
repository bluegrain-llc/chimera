mod common;

use chimera::job::{
    cancel::JobCancel,
    client::{CompletionMetadata, JobConclusion},
    schema::{JobManifest, JobVariable},
};
use common::*;
use serde_json::{Value, json};
use wiremock::matchers::{method, path};
use wiremock::{Mock, ResponseTemplate};

fn enable_annotations(manifest: &mut JobManifest) {
    manifest.variables.insert(
        "DistributedTask.EnhancedAnnotations".into(),
        JobVariable {
            value: "true".into(),
            is_secret: false,
        },
    );
}

#[tokio::test]
async fn preserves_locations_titles_levels_and_publishes_completion_annotations() {
    let mut env = TestEnv::setup().await;
    let mut manifest = manifest_with_steps(
        vec![script_step(
            "annotations",
            r#"
        echo '::NoTiCe file=src/main.rs,LiNe=2,endLine=2,col=3,endColumn=4,title=Build::notice'
        echo 'prefix ##[warning file=src/main.rs;line=5]warning'
        echo '::error file=src/main.rs,line=7,endLine=9,col=3::error' >&2
    "#,
        )],
        &env.mock_server.uri(),
    );
    enable_annotations(&mut manifest);
    env.configure_from_manifest(&manifest);
    let result = env
        .run_result_with_cancel(&manifest, JobCancel::new())
        .await
        .unwrap();
    assert_eq!(result.conclusion, JobConclusion::Succeeded);
    assert_eq!(result.step_results.len(), 2);
    assert_eq!(result.step_results[1].name, "Complete job");
    let annotations = &result.step_results[0].annotations;
    assert_eq!(annotations.len(), 3);
    let notice = annotations
        .iter()
        .find(|annotation| annotation.level == 1)
        .unwrap();
    assert_eq!(
        serde_json::to_value(notice).unwrap(),
        json!({"level":1,"message":"notice","title":"Build","path":"src/main.rs",
        "startLine":2,"endLine":2,"startColumn":3,"endColumn":4,"stepNumber":1})
    );
    let error = annotations
        .iter()
        .find(|annotation| annotation.level == 3)
        .unwrap();
    assert_eq!(
        (error.start_line, error.end_line, error.start_column),
        (7, 9, 0)
    );
    let requests = env.mock_server.received_requests().await.unwrap();
    let timeline: Vec<Value> = requests
        .iter()
        .filter_map(|r| serde_json::from_slice::<Value>(&r.body).ok())
        .flat_map(|body| body["value"].as_array().cloned().unwrap_or_default())
        .filter(|record| record["state"] == 2)
        .collect();
    assert_eq!(timeline.len(), 2);
    assert_eq!(timeline[0]["noticeCount"], 1);
    assert_eq!(timeline[0]["warningCount"], 1);
    assert_eq!(timeline[0]["errorCount"], 1);
    assert_eq!(timeline[0]["issues"].as_array().unwrap().len(), 3);
    assert_eq!(timeline[1]["name"], "Complete job");
    assert_eq!(timeline[1]["errorCount"], 0);
    Mock::given(method("POST"))
        .and(path("/completejob"))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&env.mock_server)
        .await;
    env.job_client
        .complete_job(
            &manifest.plan.plan_id,
            &manifest.plan.job_id,
            result.conclusion,
            &json!({}),
            CompletionMetadata {
                step_results: &result.step_results,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let requests = env.mock_server.received_requests().await.unwrap();
    let completed = requests
        .iter()
        .find(|request| request.url.path() == "/completejob")
        .unwrap();
    let completed: Value = serde_json::from_slice(&completed.body).unwrap();
    assert_eq!(
        completed["stepResults"][0]["annotations"],
        serde_json::to_value(annotations).unwrap()
    );
    assert_eq!(completed["stepResults"][0]["conclusion"], "succeeded");
}

#[tokio::test]
async fn annotations_are_masked_and_capped_per_level_without_failing_successful_steps() {
    let env = TestEnv::setup().await;
    let mut manifest = manifest_with_steps(
        vec![script_step(
            "messages",
            r#"
        echo '::add-mask::synthetic-sensitive-annotation'
        for n in $(seq 1 12); do
          echo "::warning file=source.rs,line=$n::synthetic-sensitive-annotation $n"
        done
    "#,
        )],
        &env.mock_server.uri(),
    );
    enable_annotations(&mut manifest);
    let result = env
        .run_result_with_cancel(&manifest, JobCancel::new())
        .await
        .unwrap();
    assert_eq!(result.conclusion, JobConclusion::Succeeded);
    assert_eq!(result.step_results[0].annotations.len(), 10);
    for annotation in &result.step_results[0].annotations {
        assert!(annotation.message.starts_with("*** "));
        assert!(
            !annotation
                .message
                .contains("synthetic-sensitive-annotation")
        );
    }
}

#[tokio::test]
async fn malformed_recognized_commands_fail_the_step_and_publish_errors() {
    let env = TestEnv::setup().await;
    for command in [
        "::set-output::value",
        "::echo::invalid",
        "::add-matcher::absent-matcher.json",
    ] {
        let manifest = manifest_with_steps(
            vec![script_step("bad", &format!("echo '{command}'"))],
            &env.mock_server.uri(),
        );
        let result = env
            .run_result_with_cancel(&manifest, JobCancel::new())
            .await
            .unwrap();
        assert_eq!(result.conclusion, JobConclusion::Failed, "{command}");
        let annotations = &result.step_results[0].annotations;
        assert_eq!(annotations.len(), 2, "{command}");
        assert!(annotations[0].message.contains("Unable to process command"));
        assert!(annotations.iter().all(|annotation| annotation.level == 3));
    }
}

#[tokio::test]
async fn stop_state_is_handler_scoped_while_job_state_remains_isolated() {
    let env = TestEnv::setup().await;
    let mut manifest = manifest_with_steps(
        vec![
            script_step("pause", "echo '::stop-commands::token-unique-for-test'"),
            script_step(
                "resume",
                r#"
          echo '::error::fresh step error command'
          echo '::set-output name=ignored::hidden'
          echo 'prefix ##[TOKEN-UNIQUE-FOR-TEST]resumed'
          echo '::set-output NAME=visible::value'
        "#,
            ),
        ],
        &env.mock_server.uri(),
    );
    manifest.job_outputs = Some(
        json!({"visible":"${{ steps.resume.outputs.visible }}","ignored":"${{ steps.resume.outputs.ignored }}"}),
    );
    let result = env
        .run_result_with_cancel(&manifest, JobCancel::new())
        .await
        .unwrap();
    assert_eq!(result.conclusion, JobConclusion::Succeeded);
    assert_eq!(result.outputs["visible"], "value");
    assert_eq!(result.outputs["ignored"], "hidden");
    assert!(result.step_results[0].annotations.is_empty());
    assert_eq!(
        result.step_results[1].annotations[0].message,
        "fresh step error command"
    );
    let independent = manifest_with_steps(
        vec![script_step("next", "echo '::error::new job'")],
        &env.mock_server.uri(),
    );
    assert_eq!(
        env.run_result_with_cancel(&independent, JobCancel::new())
            .await
            .unwrap()
            .step_results[0]
            .annotations[0]
            .message,
        "new job"
    );
}

#[tokio::test]
async fn matchers_persist_but_capture_state_does_not_and_owner_removal_is_shared() {
    let env = TestEnv::setup().await;
    let workspace = env.workspace.workspace_dir();
    std::fs::create_dir_all(workspace.join(".git")).unwrap();
    std::fs::write(
        workspace.join(".git/config"),
        "url = https://github.com/owner/repo\n",
    )
    .unwrap();
    std::fs::write(workspace.join("file.rs"), "").unwrap();
    std::fs::write(
        workspace.join("matcher.json"),
        serde_json::to_vec(&json!({"problemMatcher":[{
        "owner":"compiler","severity":"warning","pattern":[
            {"regexp":"^FILE (.+)$","file":1},
            {"regexp":"^([0-9]+): (.+)$","line":1,"message":2,"loop":true}
        ]}]}))
        .unwrap(),
    )
    .unwrap();
    let manifest = manifest_with_steps_and_context(
        vec![
            script_step(
                "register",
                "echo '::add-matcher::matcher.json'; echo 'FILE file.rs'",
            ),
            script_step(
                "match",
                "echo '2: not carried'; echo 'FILE file.rs'; echo '3: first'; echo '4: second'",
            ),
            script_step(
                "remove",
                "echo '::remove-matcher OWNER=COMPILER::'; echo 'FILE file.rs'; echo '5: removed'",
            ),
        ],
        &env.mock_server.uri(),
        json!({"github":{"repository":"owner/repo","server_url":"https://github.com"}}),
    );
    let result = env
        .run_result_with_cancel(&manifest, JobCancel::new())
        .await
        .unwrap();
    assert_eq!(result.conclusion, JobConclusion::Succeeded);
    assert!(result.step_results[0].annotations.is_empty());
    assert!(result.step_results[2].annotations.is_empty());
    let matched = &result.step_results[1].annotations;
    assert_eq!(matched.len(), 2);
    assert_eq!(
        (
            matched[0].message.as_str(),
            matched[0].path.as_deref(),
            matched[0].start_line
        ),
        ("first", Some("file.rs"), 3)
    );
    assert_eq!(
        (matched[1].message.as_str(), matched[1].start_line),
        ("second", 4)
    );
}

#[tokio::test]
async fn script_exit_errors_are_published_but_error_commands_alone_do_not_fail() {
    let env = TestEnv::setup().await;
    let manifest = manifest_with_steps(
        vec![script_step("fail", "echo '::error::diagnostic'; exit 7")],
        &env.mock_server.uri(),
    );
    let result = env
        .run_result_with_cancel(&manifest, JobCancel::new())
        .await
        .unwrap();
    assert_eq!(result.conclusion, JobConclusion::Failed);
    assert_eq!(
        result.step_results[0]
            .annotations
            .iter()
            .map(|annotation| annotation.message.as_str())
            .collect::<Vec<_>>(),
        ["diagnostic", "Process completed with exit code 7."]
    );
}

#[tokio::test]
async fn finalization_errors_use_a_task_record_even_without_job_annotation_feature() {
    let mut env = TestEnv::setup().await;
    let mut manifest = manifest_with_steps(vec![], &env.mock_server.uri());
    manifest.actions_environment = Some(
        serde_json::from_value(json!({
            "name":"preview", "url":{"type":3,"expr":"fromJSON('broken')"}
        }))
        .unwrap(),
    );
    env.configure_from_manifest(&manifest);

    let result = env
        .run_result_with_cancel(&manifest, JobCancel::new())
        .await
        .unwrap();

    assert_eq!(result.conclusion, JobConclusion::Failed);
    assert!(result.annotations.is_empty());
    let step = &result.step_results[0];
    assert_eq!(step.name, "Complete job");
    assert_eq!(step.conclusion.as_deref(), Some("failed"));
    assert_eq!(step.annotations.len(), 2);
    assert_eq!(
        step.annotations[0].message,
        "Failed to evaluate environment url"
    );
    let requests = env.mock_server.received_requests().await.unwrap();
    let completed = requests
        .iter()
        .filter_map(|request| serde_json::from_slice::<Value>(&request.body).ok())
        .flat_map(|body| body["value"].as_array().cloned().unwrap_or_default())
        .find(|record| record["id"] == step.external_id && record["state"] == 2)
        .unwrap();
    assert_eq!(completed["errorCount"], 2);
    assert_eq!(completed["issues"].as_array().unwrap().len(), 2);
}
