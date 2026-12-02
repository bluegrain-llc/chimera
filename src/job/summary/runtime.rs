use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tracing::{debug, warn};

use crate::job::JobClient;
use crate::job::logs::LogSender;
use crate::job::masker::SecretMasker;
use crate::job::schema::Plan;
use crate::job::workspace::Workspace;

#[derive(Clone)]
pub(crate) struct Publisher {
    sender: mpsc::UnboundedSender<Upload>,
}

struct Upload {
    step_id: String,
    bytes: Vec<u8>,
    files: Files,
}

struct Files {
    original: PathBuf,
    scrubbed: PathBuf,
}

impl Files {
    async fn clean(self) {
        for file in [self.original, self.scrubbed] {
            if let Err(error) = tokio::fs::remove_file(&file).await
                && error.kind() != std::io::ErrorKind::NotFound
            {
                warn!(error = %error, "removing a summary command file failed");
            }
        }
    }
}

impl Publisher {
    pub(crate) fn start(
        client: Arc<JobClient>,
        plan: Plan,
        masks: SecretMasker,
    ) -> (Self, JoinHandle<()>) {
        let (sender, mut receiver) = mpsc::unbounded_channel::<Upload>();
        let task = tokio::spawn(async move {
            while let Some(upload) = receiver.recv().await {
                let size = upload.bytes.len();
                let result = if client.has_results_url() {
                    client
                        .upload_results_summary(&plan, &upload.step_id, upload.bytes)
                        .await
                } else {
                    client
                        .upload_legacy_summary(&plan, &upload.step_id, upload.bytes)
                        .await
                };
                if let Err(error) = result {
                    warn!(step = %upload.step_id, error = %masks.mask(&format!("{error:#}")), "summary upload failed; continuing");
                } else {
                    debug!(step = %upload.step_id, bytes = size, "summary upload completed");
                }
                upload.files.clean().await;
            }
        });
        (Self { sender }, task)
    }
}

pub(crate) struct Scope {
    publisher: Publisher,
    step_id: String,
    masks: SecretMasker,
    files: Files,
}

impl Scope {
    pub(crate) async fn begin(
        publisher: Option<&Publisher>,
        masks: &SecretMasker,
        workspace: &Workspace,
        environment: &mut HashMap<String, String>,
        step_id: &str,
        in_container: bool,
    ) -> Result<Option<Self>> {
        let Some(publisher) = publisher else {
            return Ok(None);
        };
        let name = format!("step_summary_{}", uuid::Uuid::new_v4());
        let path = workspace
            .step_summary_file()
            .parent()
            .context("summary command file has no parent")?
            .join(&name);
        tokio::fs::write(&path, b"")
            .await
            .context("creating step summary command file")?;
        environment.insert(
            "GITHUB_STEP_SUMMARY".into(),
            if in_container {
                format!("/github/workflow/{name}")
            } else {
                path.to_string_lossy().into_owned()
            },
        );
        let mut scrubbed = path.as_os_str().to_os_string();
        scrubbed.push("-scrubbed");
        Ok(Some(Self {
            publisher: publisher.clone(),
            step_id: step_id.to_string(),
            masks: masks.clone(),
            files: Files {
                original: path,
                scrubbed: scrubbed.into(),
            },
        }))
    }

    pub(crate) async fn complete(scope: Option<Self>, sender: &LogSender) {
        let Some(scope) = scope else {
            return;
        };
        let path = scope.files.original.clone();
        let masks = scope.masks;
        let result = tokio::task::spawn_blocking(move || super::prepare(&path, &masks)).await;
        match result {
            Ok(Ok(Some(bytes))) => {
                let upload = Upload {
                    step_id: scope.step_id,
                    bytes,
                    files: scope.files,
                };
                if let Err(error) = scope.publisher.sender.send(upload) {
                    warn!("summary uploader stopped before accepting an upload");
                    error.0.files.clean().await;
                }
            }
            result => {
                match result {
                    Ok(Err(error)) => sender.error(error.to_string()).await,
                    Err(error) => {
                        sender
                            .error(format!(
                                "Failed to create step summary using 'GITHUB_STEP_SUMMARY': {error}"
                            ))
                            .await
                    }
                    _ => {}
                }
                scope.files.clean().await;
            }
        }
    }
}
