mod common;

use chimera::job::{cancel::JobCancel, client::JobConclusion, manifest::normalize_manifest};
use common::*;
use serde_json::{Value, json};

fn deployment(manifest: &mut chimera::job::schema::JobManifest, url: Value) {
    manifest.actions_environment = Some(
        serde_json::from_value(json!({
            "name": "preview", "url": url,
        }))
        .unwrap(),
    );
}

#[test]
fn manifest_preserves_deployment_name_and_raw_url_separately_from_env() {
    let raw = json!({"actionsEnvironment": {
        "name": "preview", "url": {"type": 3, "expr": "steps.build.outputs.renamed"}
    }, "environmentVariables": [{"type": 2, "map": [{
        "Key": {"type": 0, "lit": "NAME"}, "Value": {"type": 0, "lit": "job-env"}
    }]}]});
    let normalized = normalize_manifest(&raw);
    assert_eq!(normalized["actionsEnvironment"], raw["actionsEnvironment"]);
    let manifest: chimera::job::schema::JobManifest = serde_json::from_value(normalized).unwrap();
    let environment = manifest.actions_environment.unwrap();
    assert_eq!(environment.name, "preview");
    assert_eq!(
        environment.url,
        Some(raw["actionsEnvironment"]["url"].clone())
    );
    assert_eq!(manifest.environment["NAME"], "job-env");
}

#[tokio::test]
async fn evaluates_renamed_step_outputs_and_final_env_after_failure() {
    let env = TestEnv::setup().await;
    let mut manifest = manifest_with_steps(
        vec![script_step(
            "build",
            r#"
        echo 'renamed=release-42' >> "$GITHUB_OUTPUT"
        echo 'HOST=preview.example.invalid' >> "$GITHUB_ENV"
        exit 5
    "#,
        )],
        &env.mock_server.uri(),
    );
    deployment(
        &mut manifest,
        json!({"type": 3, "expr":
        "format('https://{0}/{1}/{2}', env.HOST, steps.build.outputs.renamed, job.status)"}),
    );
    let result = env
        .run_result_with_cancel(&manifest, JobCancel::new())
        .await
        .unwrap();
    assert_eq!(result.conclusion, JobConclusion::Failed);
    assert_eq!(
        result.environment_url.as_deref(),
        Some("https://preview.example.invalid/release-42/failure")
    );
    assert!(result.outputs.is_empty());
}

#[tokio::test]
async fn literal_tokens_and_step_output_values_are_never_evaluated_again() {
    let env = TestEnv::setup().await;
    let mut manifest = manifest_with_steps(
        vec![script_step(
            "build",
            r#"
        printf 'url=https://example.invalid/$%s\n' '{{ fromJSON' >> "$GITHUB_OUTPUT"
    "#,
        )],
        &env.mock_server.uri(),
    );
    for (token, expected) in [
        (
            json!("https://example.invalid/${{ unknown() }}"),
            "https://example.invalid/${{ unknown() }}",
        ),
        (
            json!({"lit": "https://example.invalid/${{ unknown() }}"}),
            "https://example.invalid/${{ unknown() }}",
        ),
        (
            json!({"type": 0, "lit": "https://example.invalid/${{ unknown() }}"}),
            "https://example.invalid/${{ unknown() }}",
        ),
        (
            json!({"type": 3, "expr": "steps.build.outputs.url"}),
            "https://example.invalid/${{ fromJSON",
        ),
    ] {
        deployment(&mut manifest, token);
        let result = env
            .run_result_with_cancel(&manifest, JobCancel::new())
            .await
            .unwrap();
        assert_eq!(result.conclusion, JobConclusion::Succeeded);
        assert_eq!(result.environment_url.as_deref(), Some(expected));
    }
}

