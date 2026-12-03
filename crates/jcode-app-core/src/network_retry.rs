use std::time::Duration;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use tokio::process::Command;
use tokio::time::sleep;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use tokio::time::timeout;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetworkWaitPlan {
    pub reason: String,
    pub listener_summary: String,
}

pub fn classify_network_interruption(error: &(dyn std::error::Error + 'static)) -> Option<String> {
    let mut parts = Vec::new();
    let mut current = Some(error);
    while let Some(err) = current {
        let text = err.to_string().to_ascii_lowercase();
        parts.push(text);
        current = err.source();
    }
    classify_text(&parts.join(" | "))
}

pub fn classify_message(message: &str) -> Option<String> {
    classify_text(&message.to_ascii_lowercase())
}

fn classify_text(text: &str) -> Option<String> {
    let network_markers = [
        "connection reset",
        "connection aborted",
        "connection refused",
        "broken pipe",
        "network is unreachable",
        "network unreachable",
        "host is down",
        "no route to host",
        "not connected",
        // TLS-level drops. rustls reports an abrupt close as "peer closed
        // connection without sending TLS close_notify" (its docs URL spells
        // it "unexpected-eof", which the plain "unexpected eof" marker below
        // does not match).
        "close_notify",
        "peer closed connection",
        "tls handshake eof",
        // reqwest/hyper wrap connect-phase failures as "client error
        // (Connect)" and connection-level faults as "connection error: ...".
        "client error (connect)",
        "connection error",
        "dns error",
        "failed to lookup address",
        "temporary failure in name resolution",
        "name or service not known",
        "could not resolve host",
        "couldn't resolve host",
        "host is unreachable",
        "operation timed out",
        "timed out",
        "timeout",
        "error trying to connect",
        "connection closed before message completed",
        "unexpected eof",
        "end of file before message completed",
        // HTTP/2 faults on an established connection. A Wi-Fi roam breaks the
        // multiplexed stream without any timeout or reset wording: "client
        // error (SendRequest): http2 error: stream error received: unspecific
        // protocol error detected".
        "client error (sendrequest)",
        "http2 error",
        // An upstream stall after the request was accepted. The gateway stops
        // emitting and the stream reads as idle, so the failure is a dead
        // connection, not a provider rejection: it recovers on a fresh request.
        // Real shapes: "upstream idle for 60000ms without data" and the
        // OpenAI-compatible stream wrapper "Stream read timeout: no data
        // received for 180 seconds".
        "upstream idle",
        "no data received",
        // A disaggregated-inference gateway losing its prefill instance mid
        // request. The decode side reports it as a transfer failure with no
        // network vocabulary at all: "KVTransferError ... Losing connection
        // with prefill instance". Measured 2026-11-23 (session_tigress).
        "losing connection with prefill instance",
        "kvtransfererror",
    ];
    if network_markers.iter().any(|marker| text.contains(marker)) {
        return Some("the network connection appears to have dropped".to_string());
    }
    None
}

/// Extract the provider host from a transport error that already carries an
/// `endpoint:` line, e.g. `Failed to send ...\n  endpoint: https://api.groq.com/v1/chat/completions`.
///
/// The remote TUI never talks to the provider itself, so it cannot read the
/// configured base URL. The daemon puts the failing endpoint in the error text
/// it sends to the client, which is the only reliable source available here.
pub fn provider_probe_host(error_message: &str) -> Option<String> {
    let line = error_message
        .lines()
        .find_map(|line| line.trim().strip_prefix("endpoint:"))?
        .trim();
    let rest = line.split_once("://").map(|(_, rest)| rest).unwrap_or(line);
    let authority = rest
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default()
        .split('@')
        .last()
        .unwrap_or_default();
    // Strip the port; the reachability probe targets the host, not a specific
    // API path that may legitimately answer 404 without credentials.
    let host = authority.split(':').next().unwrap_or_default();
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

/// Delay before the next free connectivity probe. This counter is separate
/// from `retry_attempts`: re-waiting while offline must NOT spend the user's
/// bounded resend budget, but a fixed 5s loop produced hundreds of identical
/// events in a single outage with no visible change.
pub fn probe_backoff_secs(probe_failures: u8) -> u64 {
    let step = probe_failures.min(6) as u64;
    5u64.saturating_mul(1u64 << step).min(30)
}

pub fn wait_plan() -> NetworkWaitPlan {
    #[cfg(target_os = "linux")]
    {
        NetworkWaitPlan {
            reason: "stream interrupted by a likely network disconnect".to_string(),
            listener_summary:
                "listening for Linux netlink changes via `ip monitor`; also verifying with reconnect probes"
                    .to_string(),
        }
    }
    #[cfg(target_os = "macos")]
    {
        NetworkWaitPlan {
            reason: "stream interrupted by a likely network disconnect".to_string(),
            listener_summary:
                "listening for macOS route/interface changes via `route -n monitor`; also verifying with reconnect probes"
                    .to_string(),
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        NetworkWaitPlan {
            reason: "stream interrupted by a likely network disconnect".to_string(),
            listener_summary: "waiting with lightweight reconnect probes".to_string(),
        }
    }
}

pub const WAITING_FOR_NETWORK_PHASE_PREFIX: &str = "waiting for network";

pub fn waiting_for_network_connection_phase(listener_summary: &str) -> String {
    format!("{WAITING_FOR_NETWORK_PHASE_PREFIX}: {listener_summary}")
}

pub fn parse_waiting_for_network_connection_phase(phase: &str) -> Option<String> {
    phase
        .strip_prefix(&format!("{WAITING_FOR_NETWORK_PHASE_PREFIX}: "))
        .map(|listener| listener.to_string())
}

pub async fn wait_for_connectivity_restoration() {
    wait_until_probably_online().await;
}

pub async fn wait_until_probably_online() {
    let mut delay = Duration::from_secs(1);
    loop {
        if probe_connectivity().await {
            return;
        }
        wait_for_platform_change_or_delay(delay).await;
        delay = (delay * 2).min(Duration::from_secs(30));
    }
}

pub async fn is_probably_online() -> bool {
    probe_connectivity().await
}

/// Whether the failing provider's host is reachable.
///
/// A provider-only outage (DNS/TLS for one endpoint) leaves gstatic reachable,
/// so probing the generic host alone sends the next resend straight back into
/// the same failure and spends the bounded retry budget. `provider_host` comes
/// from the `endpoint:` line of the error the daemon sent; when it is absent
/// this falls back to the generic connectivity check.
pub async fn is_provider_reachable(provider_host: Option<&str>) -> bool {
    match provider_host {
        // The provider host is the endpoint that actually has to accept the
        // resend. Gating it on the generic gstatic probe turned a reachable
        // provider into a permanent "offline" loop when only the generic
        // probe host was slow or routed elsewhere.
        Some(host) if !host.is_empty() => probe_host(host).await,
        _ => probe_connectivity().await,
    }
}

async fn probe_connectivity() -> bool {
    probe_host_url("https://www.gstatic.com/generate_204").await
}

async fn probe_host(host: &str) -> bool {
    probe_host_url(&format!("https://{host}")).await
}

async fn probe_host_url(url: &str) -> bool {
    let client = jcode_provider_core::shared_http_client();
    let request = client.head(url).timeout(Duration::from_secs(5));
    // Any HTTP response means DNS, TCP and TLS succeeded. A 401/403/404 from a
    // provider root is expected without credentials and still means reachable.
    matches!(request.send().await, Ok(_))
}

async fn wait_for_platform_change_or_delay(delay: Duration) {
    #[cfg(target_os = "linux")]
    {
        if command_exists("ip").await {
            let fut = wait_for_command_output("ip", &["monitor", "link", "address", "route"]);
            let _ = timeout(delay, fut).await;
            return;
        }
    }
    #[cfg(target_os = "macos")]
    {
        if command_exists("route").await {
            let fut = wait_for_command_output("route", &["-n", "monitor"]);
            let _ = timeout(delay, fut).await;
            return;
        }
    }
    sleep(delay).await;
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
async fn command_exists(command: &str) -> bool {
    Command::new("sh")
        .arg("-c")
        .arg(format!(
            "command -v {} >/dev/null 2>&1",
            shell_escape(command)
        ))
        .status()
        .await
        .map(|status| status.success())
        .unwrap_or(false)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn shell_escape(value: &str) -> String {
    value.replace('\'', "'\\''")
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
async fn wait_for_command_output(command: &str, args: &[&str]) {
    let mut command_builder = Command::new(command);
    command_builder
        .args(args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let mut child = match command_builder.spawn() {
        Ok(child) => child,
        Err(_) => return,
    };
    if let Some(mut stdout) = child.stdout.take() {
        use tokio::io::AsyncReadExt;
        let mut buf = [0u8; 1];
        let _ = stdout.read(&mut buf).await;
    }
    let _ = child.kill().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_the_failing_provider_host_from_an_endpoint_line() {
        let error = "Failed to send OpenAI-compatible chat request\n  endpoint: https://api.groq.com/openai/v1/chat/completions\n  model: llama-3.1-8b-instant\n  auth: GROQ_API_KEY";
        assert_eq!(provider_probe_host(error).as_deref(), Some("api.groq.com"));

        let with_port_and_creds =
            "endpoint: http://user:pass@localhost:11434/v1/chat/completions";
        assert_eq!(
            provider_probe_host(with_port_and_creds).as_deref(),
            Some("localhost")
        );
        assert_eq!(provider_probe_host("no endpoint here"), None);
    }

    #[test]
    fn probe_backoff_escalates_without_growing_the_retry_budget() {
        assert_eq!(probe_backoff_secs(0), 5);
        assert_eq!(probe_backoff_secs(1), 10);
        assert_eq!(probe_backoff_secs(2), 20);
        assert_eq!(probe_backoff_secs(3), 30);
        assert_eq!(probe_backoff_secs(9), 30);
    }

    #[test]
    fn classifies_common_network_errors() {
        assert!(classify_message("connection reset by peer").is_some());
        assert!(classify_message("temporary failure in name resolution").is_some());
        assert!(classify_message("network is unreachable").is_some());
        assert!(classify_message("401 unauthorized").is_none());
    }

    /// Real error strings harvested from ~/.jcode/logs. Every wifi-outage
    /// shape observed in the wild must classify as a network interruption so
    /// the wait-for-network path engages instead of failing the turn.
    #[test]
    fn classifies_real_world_outage_errors() {
        let real_errors = [
            // DNS failure: wifi down when a new request starts, or link up
            // before DHCP delivers DNS servers.
            "Failed to send request to Anthropic API: error sending request for url \
             (https://api.anthropic.com/v1/messages): client error (Connect): dns error: \
             failed to lookup address information: Name or service not known",
            "error sending request for url (https://models.dev/api.json): client error \
             (Connect): dns error: failed to lookup address information: Temporary failure \
             in name resolution",
            // Stale pooled HTTP/2 connection dying after an outage.
            "Failed to send request to Anthropic API: error sending request for url \
             (https://api.anthropic.com/v1/messages): client error (SendRequest): \
             http2 error: keep-alive timed out: operation timed out",
            // Wi-Fi roam between access points mid-request.
            "Failed to send request to Anthropic API: error sending request for url \
             (https://api.anthropic.com/v1/messages?beta=true): client error (SendRequest): \
             http2 error: stream error received: unspecific protocol error detected",
            // rustls abrupt-close shape (docs URL spells "unexpected-eof" so
            // the plain "unexpected eof" marker never matched it).
            "error sending request for url (https://generativelanguage.googleapis.com/v1beta/models): \
             client error (SendRequest): connection error: peer closed connection without \
             sending TLS close_notify: https://docs.rs/rustls/latest/rustls/manual/_03_howto/index.html#unexpected-eof",
            // Connect-phase timeout.
            "error sending request for url (https://html.duckduckgo.com/html/): \
             client error (Connect): operation timed out",
            // Connection-level timeout on an established connection.
            "error sending request for url (https://dblp.org/search/author/api): \
             client error (SendRequest): connection error: timed out",
            // TLS handshake dying mid-outage.
            "error sending request for url (https://generativelanguage.googleapis.com/v1beta/models): \
             client error (Connect): tls handshake eof",
            // Body cut off mid-stream.
            "error decoding response body: request or response body error: operation timed out",
            // Upstream stall shapes observed on this host. They carried no
            // timeout/reset wording, so the turn ended with no retry and no
            // network wait until the user poked it.
            "upstream idle for 60000ms without data",
            "Stream read timeout: no data received for 180 seconds",
            // Decode side losing its prefill instance mid request (session_tigress).
            "KVTransferError(bootstrap_room=3147489392983313834, \
             remote_endpoint=10.254.147.145:8998): Losing connection with prefill instance",
        ];
        for error in real_errors {
            assert!(
                classify_message(error).is_some(),
                "should classify as network interruption: {error}"
            );
        }
    }

    /// Deterministic failures must NOT trigger the wait-for-network path,
    /// otherwise a bad API key or exhausted quota would hang forever waiting
    /// for connectivity that is already fine.
    #[test]
    fn does_not_classify_deterministic_failures() {
        let deterministic = [
            "401 unauthorized",
            "403 forbidden: permission_denied",
            "invalid x-api-key",
            "404 not_found_error: model: claude-fable-5",
            "insufficient_quota: your credit balance is too low",
            "400 bad request: context length exceeded",
            "content_policy_violation",
        ];
        for error in deterministic {
            assert!(
                classify_message(error).is_none(),
                "should NOT classify as network interruption: {error}"
            );
        }
    }
}
