// reference: https://github.com/TerrifiedBug/omp-nous-portal-provider (extensions/nous-portal/auth.ts)
// reference: tests mirror the loopback stub pattern in `auth/muse_tests.rs`.

use super::*;
use base64::Engine as _;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

struct StubServer {
    base_url: String,
    requests: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    handle: tokio::task::JoinHandle<()>,
}

impl StubServer {
    fn shutdown(self) {
        self.handle.abort();
        let _ = &self.base_url;
        let _ = &self.requests;
    }
}

async fn read_http_request(stream: &mut tokio::net::TcpStream) -> String {
    let mut reader = BufReader::new(stream);
    let mut content_length = 0usize;
    let mut head = String::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        let trimmed = line.trim();
        head.push_str(&line);
        if trimmed.is_empty() {
            break;
        }
        if let Some((key, value)) = trimmed.split_once(':')
            && key.trim().eq_ignore_ascii_case("content-length")
        {
            content_length = value.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0u8; content_length];
    if content_length > 0 {
        reader.read_exact(&mut body).await.unwrap();
    }
    head.push_str(&String::from_utf8_lossy(&body));
    head
}

async fn start_stub(responses: Vec<(u16, String)>) -> StubServer {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured = requests.clone();
    let handle = tokio::spawn(async move {
        for (status, body) in responses {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            let request = read_http_request(&mut stream).await;
            captured.lock().unwrap().push(request);
            let response = format!(
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes()).await;
        }
    });
    StubServer {
        base_url,
        requests,
        handle,
    }
}

fn jwt(scope: Option<&str>, expires_in_secs: i64) -> String {
    let exp = chrono::Utc::now().timestamp() + expires_in_secs;
    let payload = match scope {
        Some(scope) => serde_json::json!({"exp": exp, "scope": scope}),
        None => serde_json::json!({"exp": exp}),
    };
    let encoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(serde_json::to_vec(&payload).unwrap());
    format!("header.{encoded}.signature")
}

fn device_json() -> String {
    serde_json::json!({
        "device_code": "dc-test",
        "user_code": "ABCD-1234",
        "verification_uri": "https://portal.nousresearch.com/manage-subscription",
        "verification_uri_complete": "https://portal.nousresearch.com/manage-subscription?user_code=ABCD-1234",
        "expires_in": 600,
        "interval": 5,
    })
    .to_string()
}

fn token_json(access: &str, refresh: &str) -> String {
    serde_json::json!({
        "access_token": access,
        "refresh_token": refresh,
        "expires_in": 3600,
        "token_type": "Bearer",
        "scope": SCOPE,
    })
    .to_string()
}

#[tokio::test]
async fn device_flow_saves_credentials_then_refreshes_and_sends_refresh_header() {
    let _sandbox = crate::auth::test_sandbox::AuthTestSandbox::new().expect("sandbox");
    let approved_access = jwt(Some(SCOPE), 3600);
    let refreshed_access = jwt(Some(SCOPE), 3600);
    let server = start_stub(vec![
        (200, device_json()),
        (
            400,
            serde_json::json!({"error": "authorization_pending"}).to_string(),
        ),
        (200, token_json(&approved_access, "rt-1")),
        (200, token_json(&refreshed_access, "rt-2")),
    ])
    .await;
    let _endpoints = set_test_endpoints(&server.base_url, &server.base_url);
    let client = http_client().expect("client");

    let challenge = begin_login(&client).await.expect("challenge");
    assert_eq!(challenge.user_code, "ABCD-1234");
    assert_eq!(challenge.interval, 5);

    assert!(matches!(
        poll_login(&client, &challenge).await.expect("poll"),
        PollOutcome::Pending
    ));
    let PollOutcome::Approved(credentials) = poll_login(&client, &challenge).await.expect("poll")
    else {
        panic!("expected approval");
    };
    assert_eq!(credentials.access_token, approved_access);
    assert_eq!(credentials.refresh_token, "rt-1");
    save_credentials(&credentials).expect("save");

    // Force expiry, then refresh through the stub.
    let mut expired = load_credentials().expect("load");
    expired.expires_at_ms = chrono::Utc::now().timestamp_millis() - 1;
    save_credentials(&expired).expect("save expired");

    let refreshed = refresh_if_needed(&client).await.expect("refresh");
    assert_eq!(refreshed.access_token, refreshed_access);
    assert_eq!(refreshed.refresh_token, "rt-2");

    {
        let requests = server.requests.lock().unwrap();
        assert!(
            requests
                .last()
                .expect("refresh request")
                .to_ascii_lowercase()
                .contains("x-nous-refresh-token: rt-1"),
            "refresh must carry the stored refresh token header"
        );
    }
    server.shutdown();
}

#[test]
fn token_without_inference_scope_is_rejected() {
    let err = credentials_from_token(TokenResponse {
        access_token: Some(jwt(None, 3600)),
        refresh_token: Some("rt-1".to_string()),
        expires_in: Some(3600),
        token_type: Some("Bearer".to_string()),
        scope: None,
        error: None,
        error_description: None,
    })
    .expect_err("missing scope must fail");
    assert!(err.to_string().contains(SCOPE), "{err}");
}

#[test]
fn debug_redacts_tokens_and_freshness_uses_safety_window() {
    let credentials = NousCredentials {
        access_token: "access-secret".to_string(),
        refresh_token: "refresh-secret".to_string(),
        expires_at_ms: 1_000_000,
        token_type: "Bearer".to_string(),
        scope: SCOPE.to_string(),
    };
    let rendered = format!("{credentials:?}");
    assert!(!rendered.contains("access-secret"));
    assert!(!rendered.contains("refresh-secret"));
    assert!(credentials_are_fresh(
        &credentials,
        1_000_000 - REFRESH_WINDOW_MS - 1
    ));
    assert!(!credentials_are_fresh(
        &credentials,
        1_000_000 - REFRESH_WINDOW_MS
    ));
}