#[tokio::test]
async fn absent_and_null_declarations_differ_from_empty_expression_results() {
    let env = TestEnv::setup().await;
    let mut manifest = manifest_with_steps(vec![], &env.mock_server.uri());
    assert!(
        env.run_result_with_cancel(&manifest, JobCancel::new())
            .await
            .unwrap()
            .environment_url
            .is_none()
    );
    for (token, expected) in [
        (Value::Null, None),
        (json!({"type": 7}), None),
        (
            json!({"type": 3, "expr": "steps.missing.outputs.url"}),
            Some(""),
        ),
        (json!({"type": 3, "expr": "null"}), Some("")),
        (json!({"type": 0, "lit": ""}), Some("")),
        (json!({"type": 3, "expr": "false"}), Some("false")),
        (json!({"type": 3, "expr": "12"}), Some("12")),
    ] {
        deployment(&mut manifest, token);
        let result = env
            .run_result_with_cancel(&manifest, JobCancel::new())
            .await
            .unwrap();
        assert_eq!(result.conclusion, JobConclusion::Succeeded);
        assert_eq!(result.environment_url.as_deref(), expected);
    }
}

#[tokio::test]
async fn invalid_url_expressions_fail_the_job_but_preserve_valid_job_outputs() {
    let env = TestEnv::setup().await;
    let mut manifest = manifest_with_steps(vec![], &env.mock_server.uri());
    manifest.job_outputs = Some(json!({"valid": "release-42"}));
    for token in [
        json!({"type": 3, "expr": "fromJSON('broken')"}),
        json!({"type": 3, "expr": "fromJSON('[]')"}),
        json!({"type": 3, "expr": "fromJSON('{}')"}),
        json!({"type": 3, "expr": "steps.build.outputs["}),
        json!({"type": 3}),
        json!({"type": 1, "seq": ["url"]}),
        json!({"type": 2, "map": []}),
        json!({"type": 99}),
        json!([]),
    ] {
        deployment(&mut manifest, token.clone());
        let result = env
            .run_result_with_cancel(&manifest, JobCancel::new())
            .await
            .unwrap();
        assert_eq!(result.conclusion, JobConclusion::Failed, "{token}");
        assert!(result.environment_url.is_none(), "{token}");
        assert_eq!(result.outputs["valid"], "release-42");
    }
}

#[tokio::test]
async fn masks_registered_during_steps_filter_both_expression_and_literal_urls() {
    let env = TestEnv::setup().await;
    let mut manifest = manifest_with_steps(
        vec![script_step(
            "build",
            r#"
        echo '::add-mask::synthetic-deployment-sensitive-value'
        echo 'url=https://example.invalid/synthetic-deployment-sensitive-value' >> "$GITHUB_OUTPUT"
    "#,
        )],
        &env.mock_server.uri(),
    );
    for token in [
        json!({"type": 3, "expr": "steps.build.outputs.url"}),
        json!({"type": 0, "lit": "https://example.invalid/synthetic-deployment-sensitive-value"}),
    ] {
        deployment(&mut manifest, token);
        let result = env
            .run_result_with_cancel(&manifest, JobCancel::new())
            .await
            .unwrap();
        assert_eq!(result.conclusion, JobConclusion::Succeeded);
        assert!(result.environment_url.is_none());
    }
}

#[tokio::test]
async fn post_action_environment_updates_are_available_at_finalization() {
    let env = TestEnv::setup().await;
    let action = env
        .workspace
        .workspace_dir()
        .join(".github/actions/deployment");
    std::fs::create_dir_all(&action).unwrap();
    std::fs::write(action.join("action.yml"), "name: deployment\nruns:\n  using: node20\n  main: main.js\n  post: post.js\n  post-if: always()\n").unwrap();
    std::fs::write(action.join("main.js"), "").unwrap();
    std::fs::write(action.join("post.js"), "require('fs').appendFileSync(process.env.GITHUB_ENV, 'DEPLOY_URL=https://example.invalid/post\\n'); process.exitCode=7;").unwrap();
    let mut manifest = manifest_with_steps(
        vec![local_action_step("deploy", "./.github/actions/deployment")],
        &env.mock_server.uri(),
    );
    deployment(
        &mut manifest,
        json!({"type": 3, "expr": "format('{0}/{1}', env.DEPLOY_URL, job.status)"}),
    );
    let result = env
        .run_result_with_cancel(&manifest, JobCancel::new())
        .await
        .unwrap();
    assert_eq!(result.conclusion, JobConclusion::Failed);
    assert_eq!(
        result.environment_url.as_deref(),
        Some("https://example.invalid/post/failure")
    );
}

