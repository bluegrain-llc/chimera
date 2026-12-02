use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use tokio::sync::Mutex;

use anyhow::{Context, Result, bail};
use tracing::{debug, warn};

use super::download_info::{ActionDownloadInfo, DownloadHttp, DownloadService, http_url};
use super::resolve::ActionSource;
use crate::job::masker::SecretMasker;
use crate::job::schema::JobManifest;
use tokio_util::sync::CancellationToken;

const GITHUB_API_URL: &str = "https://api.github.com";

/// Downloaded actions, shared by every job on the machine.
///
/// Entries are stored by commit rather than by ref. A moving ref like `v4` or `main`
/// is resolved again for each job, so a job always runs the commit the ref points
/// to now, and the cache never pins an action to its first download.
pub struct ActionCache {
    cache_dir: PathBuf,
    http: DownloadHttp,
    service: Option<DownloadService>,
    supplied: HashMap<String, ActionDownloadInfo>,
    api_url: String,
    /// Refs resolved during this job, so an action's pre, main and post steps all
    /// run the same commit even if its ref moves while the job is running.
    resolved: Mutex<HashMap<String, ActionDownloadInfo>>,
}

impl ActionCache {
    pub fn new(cache_dir: PathBuf, client: reqwest::Client) -> Self {
        Self::with_api_url(cache_dir, client, GITHUB_API_URL.into())
    }

    fn with_api_url(cache_dir: PathBuf, client: reqwest::Client, api_url: String) -> Self {
        Self {
            cache_dir,
            http: DownloadHttp::new(client),
            service: None,
            supplied: HashMap::new(),
            api_url,
            resolved: Mutex::new(HashMap::new()),
        }
    }

    pub fn from_manifest(
        cache_dir: PathBuf,
        client: reqwest::Client,
        manifest: &JobManifest,
        cancel: CancellationToken,
    ) -> Result<Self> {
        Self::from_manifest_with_masker(
            cache_dir,
            client,
            manifest,
            cancel,
            SecretMasker::default(),
        )
    }

    pub(crate) fn from_manifest_with_masker(
        cache_dir: PathBuf,
        client: reqwest::Client,
        manifest: &JobManifest,
        cancel: CancellationToken,
        masks: SecretMasker,
    ) -> Result<Self> {
        masks.add_manifest(manifest)?;
        let mut cache = Self::new(cache_dir, client);
        cache.http.masks = masks;
        cache.service = Some(DownloadService::from_manifest(manifest)?);
        cache.supplied = manifest
            .actions_download_infos
            .as_ref()
            .map(|infos| infos.actions.clone())
            .unwrap_or_default();
        cache.http.cancel = cancel;
        cache.http.register_token(manifest.access_token()?);
        cache.http.bearer_for_codeload = manifest
            .variables
            .get("actions_use_bearer_token_for_codeload")
            .is_some_and(|v| v.value.eq_ignore_ascii_case("true"));
        for info in cache.supplied.values() {
            if let Some(auth) = &info.authentication {
                cache.http.register_token(&auth.token);
            }
        }
        Ok(cache)
    }

    pub fn secret_masker(&self) -> SecretMasker {
        self.http.masks.clone()
    }

    pub async fn get_action(
        &self,
        source: &ActionSource,
        workspace_dir: &Path,
        access_token: &str,
    ) -> Result<PathBuf> {
        match source {
            ActionSource::Remote {
                owner,
                repo,
                git_ref,
                path,
            } => {
                let info = self
                    .resolve_download(owner, repo, git_ref, path.as_deref(), access_token)
                    .await?;
                let resolved_repository = if info.resolved_name_with_owner.is_empty() {
                    format!("{owner}/{repo}")
                } else {
                    info.resolved_name_with_owner.clone()
                };
                let (resolved_owner, resolved_repo) = resolved_repository
                    .split_once('/')
                    .context("resolved action repository must be owner/repo")?;
                ActionSource::remote(resolved_owner, resolved_repo, &info.resolved_sha, None)
                    .context("invalid resolved action identity")?;
                if !is_commit_sha(&info.resolved_sha) {
                    bail!("resolved action commit is not a full SHA");
                }
                let commit = info.resolved_sha.to_ascii_lowercase();
                let cache_path = self
                    .cache_dir
                    .join(resolved_owner)
                    .join(resolved_repo)
                    .join(&commit);
                if !cache_path.exists() {
                    let token = info
                        .authentication
                        .as_ref()
                        .map(|auth| auth.token.as_str())
                        .filter(|token| !token.is_empty())
                        .unwrap_or(access_token);
                    self.download_archive(&info.tarball_url, &cache_path, token)
                        .await?;
                } else {
                    debug!(owner, repo, git_ref, commit, "action cache hit");
                }

                if let Some(subpath) = path {
                    Ok(cache_path.join(subpath))
                } else {
                    Ok(cache_path)
                }
            }
            ActionSource::Local { path } => Ok(workspace_dir.join(path)),
            ActionSource::Docker { image } => {
                bail!("Docker action '{image}' should be handled before get_action is called")
            }
        }
    }

