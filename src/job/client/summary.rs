use anyhow::{Context, Result, bail};
use chrono::Utc;
use std::time::Duration;

use super::JobClient;
use crate::job::schema::Plan;
use crate::utils::format_results_timestamp;

#[derive(serde::Deserialize)]
struct SummaryUploadUrl {
    summary_url: String,
    #[serde(default, deserialize_with = "deserialize_size")]
    soft_size_limit: u64,
    #[serde(default)]
    blob_storage_type: String,
}

fn deserialize_size<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
    #[derive(serde::Deserialize)]
    #[serde(untagged)]
    enum Size {
        Number(u64),
        String(String),
    }
    match <Size as serde::Deserialize>::deserialize(deserializer)? {
        Size::Number(size) => Ok(size),
        Size::String(size) => size.parse().map_err(serde::de::Error::custom),
    }
}

impl JobClient {
    pub async fn upload_results_summary(
        &self,
        plan: &Plan,
        step_id: &str,
        bytes: Vec<u8>,
    ) -> Result<()> {
        let token = self.job_token()?;
        let base = self.results_base_url()?.trim_end_matches('/');
        let identity = serde_json::json!({
            "workflow_run_backend_id": plan.plan_id,
            "workflow_job_run_backend_id": plan.job_id,
            "step_backend_id": step_id,
        });
        let response = self
            .client
            .post(format!(
                "{base}/twirp/results.services.receiver.Receiver/GetStepSummarySignedBlobURL"
            ))
            .bearer_auth(token)
            .header("Accept", "application/json")
            .json(&identity)
            .timeout(Duration::from_secs(15))
            .send()
            .await
            .map_err(reqwest::Error::without_url)
            .context("requesting step summary upload URL")?;
        let status = response.status();
        if !status.is_success() {
            bail!("step summary URL request failed ({status})");
        }
        let signed: SummaryUploadUrl = response
            .json()
            .await
            .map_err(reqwest::Error::without_url)
            .context("parsing step summary upload URL")?;
        if signed.summary_url.is_empty() {
            bail!("empty summary_url in signed URL response");
        }
        let size = bytes.len() as u64;
        if size > signed.soft_size_limit {
            bail!(
                "File size is larger than the upload url allows, file size: {size}, upload url size: {}",
                signed.soft_size_limit
            );
        }
        let mut request = self
            .client
            .put(&signed.summary_url)
            .body(bytes)
            .timeout(Duration::from_secs(30));
        if signed.blob_storage_type == "BLOB_STORAGE_TYPE_AZURE" {
            request = request.header("x-ms-blob-type", "BlockBlob");
            if self.results_summary_create_only {
                // The official Azure SDK path creates each step's blob once.
                request = request.header("If-None-Match", "*");
            }
        }
        let response = request
            .send()
            .await
            .map_err(reqwest::Error::without_url)
            .context("uploading step summary")?;
        if !response.status().is_success() {
            bail!("step summary upload failed ({})", response.status());
        }
        let mut metadata = identity;
        metadata["size"] = size.into();
        metadata["uploaded_at"] = format_results_timestamp(Utc::now()).into();
        let response = self
            .client
            .post(format!(
                "{base}/twirp/results.services.receiver.Receiver/CreateStepSummaryMetadata"
            ))
            .bearer_auth(token)
            .header("Accept", "application/json")
            .json(&metadata)
            .timeout(Duration::from_secs(15))
            .send()
            .await
            .map_err(reqwest::Error::without_url)
            .context("creating step summary metadata")?;
        let status = response.status();
        if !status.is_success() {
            bail!("step summary metadata request failed ({status})");
        }
        let result: serde_json::Value = response
            .json()
            .await
            .map_err(reqwest::Error::without_url)
            .context("parsing step summary metadata response")?;
        if result["ok"] != true {
            bail!("Failed to mark StepSummaryMetadataCreate upload as complete, ok: false");
        }
        Ok(())
    }

    pub async fn upload_legacy_summary(
        &self,
        plan: &Plan,
        step_id: &str,
        bytes: Vec<u8>,
    ) -> Result<()> {
        let mut url = reqwest::Url::parse(&self.server_url).context("invalid VSS endpoint")?;
        let hub = if plan.plan_type.is_empty() {
            "build"
        } else {
            &plan.plan_type
        };
        {
            let mut segments = url
                .path_segments_mut()
                .map_err(|_| anyhow::anyhow!("VSS endpoint cannot hold path segments"))?;
            segments.pop_if_empty();
            if !plan.scope_identifier.is_empty() {
                segments.push(&plan.scope_identifier);
            }
            segments.extend([
                "_apis",
                "distributedtask",
                "hubs",
                hub,
                "plans",
                &plan.plan_id,
                "timelines",
                &plan.timeline_id,
                "records",
                &plan.job_id,
                "attachments",
                "Checks.Step.Summary",
                step_id,
            ]);
        }
        url.query_pairs_mut()
            .append_pair("api-version", "5.1-preview.1");
        let response = self
            .client
            .put(url)
            .bearer_auth(self.job_token()?)
            .header("Content-Type", "application/octet-stream")
            .body(bytes)
            .timeout(Duration::from_secs(30))
            .send()
            .await
            .map_err(reqwest::Error::without_url)
            .context("uploading legacy step summary attachment")?;
        if !response.status().is_success() {
            bail!("legacy step summary upload failed ({})", response.status());
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "summary_test.rs"]
mod summary_test;