#[tokio::test]
async fn cancellation_still_takes_priority_over_url_evaluation_failure() {
    let env = TestEnv::setup().await;
    let mut manifest = manifest_with_steps(vec![], &env.mock_server.uri());
    deployment(
        &mut manifest,
        json!({"type": 3, "expr": "fromJSON('broken')"}),
    );
    let cancel = JobCancel::new();
    cancel.force();
    let result = env.run_result_with_cancel(&manifest, cancel).await.unwrap();
    assert_eq!(result.conclusion, JobConclusion::Cancelled);
    assert!(result.environment_url.is_none());
}

#[tokio::test]
async fn finalization_diagnostics_are_masked_and_uploaded_before_job_log_is_sealed() {
    use wiremock::matchers::{method, path, path_regex};
    use wiremock::{Mock, ResponseTemplate};
    for invalid in [false, true] {
        let mut env = TestEnv::setup().await;
        let mut manifest = manifest_with_results_endpoint(
            vec![script_step(
                "build",
                "echo '::add-mask::synthetic-private-deployment'",
            )],
            &env.mock_server.uri(),
        );
        manifest.actions_environment = Some(
            serde_json::from_value(json!({
                "name": "synthetic-private-deployment",
                "url": {"type": 3, "expr": if invalid {
                    "fromJSON('synthetic-private-deployment')"
                } else { "'https://example.invalid/synthetic-private-deployment'" }}
            }))
            .unwrap(),
        );
        Mock::given(method("POST"))
            .and(path_regex(".*Get(Job|Step)LogsSignedBlobURL$"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "logs_url": format!("{}/blob?sig=test", env.mock_server.uri()),
                "blob_storage_type": "BLOB_STORAGE_TYPE_AZURE"
            })))
            .mount(&env.mock_server)
            .await;
        Mock::given(method("PUT"))
            .and(path("/blob"))
            .respond_with(ResponseTemplate::new(201))
            .mount(&env.mock_server)
            .await;
        Mock::given(method("POST"))
            .and(path_regex(".*Create(Job|Step)LogsMetadata$"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&env.mock_server)
            .await;
        env.configure_from_manifest(&manifest);
        let result = env
            .run_result_with_cancel(&manifest, JobCancel::new())
            .await
            .unwrap();
        assert!(result.environment_url.is_none());
        assert_eq!(
            result.conclusion,
            if invalid {
                JobConclusion::Failed
            } else {
                JobConclusion::Succeeded
            }
        );
        let finalization = result
            .step_results
            .iter()
            .find(|step| step.name == "Complete job")
            .unwrap();
        assert_eq!(finalization.status, "completed");
        assert_eq!(
            finalization.conclusion.as_deref(),
            Some(if invalid { "failed" } else { "succeeded" })
        );
        assert_eq!(finalization.annotations.len(), if invalid { 2 } else { 1 });
        assert!(
            finalization
                .annotations
                .iter()
                .all(|annotation| !annotation.message.contains("synthetic-private-deployment"))
        );
        assert!(result.annotations.is_empty());
        let requests = env.mock_server.received_requests().await.unwrap();
        let content = requests
            .iter()
            .filter(|request| {
                request.method == "PUT"
                    && request
                        .url
                        .query()
                        .unwrap_or_default()
                        .contains("comp=appendblock")
            })
            .map(|request| String::from_utf8_lossy(&request.body))
            .collect::<String>();
        assert!(
            content.contains("Evaluate and set environment url"),
            "{content}"
        );
        assert!(
            !content.contains("synthetic-private-deployment"),
            "{content}"
        );
        assert!(
            content.contains(if invalid {
                "##[error]Failed to evaluate environment url"
            } else {
                "Skip setting environment url as environment '***' may contain secret."
            }),
            "{content}"
        );
    }
}
