use std::collections::HashMap;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use base64::Engine;
use reqwest::{Method, StatusCode, Url};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::job::masker::SecretMasker;
use crate::job::schema::JobManifest;

const RESOLVE_LOCATION: &str = "27d7f831-88c1-4719-8ca1-6a061dad90eb";

#[derive(Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionDownloadInfo {
    #[serde(default)]
    pub authentication: Option<DownloadAuthentication>,
    #[serde(default, alias = "name")]
    pub name_with_owner: String,
    #[serde(default, alias = "resolved_name")]
    pub resolved_name_with_owner: String,
    #[serde(default, alias = "resolved_sha")]
    pub resolved_sha: String,
    #[serde(default, alias = "tar_url")]
    pub tarball_url: String,
    #[serde(default, rename = "ref", alias = "version")]
    pub git_ref: String,
    #[serde(default, alias = "zip_url")]
    pub zipball_url: String,
}

// Job manifests are Debug elsewhere. Download credentials and signed URLs must
// never become part of a diagnostic through the manifest's derived formatter.
impl std::fmt::Debug for ActionDownloadInfo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ActionDownloadInfo")
            .field("name_with_owner", &self.name_with_owner)
            .field("resolved_name_with_owner", &self.resolved_name_with_owner)
            .field("resolved_sha", &self.resolved_sha)
            .field("git_ref", &self.git_ref)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadAuthentication {
    #[serde(default)]
    pub token: String,
    #[serde(default, alias = "expires_at")]
    pub expires_at: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ActionDownloadInfoCollection {
    #[serde(default)]
    pub actions: HashMap<String, ActionDownloadInfo>,
}

pub(super) struct DownloadService {
    kind: ServiceKind,
    token: String,
    dependencies: Vec<String>,
}

enum ServiceKind {
    Launch {
        url: Url,
    },
    Legacy {
        base: Url,
        route_values: HashMap<String, String>,
    },
}

impl DownloadService {
    pub(super) fn from_manifest(manifest: &JobManifest) -> Result<Self> {
        let token = manifest.access_token()?.to_string();
        let kind = if let Some(endpoint) = manifest.variables.get("system.github.launch_endpoint")
            && !endpoint.value.is_empty()
        {
            let mut url = http_url(&endpoint.value)?;
            // Launch defines this path relative to the origin, not the base path.
            url.set_path(&format!(
                "/actions/build/{}/jobs/{}/runnerresolve/actions",
                manifest.plan.plan_id, manifest.plan.job_id
            ));
            url.set_query(None);
            ServiceKind::Launch { url }
        } else {
            ServiceKind::Legacy {
                base: http_url(manifest.server_url()?)?,
                route_values: HashMap::from([
                    (
                        "scopeIdentifier".into(),
                        manifest.plan.scope_identifier.clone(),
                    ),
                    ("hubName".into(), manifest.plan.plan_type.clone()),
                    ("planId".into(), manifest.plan.plan_id.clone()),
                    ("jobId".into(), manifest.plan.job_id.clone()),
                ]),
            }
        };
        Ok(Self {
            kind,
            token,
            dependencies: manifest.actions_dependencies.clone(),
        })
    }

    pub(super) async fn resolve(
        &self,
        http: &DownloadHttp,
        repository: &str,
        git_ref: &str,
        path: Option<&str>,
    ) -> Result<ActionDownloadInfoCollection> {
        let (url, mut body) = match &self.kind {
            ServiceKind::Launch { url } => (
                url.clone(),
                json!({"actions": [{
                    "action": repository, "version": git_ref, "path": path
                }]}),
            ),
            ServiceKind::Legacy { base, route_values } => {
                // VSS discovers the resource's route rather than fixing a public
                // API URL, which also preserves enterprise virtual directories.
                let options_url =
                    http_url(&format!("{}/_apis/", base.as_str().trim_end_matches('/')))?;
                let locations: Value = serde_json::from_slice(
                    &http
                        .send(
                            Method::OPTIONS,
                            options_url,
                            None,
                            Some(format!("Bearer {}", self.token)),
                            true,
                        )
                        .await?,
                )
                .context("reading action resolver locations")?;
                let location = locations
                    .get("value")
                    .and_then(Value::as_array)
                    .and_then(|locations| {
                        locations.iter().find(|l| {
                            l.get("id")
                                .and_then(Value::as_str)
                                .is_some_and(|id| id.eq_ignore_ascii_case(RESOLVE_LOCATION))
                        })
                    })
                    .context("job service does not advertise action download resolution")?;
                let mut route = location
                    .get("routeTemplate")
                    .and_then(Value::as_str)
                    .context("action resolver location has no route template")?
                    .to_string();
                for key in ["area", "resourceName"] {
                    if let Some(value) = location.get(key).and_then(Value::as_str) {
                        route = route.replace(&format!("{{{key}}}"), value);
                        if key == "resourceName" {
                            route = route.replace("{resource}", value);
                        }
                    }
                }
                for (key, value) in route_values {
                    let encoded = url_segment(value)?;
                    route = route.replace(&format!("{{{key}}}"), &encoded);
                }
                if route.contains(['{', '}']) {
                    bail!("unsupported action resolver route template");
                }
                let mut url = http_url(&format!(
                    "{}/{}",
                    base.as_str().trim_end_matches('/'),
                    route.trim_start_matches('/')
                ))?;
                url.query_pairs_mut()
                    .append_pair("jobId", &route_values["jobId"])
                    .append_pair("api-version", "6.0-preview.1");
                (
                    url,
                    json!({"actions": [{"nameWithOwner": repository, "ref": git_ref, "path": path}]}),
                )
            }
        };
        if matches!(self.kind, ServiceKind::Launch { .. }) && !self.dependencies.is_empty() {
            body["actions_dependencies"] = json!(self.dependencies);
        }
        let bytes = http
            .send(
                Method::POST,
                url,
                Some(body),
                Some(format!("Bearer {}", self.token)),
                true,
            )
            .await?;
        serde_json::from_slice(&bytes).context("reading action download resolution response")
    }
}

fn url_segment(value: &str) -> Result<String> {
    // URL's path API percent-encodes path syntax without introducing a new crate.
    let mut url = http_url("http://localhost")?;
    if let Ok(mut segments) = url.path_segments_mut() {
        segments.push(value);
    }
    Ok(url.path().trim_start_matches('/').to_string())
}

pub(super) fn http_url(value: &str) -> Result<Url> {
    let url =
        Url::parse(value).map_err(|_| anyhow::anyhow!("invalid action service/archive URL"))?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        bail!("action service/archive URL must use HTTP(S) without user information");
    }
    Ok(url)
}