    async fn resolve_download(
        &self,
        owner: &str,
        repo: &str,
        git_ref: &str,
        path: Option<&str>,
        access_token: &str,
    ) -> Result<ActionDownloadInfo> {
        let repository = format!("{owner}/{repo}");
        let action = format!("{repository}@{git_ref}");
        let mut resolved = self.resolved.lock().await;
        if let Some(info) = resolved.get(&action) {
            return Ok(info.clone());
        }

        let info = if let Some(info) = self.supplied.get(&action) {
            info.clone()
        } else if let Some(service) = &self.service {
            let infos = service
                .resolve(&self.http, &repository, git_ref, path)
                .await?;
            // Register all tokens before validating or logging any response.
            for info in infos.actions.values() {
                if let Some(auth) = &info.authentication {
                    self.http.register_token(&auth.token);
                }
            }
            infos
                .actions
                .get(&action)
                .cloned()
                .context("action resolver omitted the requested action")?
        } else {
            // Standalone caches retain the public API path. Jobs always use
            // from_manifest(), so a service denial never bypasses action policy.
            let commit = self
                .resolve_public_commit(owner, repo, git_ref, access_token)
                .await?;
            ActionDownloadInfo {
                resolved_name_with_owner: repository,
                resolved_sha: commit.clone(),
                tarball_url: format!("{}/repos/{owner}/{repo}/tarball/{commit}", self.api_url),
                ..Default::default()
            }
        };
        if let Some(auth) = &info.authentication {
            self.http.register_token(&auth.token);
        }
        // Cache the entire resolution, including credentials/URL, for every
        // stage and nested action in this job.
        resolved.insert(action, info.clone());
        Ok(info)
    }

    async fn resolve_public_commit(
        &self,
        owner: &str,
        repo: &str,
        git_ref: &str,
        access_token: &str,
    ) -> Result<String> {
        if is_commit_sha(git_ref) {
            return Ok(git_ref.to_ascii_lowercase());
        }
        let action = format!("{owner}/{repo}@{git_ref}");
        let url = format!("{}/repos/{owner}/{repo}/commits/{git_ref}", self.api_url);
        let response = self
            .http
            .client
            .get(&url)
            .header("Authorization", format!("token {access_token}"))
            .header("Accept", "application/vnd.github.sha")
            .header("User-Agent", "chimera")
            .send()
            .await
            .with_context(|| format!("resolving {action}"))?;
        if !response.status().is_success() {
            bail!("failed to resolve {action}: HTTP {}", response.status());
        }
        let body = response.text().await.context("reading resolved commit")?;
        let commit = body.trim();
        if !is_commit_sha(commit) {
            bail!("resolving {action} did not return a commit SHA");
        }
        Ok(commit.to_ascii_lowercase())
    }

    #[cfg(test)]
    async fn download_tarball(
        &self,
        owner: &str,
        repo: &str,
        git_ref: &str,
        dest: &Path,
        access_token: &str,
    ) -> Result<()> {
        self.download_archive(
            &format!("{}/repos/{owner}/{repo}/tarball/{git_ref}", self.api_url),
            dest,
            access_token,
        )
        .await
    }

    async fn download_archive(
        &self,
        archive_url: &str,
        dest: &Path,
        access_token: &str,
    ) -> Result<()> {
        let url = http_url(archive_url)?;
        let auth = self.http.archive_auth(&url, access_token);
        let bytes = self
            .http
            .send(reqwest::Method::GET, url, None, auth, false)
            .await?;

        // Extract to a temp directory, then atomically rename to avoid TOCTOU races.
        // All filesystem I/O runs on the blocking threadpool to avoid starving the runtime.
        let tmp_name = format!(
            "{}.tmp-{}",
            dest.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("action"),
            uuid::Uuid::new_v4()
        );
        let tmp_dir = dest.parent().context("dest has no parent")?.join(&tmp_name);
        let dest = dest.to_path_buf();

        tokio::task::spawn_blocking(move || {
            std::fs::create_dir_all(&tmp_dir)
                .with_context(|| format!("creating temp action dir {}", tmp_dir.display()))?;

            if let Err(error) = extract_tarball(&bytes, &tmp_dir) {
                let _ = std::fs::remove_dir_all(&tmp_dir);
                return Err(error).context("extracting action archive");
            }

            match std::fs::rename(&tmp_dir, &dest) {
                Ok(()) => {}
                Err(e) if dest.exists() => {
                    debug!(error = %e, "action cache dir already exists (concurrent download), using existing");
                    let _ = std::fs::remove_dir_all(&tmp_dir);
                }
                Err(e) => {
                    let _ = std::fs::remove_dir_all(&tmp_dir);
                    return Err(e).context("renaming temp action dir to final location");
                }
            }

            Ok(())
        })
        .await
        .context("extract task panicked")?
    }
}

fn is_commit_sha(git_ref: &str) -> bool {
    git_ref.len() == 40 && git_ref.chars().all(|c| c.is_ascii_hexdigit())
}

/// Returns true if the path contains `..` components that could escape the destination.
fn has_path_traversal(path: &Path) -> bool {
    path.components().any(|c| matches!(c, Component::ParentDir))
}

fn extract_tarball(data: &[u8], dest: &Path) -> Result<()> {
    let decoder = flate2::read::GzDecoder::new(data);
    let mut archive = tar::Archive::new(decoder);

    for entry in archive.entries().context("reading tarball entries")? {
        let mut entry = entry.context("reading tarball entry")?;
        let entry_path = entry.path().context("reading entry path")?.into_owned();

        // Strip the first path component (GitHub adds a prefix like "owner-repo-sha/")
        let stripped: PathBuf = entry_path.components().skip(1).collect();
        if stripped.as_os_str().is_empty() {
            continue;
        }

        if has_path_traversal(&stripped) {
            warn!(path = %entry_path.display(), "skipping tarball entry with path traversal");
            continue;
        }

        let target = dest.join(&stripped);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }

        if entry.header().entry_type().is_dir() {
            std::fs::create_dir_all(&target)?;
        } else {
            entry
                .unpack(&target)
                .with_context(|| format!("writing {}", target.display()))?;
        }
    }

    Ok(())
}

#[cfg(test)]
#[path = "download_test.rs"]
mod download_test;
