// reference: https://github.com/TerrifiedBug/omp-nous-portal-provider (extensions/nous-portal/auth.ts: device flow, x-nous-refresh-token refresh, inference:invoke scope check)
// reference: https://portal.nousresearch.com/api/oauth/device/code (live response measured 2026-11-30: 600 s code, 5 s interval)

//! Native Nous Portal OAuth (device flow) subscription login.
//!
//! Nous Portal issues short-lived inference JWTs through the RFC 8628 device
//! authorization flow used by the official Hermes CLI client
//! (`client_id = hermes-cli`, `scope = inference:invoke`). Jcode stores the
//! rotating refresh token in its own credential file and mints a fresh access
//! token whenever the current one is about to expire. No Hermes installation is
//! required and nothing is read from Nous-owned files.
//!
//! The subscription itself bills inference to the Portal plan; a
//! `NOUS_PORTAL_API_KEY` pay-as-you-go key is never used as a fallback here.
//!
//! ## Verified contract
//!
//! - `POST {portal}/api/oauth/device/code` with form
//!   `client_id=hermes-cli&scope=inference:invoke`.
//! - `POST {portal}/api/oauth/token` with
//!   `grant_type=urn:ietf:params:oauth:grant-type:device_code`,
//!   `client_id`, `device_code` while polling.
//! - Refresh: `POST {portal}/api/oauth/token` with
//!   `grant_type=refresh_token`, `client_id`, and the refresh token in the
//!   `x-nous-refresh-token` header.
//! - The returned access token is sent as `Authorization: Bearer` to
//!   `https://inference-api.nousresearch.com/v1`.
//!
//! Observed from the live Portal endpoint and the public
//! `omp-nous-portal-provider` reference client. This is not a documented public
//! API contract and may change without notice.

use anyhow::{Context, Result};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

/// Builtin compatible-profile id for the Nous OAuth subscription route.
pub const PROFILE_ID: &str = "nous-oauth";
/// Portal origin used for both the device flow and token refresh.
pub const PORTAL_BASE_URL: &str = "https://portal.nousresearch.com";
/// OpenAI-compatible inference base served behind the subscription.
pub const INFERENCE_BASE_URL: &str = "https://inference-api.nousresearch.com/v1";
/// Public device-flow client id used by the Hermes CLI.
pub const CLIENT_ID: &str = "hermes-cli";
/// Scope required to call the inference API.
pub const SCOPE: &str = "inference:invoke";

const CREDENTIALS_FILE_NAME: &str = "nous_portal.json";
const DEVICE_CODE_PATH: &str = "/api/oauth/device/code";
const TOKEN_PATH: &str = "/api/oauth/token";
const DEVICE_CODE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";
/// Refresh the access token when it has less than this long to live.
const REFRESH_WINDOW_MS: i64 = 120_000;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_BODY_LEN: usize = 64 * 1024;

/// Device authorization challenge returned by [`begin_login`].
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceChallenge {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub verification_uri_complete: Option<String>,
    pub expires_in: i64,
    pub interval: u64,
}

impl std::fmt::Debug for DeviceChallenge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceChallenge")
            .field("device_code", &"[REDACTED]")
            .field("user_code", &self.user_code)
            .field("verification_uri", &self.verification_uri)
            .field("verification_uri_complete", &self.verification_uri_complete)
            .field("expires_in", &self.expires_in)
            .field("interval", &self.interval)
            .finish()
    }
}

/// One poll attempt outcome. [`poll_login`] never sleeps; the caller loops
/// honouring `interval`.
#[derive(Debug, Clone)]
pub enum PollOutcome {
    Pending,
    SlowDown { retry_after: u64 },
    Approved(NousCredentials),
    Denied,
    Expired,
}

/// Stored Nous Portal credentials (Jcode-owned file).
#[derive(Clone, Serialize, Deserialize)]
pub struct NousCredentials {
    pub access_token: String,
    pub refresh_token: String,
    /// Unix millis when the access token expires.
    pub expires_at_ms: i64,
    #[serde(default = "default_token_type")]
    pub token_type: String,
    #[serde(default)]
    pub scope: String,
}

fn default_token_type() -> String {
    "Bearer".to_string()
}

