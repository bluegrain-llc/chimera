use std::sync::Arc;

use super::*;
use crate::github::auth::TokenManager;
use rsa::RsaPrivateKey;
use serde_json::json;
use wiremock::matchers::{body_partial_json, body_string, header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const GET: &str = "/results/twirp/results.services.receiver.Receiver/GetStepSummarySignedBlobURL";
const META: &str = "/results/twirp/results.services.receiver.Receiver/CreateStepSummaryMetadata";

fn client(server: &MockServer) -> JobClient {
    let key = RsaPrivateKey::new(&mut rsa::rand_core::OsRng, 2048).unwrap();
    let tokens = Arc::new(TokenManager::new(
        reqwest::Client::new(),
        format!("{}/unused-oauth", server.uri()),
        key,
        "runner".into(),
    ));
    let mut client = JobClient::new(reqwest::Client::new(), tokens, server.uri(), server.uri());
    client.set_job_access_token("summary-job-token".into());
    client.set_results_url(format!("{}/results", server.uri()));
    client
}

fn plan() -> Plan {
    Plan {
        scope_identifier: "scope".into(),
        plan_type: "build".into(),
        plan_id: "plan".into(),
        job_id: "job".into(),
        timeline_id: "timeline".into(),
    }
}

#[tokio::test]
async fn results_upload_uses_step_identity_and_job_auth_only_for_results_apis() {
    for (backend, sdk) in [
        ("BLOB_STORAGE_TYPE_AZURE", false),
        ("BLOB_STORAGE_TYPE_AZURE", true),
        ("BLOB_STORAGE_TYPE_UNSPECIFIED", true),
    ] {
        let server = MockServer::start().await;
        Mock::given(method("POST")).and(path(GET)).and(header("authorization", "Bearer summary-job-token"))
            .and(body_partial_json(json!({"workflow_run_backend_id":"plan","workflow_job_run_backend_id":"job","step_backend_id":"child"})))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "summary_url":format!("{}/blob?sig=signed-only",server.uri()), "soft_size_limit":"100",
                "blob_storage_type":backend}))).expect(1).mount(&server).await;
        Mock::given(method("PUT"))
            .and(path("/blob"))
            .and(body_string("é\n"))
            .respond_with(ResponseTemplate::new(201))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST")).and(path(META)).and(header("authorization", "Bearer summary-job-token"))
            .and(body_partial_json(json!({"workflow_run_backend_id":"plan","workflow_job_run_backend_id":"job","step_backend_id":"child","size":3})))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"ok":true}))).expect(1).mount(&server).await;

        let mut client = client(&server);
        client.results_summary_create_only = sdk;
        client
            .upload_results_summary(&plan(), "child", "é\n".as_bytes().to_vec())
            .await
            .unwrap();

        let requests = server.received_requests().await.unwrap();
        assert_eq!(
            requests.iter().map(|r| r.url.path()).collect::<Vec<_>>(),
            [GET, "/blob", META]
        );
        assert!(!requests[1].headers.contains_key("authorization"));
        assert_eq!(
            requests[1]
                .headers
                .get("x-ms-blob-type")
                .map(|value| value.to_str().unwrap()),
            (backend == "BLOB_STORAGE_TYPE_AZURE").then_some("BlockBlob")
        );
        assert_eq!(
            requests[1]
                .headers
                .get("if-none-match")
                .map(|value| value.to_str().unwrap()),
            (sdk && backend == "BLOB_STORAGE_TYPE_AZURE").then_some("*")
        );
        let metadata: serde_json::Value = serde_json::from_slice(&requests[2].body).unwrap();
        chrono::DateTime::parse_from_rfc3339(metadata["uploaded_at"].as_str().unwrap()).unwrap();
    }
}