pub(super) struct DownloadHttp {
    pub client: reqwest::Client,
    pub masks: SecretMasker,
    pub cancel: CancellationToken,
    pub retry_delay: Duration,
    pub bearer_for_codeload: bool,
}

impl DownloadHttp {
    pub(super) fn new(client: reqwest::Client) -> Self {
        Self {
            client,
            masks: SecretMasker::default(),
            cancel: CancellationToken::new(),
            retry_delay: if std::env::var_os("_GITHUB_ACTION_DOWNLOAD_NO_BACKOFF")
                .is_some_and(|v| !v.is_empty())
            {
                Duration::ZERO
            } else {
                Duration::from_secs(10 + u64::from(uuid::Uuid::new_v4().as_bytes()[0]) % 21)
            },
            bearer_for_codeload: false,
        }
    }

    pub(super) fn register_token(&self, token: &str) {
        self.masks.add(token);
        if !token.is_empty() {
            self.masks.add(
                &base64::engine::general_purpose::STANDARD
                    .encode(format!("x-access-token:{token}")),
            );
        }
    }

    pub(super) fn archive_auth(&self, url: &Url, token: &str) -> Option<String> {
        self.register_token(token);
        if token.is_empty() {
            return None;
        }
        if self.bearer_for_codeload
            && (url
                .host_str()
                .is_some_and(|h| h.to_ascii_lowercase().starts_with("codeload."))
                || url.path().starts_with("/_codeload/"))
        {
            Some(format!("Bearer {token}"))
        } else {
            Some(format!(
                "Basic {}",
                base64::engine::general_purpose::STANDARD.encode(format!("x-access-token:{token}"))
            ))
        }
    }