impl std::fmt::Debug for NousCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NousCredentials")
            .field("access_token", &"[REDACTED]")
            .field("refresh_token", &"[REDACTED]")
            .field("expires_at_ms", &self.expires_at_ms)
            .field("token_type", &self.token_type)
            .field("scope", &self.scope)
            .finish()
    }
}

#[derive(Debug, Deserialize)]
struct DeviceAuthorizationResponse {
    #[serde(default)]
    device_code: Option<String>,
    #[serde(default)]
    user_code: Option<String>,
    #[serde(default)]
    verification_uri: Option<String>,
    #[serde(default)]
    verification_uri_complete: Option<String>,
    #[serde(default)]
    expires_in: Option<i64>,
    #[serde(default)]
    interval: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct TokenResponse {
    #[serde(default)]
    access_token: Option<String>,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    expires_in: Option<i64>,
    #[serde(default)]
    token_type: Option<String>,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    error_description: Option<String>,
}

/// Bounded HTTP client: redirects disabled, timeouts enforced.
pub fn http_client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .user_agent(jcode_provider_core::JCODE_USER_AGENT)
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(REQUEST_TIMEOUT)
        .build()
        .context("Failed to build Nous Portal HTTP client")
}

#[cfg(test)]
#[derive(Debug, Clone)]
struct TestEndpoints {
    portal_base: String,
    inference_base: String,
}

#[cfg(test)]
static TEST_ENDPOINTS: std::sync::Mutex<Option<TestEndpoints>> = std::sync::Mutex::new(None);

#[cfg(test)]
pub(crate) fn set_test_endpoints(portal_base: &str, inference_base: &str) -> TestEndpointGuard {
    *TEST_ENDPOINTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(TestEndpoints {
        portal_base: portal_base.to_string(),
        inference_base: inference_base.to_string(),
    });
    TestEndpointGuard
}

#[cfg(test)]
pub(crate) struct TestEndpointGuard;

#[cfg(test)]
impl Drop for TestEndpointGuard {
    fn drop(&mut self) {
        *TEST_ENDPOINTS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    }
}