#[tokio::test]
async fn signed_soft_limit_prevents_blob_and_metadata_uploads() {
    let server = MockServer::start().await;
    Mock::given(method("POST")).and(path(GET)).respond_with(ResponseTemplate::new(200).set_body_json(json!({
        "summary_url":format!("{}/blob?sig=private-signed-marker",server.uri()), "soft_size_limit":2})))
        .mount(&server).await;

    let error = client(&server)
        .upload_results_summary(&plan(), "step", b"abc".to_vec())
        .await
        .unwrap_err();

    assert!(
        error
            .to_string()
            .contains("file size: 3, upload url size: 2")
    );
    assert!(!format!("{error:#}").contains("private-signed-marker"));
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn failed_blob_upload_never_publishes_metadata_or_signed_response_details() {
    let server = MockServer::start().await;
    Mock::given(method("POST")).and(path(GET)).respond_with(ResponseTemplate::new(200).set_body_json(json!({
        "summary_url":format!("{}/blob?sig=private-signed-marker",server.uri()), "soft_size_limit":100})))
        .mount(&server).await;
    Mock::given(method("PUT"))
        .and(path("/blob"))
        .respond_with(ResponseTemplate::new(403).set_body_string("private-signed-marker"))
        .mount(&server)
        .await;

    let error = client(&server)
        .upload_results_summary(&plan(), "step", b"abc".to_vec())
        .await
        .unwrap_err();

    assert!(error.to_string().contains("403"));
    assert!(!format!("{error:#}").contains("private-signed-marker"));
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
}

#[tokio::test]
async fn successful_http_status_still_requires_metadata_ok() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(GET))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
        "summary_url":format!("{}/blob",server.uri()), "soft_size_limit":100})))
        .mount(&server)
        .await;
    Mock::given(method("PUT"))
        .and(path("/blob"))
        .respond_with(ResponseTemplate::new(201))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(META))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"ok":false})))
        .mount(&server)
        .await;

    let error = client(&server)
        .upload_results_summary(&plan(), "step", b"abc".to_vec())
        .await
        .unwrap_err();

    assert!(
        error
            .to_string()
            .contains("Failed to mark StepSummaryMetadataCreate")
    );
}

#[tokio::test]
async fn legacy_attachment_belongs_to_job_record_and_is_named_for_the_embedded_step() {
    let server = MockServer::start().await;
    Mock::given(method("PUT"))
        .and(path("/scope/_apis/distributedtask/hubs/build/plans/plan/timelines/timeline/records/job/attachments/Checks.Step.Summary/child"))
        .and(query_param("api-version","5.1-preview.1"))
        .and(header("authorization","Bearer summary-job-token"))
        .and(header("content-type","application/octet-stream")).and(body_string("# Summary\n"))
        .respond_with(ResponseTemplate::new(200)).expect(1).mount(&server).await;

    client(&server)
        .upload_legacy_summary(&plan(), "child", b"# Summary\n".to_vec())
        .await
        .unwrap();
}

#[test]
fn protobuf_size_limit_accepts_decimal_strings_and_numbers_and_rejects_invalid_values() {
    for value in [json!("1048576"), json!(1048576)] {
        let response: SummaryUploadUrl = serde_json::from_value(
            json!({"summary_url":"https://example.invalid", "soft_size_limit":value}),
        )
        .unwrap();
        assert_eq!(response.soft_size_limit, 1048576);
    }
    for value in [
        json!("-1"),
        json!(-1),
        json!(1.5),
        json!("invalid"),
        json!(true),
        json!("18446744073709551616"),
    ] {
        assert!(
            serde_json::from_value::<SummaryUploadUrl>(
                json!({"summary_url":"https://example.invalid", "soft_size_limit":value})
            )
            .is_err()
        );
    }
}

#[tokio::test]
async fn azure_sdk_mode_refuses_to_replace_a_published_embedded_summary() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let server = MockServer::start().await;
    Mock::given(method("POST")).and(path(GET)).respond_with(ResponseTemplate::new(200).set_body_json(json!({
        "summary_url":format!("{}/blob",server.uri()), "soft_size_limit":"1048576", "blob_storage_type":"BLOB_STORAGE_TYPE_AZURE"})))
        .expect(2).mount(&server).await;
    let writes = Arc::new(AtomicUsize::new(0));
    Mock::given(method("PUT"))
        .and(path("/blob"))
        .and(header("if-none-match", "*"))
        .respond_with(move |_: &wiremock::Request| {
            ResponseTemplate::new(if writes.fetch_add(1, Ordering::SeqCst) == 0 {
                201
            } else {
                409
            })
        })
        .expect(2)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(META))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"ok":true})))
        .expect(1)
        .mount(&server)
        .await;
    let mut client = client(&server);
    let manifest: crate::job::schema::JobManifest = serde_json::from_value(json!({
        "plan":{}, "variables":{"SYSTEM.GITHUB.RESULTS_UPLOAD_WITH_SDK":{"value":" True "}},
        "resources":{"endpoints":[{"name":"SystemVssConnection", "url":server.uri(),
          "authorization":{"scheme":"OAuth", "parameters":{"AccessToken":"summary-job-token"}}}]}
    }))
    .unwrap();
    client.configure_from_manifest(&manifest).unwrap();

    client
        .upload_results_summary(&plan(), "child", b"pre\n".to_vec())
        .await
        .unwrap();
    let error = client
        .upload_results_summary(&plan(), "child", b"post\n".to_vec())
        .await
        .unwrap_err();

    assert!(error.to_string().contains("409"));
}
