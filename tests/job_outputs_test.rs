mod common;

use std::collections::HashMap;

use chimera::job::client::JobConclusion;
use chimera::job::manifest::normalize_manifest;
use common::*;
use serde_json::json;

#[tokio::test]
async fn declared_names_select_the_right_step_and_reach_downstream_needs() {
    let env = TestEnv::setup().await;
    let mut manifest = manifest_with_steps(
        vec![
            script_step("first", r#"echo 'version=first' >> "$GITHUB_OUTPUT""#),
            script_step("second", r#"echo 'version=second' >> "$GITHUB_OUTPUT""#),
        ],
        &env.mock_server.uri(),
    );
    manifest.job_outputs = Some(json!({
        "release": "${{ steps.first.outputs.version }}",
        "combined": "${{ format('{0}-{1}', steps.first.outputs.version, steps.second.outputs.version) }}",
        "literal": "constant"
    }));

    let (conclusion, outputs) = env.run(&manifest).await.unwrap();
    assert_eq!(conclusion, JobConclusion::Succeeded);
    assert_eq!(
        outputs,
        HashMap::from([
            ("release".into(), "first".into()),
            ("combined".into(), "first-second".into()),
            ("literal".into(), "constant".into()),
        ])
    );

    let downstream = manifest_with_steps_and_context(
        vec![script_step(
            "check",
            r#"
            test '${{ needs.build.outputs.release }}' = first
            test -z '${{ needs.build.outputs.version }}'
        "#,
        )],
        &env.mock_server.uri(),
        json!({"needs": {"build": {"result": "success", "outputs": outputs}}}),
    );
    assert_eq!(
        env.run(&downstream).await.unwrap().0,
        JobConclusion::Succeeded
    );
}

#[tokio::test]
async fn undeclared_step_outputs_are_not_job_outputs() {
    let env = TestEnv::setup().await;
    let manifest = manifest_with_steps(
        vec![script_step(
            "build",
            r#"echo 'version=private-to-step' >> "$GITHUB_OUTPUT""#,
        )],
        &env.mock_server.uri(),
    );
    let (conclusion, outputs) = env.run(&manifest).await.unwrap();
    assert_eq!(conclusion, JobConclusion::Succeeded);
    assert!(outputs.is_empty());
}

#[tokio::test]
async fn raw_template_mapping_preserves_literal_text_and_does_not_reevaluate_values() {
    let env = TestEnv::setup().await;
    let mut manifest = manifest_with_steps(
        vec![script_step(
            "build",
            r#"printf 'version=$%s\n' '{{ fromJSON' >> "$GITHUB_OUTPUT""#,
        )],
        &env.mock_server.uri(),
    );
    // A value written by a process is data, even when it looks like an expression.
    let tokens = json!({"type": 2, "map": [
        {"Key": {"type": 0, "lit": "release"},
         "Value": {"type": 3, "expr": "steps.build.outputs.version"}},
        {"Key": {"type": 0, "lit": "literal"},
         "Value": {"type": 0, "lit": "${{ unknownFunction() }}"}},
        {"Key": {"type": 0, "lit": "interpolated"},
         "Value": {"type": 1, "seq": [
             {"type": 0, "lit": "prefix-"}, {"type": 3, "expr": "steps.build.outputs.version"}
         ]}}
    ]});
    manifest.job_outputs =
        Some(normalize_manifest(&json!({"jobOutputs": tokens}))["jobOutputs"].clone());
    let (conclusion, outputs) = env.run(&manifest).await.unwrap();
    assert_eq!(conclusion, JobConclusion::Succeeded);
    assert_eq!(outputs["release"], "${{ fromJSON");
    assert_eq!(outputs["literal"], "${{ unknownFunction() }}");
    assert_eq!(outputs["interpolated"], "prefix-${{ fromJSON");
}

#[tokio::test]
async fn final_environment_and_last_step_failure_are_available_to_outputs() {
    let env = TestEnv::setup().await;
    let mut manifest = manifest_with_steps(
        vec![script_step(
            "build",
            r#"
            echo 'FINAL_VALUE=from-job-env' >> "$GITHUB_ENV"
            echo 'version=usable-after-failure' >> "$GITHUB_OUTPUT"
            exit 6
        "#,
        )],
        &env.mock_server.uri(),
    );
    manifest.job_outputs = Some(json!({
        "release": "${{ steps.build.outputs.version }}",
        "environment": "${{ env.FINAL_VALUE }}",
        "status": "${{ job.status }}"
    }));
    let (conclusion, outputs) = env.run(&manifest).await.unwrap();
    assert_eq!(conclusion, JobConclusion::Failed);
    assert_eq!(outputs["release"], "usable-after-failure");
    assert_eq!(outputs["environment"], "from-job-env");
    assert_eq!(outputs["status"], "failure");
}

#[tokio::test]
async fn empty_missing_and_secret_bearing_outputs_are_filtered() {
    let env = TestEnv::setup().await;
    let mut manifest = manifest_with_steps_and_context(
        vec![script_step(
            "build",
            "echo '::add-mask::dynamic-sensitive-value'",
        )],
        &env.mock_server.uri(),
        json!({"secrets": {"PASSWORD": "sensitive-value"}}),
    );
    manifest.job_outputs = Some(json!({
        "empty": "", "missing": "${{ steps.no_step.outputs.no_output }}",
        "secret": "prefix-${{ secrets.PASSWORD }}-suffix",
        "runtime_token": "test-access-token", "dynamic": "dynamic-sensitive-value",
        "valid": "public-value", "zero": {"type": 6, "num": 0},
        "false": {"type": 5, "bool": false}, "null": {"type": 7}
    }));
    let (conclusion, outputs) = env.run(&manifest).await.unwrap();
    assert_eq!(conclusion, JobConclusion::Succeeded);
    assert_eq!(
        outputs,
        HashMap::from([
            ("valid".into(), "public-value".into()),
            ("zero".into(), "0".into()),
            ("false".into(), "false".into()),
        ])
    );
}

#[tokio::test]
async fn expression_failure_fails_finalization_without_publishing_partial_outputs() {
    let env = TestEnv::setup().await;
    let mut manifest = manifest_with_steps(vec![], &env.mock_server.uri());
    manifest.job_outputs = Some(json!({
        "valid": "must-not-be-partially-published",
        "invalid": "${{ fromJSON('broken') }}"
    }));
    let (conclusion, outputs) = env.run(&manifest).await.unwrap();
    assert_eq!(conclusion, JobConclusion::Failed);
    assert!(outputs.is_empty());
}

#[tokio::test]
async fn duplicate_declared_names_are_case_insensitive() {
    let env = TestEnv::setup().await;
    let mut manifest = manifest_with_steps(vec![], &env.mock_server.uri());
    manifest.job_outputs = Some(json!({"type": 2, "map": [
        {"Key": {"type": 0, "lit": "Release"}, "Value": {"type": 0, "lit": "first"}},
        {"Key": {"type": 0, "lit": "release"}, "Value": {"type": 0, "lit": "second"}}
    ]}));
    let (conclusion, outputs) = env.run(&manifest).await.unwrap();
    assert_eq!(conclusion, JobConclusion::Succeeded);
    assert_eq!(
        outputs,
        HashMap::from([("Release".into(), "second".into())])
    );
}

#[tokio::test]
async fn malformed_declarations_fail_instead_of_publishing_step_outputs() {
    let env = TestEnv::setup().await;
    for declaration in [
        json!([]),
        json!({"type": 2}),
        json!({"type": 2, "map": [{"Key": {"type": 3, "expr": "'dynamic-name'"}, "Value": "value"}]}),
        json!({"invalid": {"type": 3}}),
        json!({"invalid": {"type": 99}}),
    ] {
        let mut manifest = manifest_with_steps(vec![], &env.mock_server.uri());
        manifest.job_outputs = Some(declaration);
        let (conclusion, outputs) = env.run(&manifest).await.unwrap();
        assert_eq!(conclusion, JobConclusion::Failed);
        assert!(outputs.is_empty());
    }
}