    async fn request_archive(&self, url: Url, auth: Option<&str>) -> Result<reqwest::Response> {
        // HttpClientHandler (used by the official runner) clears Authorization
        // on every redirect. reqwest's default keeps it for the same origin.
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(30))
            .build()
            .context("building action archive HTTP client")?;
        let mut url = url;
        for redirects in 0..=50 {
            let mut request = client
                .get(url.clone())
                .header("User-Agent", "chimera")
                .timeout(Duration::from_secs(20 * 60));
            if redirects == 0
                && let Some(auth) = auth
            {
                request = request.header("Authorization", auth);
            }
            let response = request.send().await.map_err(|_| {
                anyhow::anyhow!("could not download action archive: HTTP request failed")
            })?;
            if !matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
                return Ok(response);
            }
            let Some(location) = response.headers().get("Location") else {
                return Ok(response);
            };
            if redirects == 50 {
                bail!("action archive exceeded the redirect limit");
            }
            let location = location
                .to_str()
                .context("invalid action archive redirect header")?;
            let next = url
                .join(location)
                .map_err(|_| anyhow::anyhow!("invalid action archive redirect URL"))?;
            let next = http_url(next.as_str())?;
            if url.scheme() == "https" && next.scheme() != "https" {
                bail!("action archive redirect would downgrade HTTPS");
            }
            url = next;
        }
        bail!("action archive exceeded the redirect limit")
    }

    pub(super) async fn send(
        &self,
        method: Method,
        url: Url,
        body: Option<Value>,
        auth: Option<String>,
        resolving: bool,
    ) -> Result<Vec<u8>> {
        let operation = if resolving {
            "resolve action download information"
        } else {
            "download action archive"
        };
        for attempt in 1..=3 {
            let mut request = self
                .client
                .request(method.clone(), url.clone())
                .header("User-Agent", "chimera")
                .header("Accept", "application/json")
                .timeout(Duration::from_secs(20 * 60));
            if let Some(auth) = &auth {
                request = request.header("Authorization", auth);
            }
            if let Some(body) = &body {
                request = request.json(body);
            }
            let mut delay = self.retry_delay;
            let result = async {
                let response = if resolving {
                    request
                        .send()
                        .await
                        // reqwest errors contain signed query strings.
                        .map_err(|_| {
                            anyhow::anyhow!("could not {operation}: HTTP request failed")
                        })?
                } else {
                    self.request_archive(url.clone(), auth.as_deref()).await?
                };
                let status = response.status();
                if !status.is_success() {
                    if let Some(seconds) = response
                        .headers()
                        .get("Retry-After")
                        .and_then(|h| h.to_str().ok())
                        .and_then(|h| h.parse::<u64>().ok())
                    {
                        delay = Duration::from_secs(seconds.clamp(10, 600));
                    }
                    return Ok(Err(status));
                }
                let bytes = response.bytes().await.map_err(|_| {
                    anyhow::anyhow!("could not {operation}: reading HTTP response failed")
                })?;
                Ok::<_, anyhow::Error>(Ok(bytes.to_vec()))
            };
            let result = tokio::select! {
                biased;
                _ = self.cancel.cancelled() => bail!("action download cancelled"),
                result = tokio::time::timeout(Duration::from_secs(20 * 60), result) => {
                    result.unwrap_or_else(|_| Err(anyhow::anyhow!("could not {operation}: HTTP request timed out")))
                },
            };
            match result {
                Ok(Ok(bytes)) => return Ok(bytes),
                Ok(Err(status)) => {
                    let terminal = if resolving {
                        matches!(
                            status,
                            StatusCode::UNPROCESSABLE_ENTITY | StatusCode::TOO_MANY_REQUESTS
                        )
                    } else {
                        matches!(status, StatusCode::FORBIDDEN | StatusCode::NOT_FOUND)
                    };
                    if terminal || attempt == 3 {
                        bail!("could not {operation}: HTTP {status}");
                    }
                }
                Err(error) if attempt == 3 => return Err(error),
                Err(_) => {}
            }
            tokio::select! {
                biased;
                _ = self.cancel.cancelled() => bail!("action download cancelled"),
                _ = tokio::time::sleep(delay) => {}
            }
        }
        bail!("could not {operation}")
    }
}