#[cfg(test)]
fn test_endpoints() -> Option<TestEndpoints> {
    TEST_ENDPOINTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

fn portal_base() -> String {
    #[cfg(test)]
    if let Some(endpoints) = test_endpoints() {
        return endpoints.portal_base;
    }
    PORTAL_BASE_URL.to_string()
}

fn device_code_url() -> String {
    format!("{}{DEVICE_CODE_PATH}", portal_base())
}

fn token_url() -> String {
    format!("{}{TOKEN_PATH}", portal_base())
}

#[cfg(test)]
fn is_loopback_host(host: Option<&str>) -> bool {
    matches!(host, Some("127.0.0.1") | Some("::1") | Some("localhost"))
}

/// The server-supplied verification page must be the Portal's own HTTPS page
/// (plain loopback HTTP is accepted only by tests).
fn verification_url_allowed(raw: &str) -> bool {
    let Ok(parsed) = url::Url::parse(raw) else {
        return false;
    };
    #[cfg(test)]
    if test_endpoints().is_some()
        && parsed.scheme() == "http"
        && is_loopback_host(parsed.host_str())
    {
        return true;
    }
    parsed.scheme() == "https" && parsed.host_str() == Some("portal.nousresearch.com")
}

async fn read_bounded_json<T>(mut response: reqwest::Response) -> Result<T>
where
    T: serde::de::DeserializeOwned,
{
    let mut buffered = Vec::new();
    loop {
        let chunk = response
            .chunk()
            .await
            .context("Nous Portal request failed")?;
        let Some(bytes) = chunk else {
            break;
        };
        if buffered.len().saturating_add(bytes.len()) > MAX_BODY_LEN {
            anyhow::bail!("Nous Portal response exceeded size limit");
        }
        buffered.extend_from_slice(&bytes);
    }
    serde_json::from_slice(&buffered)
        .map_err(|_| anyhow::anyhow!("Nous Portal response was not valid JSON/expected shape"))
}

fn validate_challenge(challenge: &DeviceChallenge) -> Result<()> {
    if challenge.device_code.trim().is_empty() {
        anyhow::bail!("Nous Portal device challenge carries an empty device code");
    }
    if challenge.user_code.trim().is_empty() {
        anyhow::bail!("Nous Portal device challenge carries an empty user code");
    }
    if !verification_url_allowed(&challenge.verification_uri) {
        anyhow::bail!("Nous Portal verification URI is not a portal.nousresearch.com https page");
    }
    if let Some(complete) = challenge.verification_uri_complete.as_deref()
        && !complete.trim().is_empty()
        && !verification_url_allowed(complete)
    {
        anyhow::bail!(
            "Nous Portal verification-complete URI is not a portal.nousresearch.com https page"
        );
    }
    Ok(())
}

/// Start the RFC 8628 device flow.
pub async fn begin_login(client: &reqwest::Client) -> Result<DeviceChallenge> {
    let response = client
        .post(device_code_url())
        .form(&[("client_id", CLIENT_ID), ("scope", SCOPE)])
        .send()
        .await
        .context("Nous Portal sign-in could not be started")?;
    if response.status().is_redirection() {
        anyhow::bail!("Nous Portal sign-in service redirected the request; not following it");
    }
    if !response.status().is_success() {
        let status = response.status();
        anyhow::bail!("Nous Portal sign-in could not be started (HTTP {status})");
    }
    let parsed: DeviceAuthorizationResponse = read_bounded_json(response).await?;
    let challenge = DeviceChallenge {
        device_code: parsed.device_code.unwrap_or_default(),
        user_code: parsed.user_code.unwrap_or_default(),
        verification_uri: parsed.verification_uri.unwrap_or_default(),
        verification_uri_complete: parsed
            .verification_uri_complete
            .filter(|uri| !uri.trim().is_empty()),
        // Portal issues 600 s; clamp so a hostile response cannot extend or
        // collapse the wait.
        expires_in: parsed.expires_in.unwrap_or(600).clamp(60, 3600),
        interval: parsed
            .interval
            .filter(|value| (1..=60).contains(value))
            .unwrap_or(5) as u64,
    };
    validate_challenge(&challenge)?;
    Ok(challenge)
}

/// Poll once for a token. Performs exactly one request and never sleeps.
pub async fn poll_login(
    client: &reqwest::Client,
    challenge: &DeviceChallenge,
) -> Result<PollOutcome> {
    validate_challenge(challenge)?;
    poll_login_by_code(client, &challenge.device_code, challenge.interval).await
}

/// Single poll attempt for a raw device code.
pub async fn poll_login_by_code(
    client: &reqwest::Client,
    device_code: &str,
    interval_secs: u64,
) -> Result<PollOutcome> {
    if device_code.trim().is_empty() {
        anyhow::bail!("Nous Portal device code cannot be empty");
    }
    let safe_interval = if interval_secs == 0 { 5 } else { interval_secs };
    let response = client
        .post(token_url())
        .form(&[
            ("grant_type", DEVICE_CODE_GRANT),
            ("client_id", CLIENT_ID),
            ("device_code", device_code),
        ])
        .send()
        .await
        .context("Nous Portal sign-in poll failed")?;
    if response.status().is_redirection() {
        anyhow::bail!("Nous Portal sign-in service redirected the request; not following it");
    }
    let status = response.status();
    let parsed: TokenResponse = read_bounded_json(response).await?;
    if status.is_success() {
        if parsed.access_token.is_some() {
            let credentials = credentials_from_token(parsed)?;
            if credentials.refresh_token.trim().is_empty() {
                anyhow::bail!("Nous Portal token response missing refresh_token");
            }
            return Ok(PollOutcome::Approved(credentials));
        }
        anyhow::bail!("Nous Portal sign-in response carried no usable token");
    }
    match parsed.error.as_deref() {
        Some("authorization_pending") => Ok(PollOutcome::Pending),
        Some("slow_down") => Ok(PollOutcome::SlowDown {
            retry_after: safe_interval.saturating_add(5),
        }),
        Some("access_denied") | Some("authorization_denied") => Ok(PollOutcome::Denied),
        Some("expired_token") => Ok(PollOutcome::Expired),
        Some(error) => {
            let detail = parsed
                .error_description
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(|value| format!(": {value}"))
                .unwrap_or_default();
            anyhow::bail!("Nous Portal sign-in failed (HTTP {status}, {error}{detail})")
        }
        None => anyhow::bail!("Nous Portal sign-in failed (HTTP {status})"),
    }
}

fn jwt_claims(token: &str) -> Option<serde_json::Value> {
    let payload = token.split('.').nth(1)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload.trim_end_matches('='))
        .ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn token_scopes(parsed: &TokenResponse, access_token: &str) -> Vec<String> {
    let mut values = Vec::new();
    if let Some(scope) = parsed.scope.as_deref() {
        values.push(scope.to_string());
    }
    if let Some(claims) = jwt_claims(access_token) {
        if let Some(scope) = claims.get("scope").and_then(|value| value.as_str()) {
            values.push(scope.to_string());
        }
        if let Some(scope) = claims.get("scp") {
            match scope {
                serde_json::Value::String(value) => values.push(value.clone()),
                serde_json::Value::Array(items) => values.extend(
                    items
                        .iter()
                        .filter_map(|item| item.as_str())
                        .map(str::to_string),
                ),
                _ => {}
            }
        }
    }
    values
        .into_iter()
        .flat_map(|value| {
            value
                .split([',', ' '])
                .filter(|entry| !entry.is_empty())
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .collect()
}

fn credentials_from_token(parsed: TokenResponse) -> Result<NousCredentials> {
    let access_token = parsed
        .access_token
        .as_deref()
        .filter(|token| !token.trim().is_empty())
        .map(str::to_string)
        .ok_or_else(|| anyhow::anyhow!("Nous Portal token response missing access_token"))?;
    let scopes = token_scopes(&parsed, &access_token);
    if !scopes.iter().any(|scope| scope == SCOPE) {
        anyhow::bail!(
            "Nous Portal token is missing the required {SCOPE} scope. Run `jcode login --provider {PROFILE_ID}` again."
        );
    }
    let now_ms = chrono::Utc::now().timestamp_millis();
    let jwt_exp_ms = jwt_claims(&access_token)
        .and_then(|claims| claims.get("exp").and_then(|value| value.as_i64()))
        .map(|exp| exp.saturating_mul(1000));
    let expires_at_ms = jwt_exp_ms.unwrap_or_else(|| {
        now_ms
            + parsed
                .expires_in
                .unwrap_or(3600)
                .max(60)
                .saturating_mul(1000)
    });
    let scope = parsed.scope.unwrap_or_else(|| SCOPE.to_string());
    Ok(NousCredentials {
        access_token,
        refresh_token: parsed.refresh_token.unwrap_or_default(),
        expires_at_ms,
        token_type: parsed.token_type.unwrap_or_else(default_token_type),
        scope,
    })
}

/// Jcode-owned credential file path.
pub fn credentials_path() -> Result<PathBuf> {
    Ok(crate::storage::jcode_dir()?.join(CREDENTIALS_FILE_NAME))
}

pub fn credentials_lock_path() -> Result<PathBuf> {
    Ok(credentials_path()?.with_extension("lock"))
}

static CREDENTIALS_MUTEX: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
static REFRESH_LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();

fn credentials_mutex() -> &'static std::sync::Mutex<()> {
    CREDENTIALS_MUTEX.get_or_init(|| std::sync::Mutex::new(()))
}

fn refresh_lock() -> &'static tokio::sync::Mutex<()> {
    REFRESH_LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}

struct FileLockGuard {
    file: std::fs::File,
}

impl Drop for FileLockGuard {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

fn acquire_file_lock(lock_path: &Path) -> Result<FileLockGuard> {
    if let Some(parent) = lock_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let file = std::fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(lock_path)
        .with_context(|| format!("Failed to open lock file {}", lock_path.display()))?;
    crate::storage::harden_secret_file_permissions(lock_path);
    file.lock()
        .with_context(|| format!("Failed to acquire lock on {}", lock_path.display()))?;
    Ok(FileLockGuard { file })
}

struct CredentialsLockGuard {
    _file_guard: FileLockGuard,
    _process_guard: std::sync::MutexGuard<'static, ()>,
}

fn lock_credentials() -> Result<CredentialsLockGuard> {
    let process_guard = credentials_mutex()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let file_guard = acquire_file_lock(&credentials_lock_path()?)?;
    Ok(CredentialsLockGuard {
        _file_guard: file_guard,
        _process_guard: process_guard,
    })
}

fn validate_stored_credentials(credentials: &NousCredentials) -> Result<()> {
    for (label, value) in [
        ("access token", credentials.access_token.as_str()),
        ("refresh token", credentials.refresh_token.as_str()),
    ] {
        if value.trim().is_empty() {
            anyhow::bail!("Stored Nous Portal credentials carry an empty {label}");
        }
        if value.bytes().any(|byte| byte == b'\r' || byte == b'\n') {
            anyhow::bail!("Stored Nous Portal credentials carry a malformed {label}");
        }
    }
    if credentials.expires_at_ms <= 0 {
        anyhow::bail!("Stored Nous Portal credentials carry no expiry");
    }
    Ok(())
}

/// Persist credentials with owner-only permissions.
pub fn save_credentials(credentials: &NousCredentials) -> Result<()> {
    let _guard = lock_credentials()?;
    save_credentials_locked(credentials)
}

fn save_credentials_locked(credentials: &NousCredentials) -> Result<()> {
    validate_stored_credentials(credentials)?;
    let path = credentials_path()?;
    let json = serde_json::to_string_pretty(credentials).context("Failed to encode credentials")?;
    crate::storage::write_text_secret(&path, &json)
        .with_context(|| format!("Failed to write {}", path.display()))?;
    super::AuthStatus::invalidate_cache();
    Ok(())
}

/// Load stored credentials.
pub fn load_credentials() -> Result<NousCredentials> {
    let path = credentials_path()?;
    if !path.exists() {
        anyhow::bail!("Nous Portal login not found");
    }
    crate::storage::harden_secret_file_permissions(&path);
    let credentials: NousCredentials = crate::storage::read_json(&path).map_err(|_| {
        anyhow::anyhow!("Stored Nous Portal credentials are not valid JSON/expected shape")
    })?;
    validate_stored_credentials(&credentials)?;
    Ok(credentials)
}

/// True when a stored login exists.
pub fn has_cached_auth() -> bool {
    load_credentials().is_ok()
}

/// Delete the stored credentials. Missing file is success.
pub fn clear_credentials() -> Result<()> {
    let _guard = lock_credentials()?;
    let path = credentials_path()?;
    if path.exists() {
        std::fs::remove_file(&path)
            .with_context(|| format!("Failed to remove {}", path.display()))?;
        super::AuthStatus::invalidate_cache();
    }
    Ok(())
}

/// Access token for the request path. Expiry is handled by
/// [`refresh_if_needed`]; returning a stale token here lets the runtime refresh
/// it asynchronously instead of failing provider construction.
pub fn current_access_token() -> Option<String> {
    load_credentials()
        .ok()
        .map(|credentials| credentials.access_token)
}

fn credentials_are_fresh(credentials: &NousCredentials, now_ms: i64) -> bool {
    credentials.expires_at_ms.saturating_sub(now_ms) > REFRESH_WINDOW_MS
}

/// Refresh the access token when it is missing or about to expire.
///
/// Single-flight: concurrent callers serialise on a process-wide async lock and
/// re-check the file after acquiring it.
pub async fn refresh_if_needed(client: &reqwest::Client) -> Result<NousCredentials> {
    let _guard = refresh_lock().lock().await;
    let stored = load_credentials()?;
    let now_ms = chrono::Utc::now().timestamp_millis();
    if credentials_are_fresh(&stored, now_ms) {
        return Ok(stored);
    }
    let refreshed = refresh_credentials(client, &stored).await?;
    save_credentials(&refreshed)?;
    Ok(refreshed)
}

async fn refresh_credentials(
    client: &reqwest::Client,
    stored: &NousCredentials,
) -> Result<NousCredentials> {
    let response = client
        .post(token_url())
        .header("x-nous-refresh-token", stored.refresh_token.as_str())
        .form(&[("grant_type", "refresh_token"), ("client_id", CLIENT_ID)])
        .send()
        .await
        .context("Nous Portal token refresh failed")?;
    if response.status().is_redirection() {
        anyhow::bail!("Nous Portal token service redirected the request; not following it");
    }
    let status = response.status();
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::BAD_REQUEST {
        anyhow::bail!(
            "Nous Portal session expired or was revoked. Run `jcode login --provider {PROFILE_ID}` again."
        );
    }
    if !status.is_success() {
        anyhow::bail!("Nous Portal token refresh failed (HTTP {status})");
    }
    let parsed: TokenResponse = read_bounded_json(response).await?;
    let mut credentials = credentials_from_token(parsed)?;
    if credentials.refresh_token.trim().is_empty() {
        credentials.refresh_token = stored.refresh_token.clone();
    }
    Ok(credentials)
}

#[cfg(test)]
#[path = "nous_tests.rs"]
mod tests;
