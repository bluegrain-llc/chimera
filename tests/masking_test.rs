mod common;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use chimera::job::cancel::JobCancel;
use chimera::job::client::JobConclusion;
use common::*;
use serde_json::{Value, json};
use wiremock::matchers::{method, path, path_regex};
use wiremock::{Mock, ResponseTemplate};

#[tokio::test]
async fn encoded_regex_endpoint_and_dynamic_masks_cover_publication_channels() {
    let mut env = TestEnv::setup().await;
    let base = env.mock_server.uri();
    for kind in ["Step", "Job"] {
        Mock::given(method("POST")).and(path_regex(format!(".*Get{kind}LogsSignedBlobURL$")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"logs_url":format!("{base}/{kind}-blob?sig=x"),"blob_storage_type":"BLOB_STORAGE_TYPE_AZURE"})))
            .mount(&env.mock_server).await;
        Mock::given(method("PUT"))
            .and(path(format!("/{kind}-blob")))
            .respond_with(ResponseTemplate::new(201))
            .mount(&env.mock_server)
            .await;
    }
    Mock::given(method("POST")).and(path_regex(".*GetStepSummarySignedBlobURL$"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"summary_url":format!("{base}/summary"),"soft_size_limit":"1048576","blob_storage_type":"BLOB_STORAGE_TYPE_AZURE"})))
        .mount(&env.mock_server).await;
    Mock::given(method("PUT"))
        .and(path("/summary"))
        .respond_with(ResponseTemplate::new(201))
        .mount(&env.mock_server)
        .await;
    Mock::given(method("POST"))
        .and(path_regex(
            ".*(CreateStepSummaryMetadata|CreateStepLogsMetadata|CreateJobLogsMetadata)$",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .mount(&env.mock_server)
        .await;

    let step = script_step(
        "emit",
        r#"
        python3 - <<'PY'
import os,base64
secret='publication-secret-9371'
dynamic='dynamic-'+'registered-6824'
print('::add-mask::'+dynamic, flush=True)
values={'raw':secret,'encoded':base64.b64encode(secret.encode()).decode(),
        'regex':'sensitive-7392','endpoint':'other-endpoint-1749',
        'runtime':base64.b64encode(os.environ['ACTIONS_RUNTIME_TOKEN'].encode()).decode(),
        'dynamic':base64.b64encode(dynamic.encode()).decode()}
with open(os.environ['GITHUB_OUTPUT'],'w') as f:
    for key,value in values.items(): f.write(key+'='+value+'\n')
with open(os.environ['GITHUB_STEP_SUMMARY'],'w') as f:
    for key,value in values.items():
        print('MASK_'+key+'='+value)
        f.write(key+'='+value+'\n')
print('::notice::'+','.join(values.values()))
PY
    "#,
    );
    let mut manifest = manifest_with_results_endpoint(vec![step], &base);
    manifest.context_data["secrets"] = json!({"VALUE":"publication-secret-9371"});
    manifest.mask = vec![json!({"type":"regex","value":"sensitive-[0-9]+"})];
    manifest.variables.insert(
        "DistributedTask.EnhancedAnnotations".into(),
        serde_json::from_value(json!({"value":"true","isSecret":false})).unwrap(),
    );
    manifest.resources.endpoints.push(serde_json::from_value(json!({"name":"extra","authorization":{"scheme":"OAuth","parameters":{"token":"other-endpoint-1749"}}})).unwrap());
    manifest.job_outputs = Some(
        json!({"raw":"${{ steps.emit.outputs.raw }}","encoded":"${{ steps.emit.outputs.encoded }}","regex":"${{ steps.emit.outputs.regex }}","endpoint":"${{ steps.emit.outputs.endpoint }}","runtime":"${{ steps.emit.outputs.runtime }}","dynamic":"${{ steps.emit.outputs.dynamic }}","public":"clean-value"}),
    );
    manifest.actions_environment = Some(serde_json::from_value(json!({"name":"release","url":{"type":3,"expr":"format('https://example.invalid/{0}', steps.emit.outputs.encoded)"}})).unwrap());
    env.configure_from_manifest(&manifest);

    let result = env
        .run_result_with_cancel(&manifest, JobCancel::new())
        .await
        .unwrap();

    assert_eq!(result.conclusion, JobConclusion::Succeeded);
    assert_eq!(
        result.outputs,
        std::collections::HashMap::from([("public".into(), "clean-value".into())])
    );
    assert!(result.environment_url.is_none());
    Mock::given(method("POST"))
        .and(path("/completejob"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&env.mock_server)
        .await;
    env.job_client
        .complete_job(
            &manifest.plan.plan_id,
            &manifest.plan.job_id,
            result.conclusion,
            &json!({"public":{"value":result.outputs["public"]}}),
            chimera::job::client::CompletionMetadata {
                environment_url: result.environment_url.as_deref(),
                step_results: &result.step_results,
                annotations: &result.annotations,
            },
        )
        .await
        .unwrap();
    let requests = env.mock_server.received_requests().await.unwrap();
    let payloads = requests
        .iter()
        .map(|request| String::from_utf8_lossy(&request.body))
        .collect::<String>();
    for secret in [
        "publication-secret-9371",
        "other-endpoint-1749",
        "test-access-token",
        "dynamic-registered-6824",
        "sensitive-7392",
    ] {
        for forbidden in [secret.to_owned(), STANDARD.encode(secret)] {
            assert!(
                !payloads.contains(&forbidden),
                "Published secret form: {forbidden}"
            );
        }
    }
    for kind in ["Step", "Job"] {
        let content = requests
            .iter()
            .filter(|request| {
                request.method == "PUT" && request.url.path() == format!("/{kind}-blob")
            })
            .map(|request| String::from_utf8_lossy(&request.body))
            .collect::<String>();
        assert!(
            content.contains("MASK_encoded=***"),
            "missing masked {kind} log"
        );
        assert!(content.contains("MASK_regex=***"));
        assert!(content.contains("MASK_dynamic=***"));
    }
    let summary = requests
        .iter()
        .find(|request| {
            request.method == "PUT" && request.url.path() == "/summary" && !request.body.is_empty()
        })
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&summary.body),
        "raw=***\nencoded=***\nregex=***\nendpoint=***\nruntime=***\ndynamic=***\n"
    );
    let steps: Vec<Value> = requests
        .iter()
        .filter(|request| request.method == "POST" && request.url.path() == "/completejob")
        .map(|request| serde_json::from_slice(&request.body).unwrap())
        .collect();
    assert!(
        steps
            .iter()
            .any(|body| body.to_string().contains("***,***,***,***,***,***")),
        "notice annotation missing"
    );
}

#[tokio::test]
async fn invalid_regex_prevents_execution_without_exposing_its_pattern() {
    let env = TestEnv::setup().await;
    let marker = env.workspace.workspace_dir().join("executed");
    let mut manifest = manifest_with_steps(
        vec![script_step("must-not-run", "touch executed")],
        &env.mock_server.uri(),
    );
    manifest.mask = vec![json!({"type":2,"value":"private-pattern-\\q"})];

    let error = env.run(&manifest).await.unwrap_err();

    assert!(!marker.exists());
    assert_eq!(format!("{error:#}"), "Invalid server-provided secret mask");
}
