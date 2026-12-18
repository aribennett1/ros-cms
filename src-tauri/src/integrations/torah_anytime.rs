use crate::{auth::CredentialStore, domain::Result};
use base64::Engine;
use chrono::Utc;
use reqwest::{Client, Response, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};

const API: &str = "https://api.torahanytime.com";
const TOKEN_SLOT: &str = "torah-token";

// No Debug implementation: credentials, tokens, and provider responses must not be logged.
#[derive(Serialize, Deserialize)]
struct SavedToken {
    token: String,
    expires_at: Option<i64>,
}
impl SavedToken {
    fn fresh(&self) -> bool {
        valid_token(&self.token)
            && self
                .expires_at
                .is_none_or(|expiry| expiry > Utc::now().timestamp() + 30)
    }
}

pub struct TorahAnytime {
    http: Client,
    vault: Arc<dyn CredentialStore>,
    refresh: tokio::sync::Mutex<()>,
    api: String,
}
impl TorahAnytime {
    pub fn new(http: Client, vault: Arc<dyn CredentialStore>) -> Self {
        Self {
            http,
            vault,
            refresh: tokio::sync::Mutex::new(()),
            api: API.into(),
        }
    }

    pub async fn save_credential(&self, name: &str, value: &str) -> Result<()> {
        if !["torah-email", "torah-password", TOKEN_SLOT].contains(&name) {
            return Err("Unknown Torah Anytime credential".into());
        }
        // Serialize editing with login so an old login cannot restore a token for old credentials.
        let _guard = self.refresh.lock().await;
        self.vault.write(TOKEN_SLOT, "")?;
        if name == TOKEN_SLOT {
            if !value.is_empty() {
                return Err(
                    "Torah Anytime tokens are obtained through login, not entered manually.".into(),
                );
            }
            return Ok(());
        }
        self.vault.write(name, value)
    }

    pub(super) async fn bearer(&self, rejected: Option<&str>) -> Result<String> {
        let _guard = self.refresh.lock().await;
        if let Some(raw) = self.vault.read(TOKEN_SLOT)? {
            if let Ok(saved) = serde_json::from_str::<SavedToken>(&raw) {
                if saved.fresh() && rejected != Some(saved.token.as_str()) {
                    return Ok(saved.token);
                }
            }
        }
        // Discard an expired/rejected token before attempting another login.
        self.vault.write(TOKEN_SLOT, "")?;
        let email = self
            .vault
            .read("torah-email")?
            .filter(|s| !s.trim().is_empty())
            .ok_or("Save your Torah Anytime username (email) in Settings first.")?;
        let password = self
            .vault
            .read("torah-password")?
            .filter(|s| !s.is_empty())
            .ok_or("Save your Torah Anytime password in Settings first.")?;
        let response = self.http.post(format!("{}/login", self.api))
            .timeout(Duration::from_secs(30))
            .json(&json!({"email":email.trim(),"password":password,"base_url":"https://torahanytime.com"}))
            .send().await.map_err(|_| "Torah Anytime login could not reach the server. Check your connection and retry.")?;
        let response = checked(response, true)?;
        let data: Value = response.json().await.map_err(|_| {
            "Torah Anytime login returned an unreadable response. No token was saved."
        })?;
        let token = data
            .get("token")
            .and_then(Value::as_str)
            .filter(|v| valid_token(v))
            .ok_or(
                "Torah Anytime login did not return a valid bearer token. No token was saved.",
            )?;
        let saved = SavedToken {
            token: token.into(),
            expires_at: jwt_expiry(token),
        };
        if !saved.fresh() {
            return Err(
                "Torah Anytime returned an expired token. Check this Mac's clock and try again."
                    .into(),
            );
        }
        self.vault.write(
            TOKEN_SLOT,
            &serde_json::to_string(&saved)
                .map_err(|_| "Cannot save Torah Anytime authorization.")?,
        )?;
        Ok(saved.token)
    }

    pub(super) async fn read_api(
        &self,
        path: &str,
    ) -> std::result::Result<Value, crate::jobs::Failure> {
        self.read_api_with_status(path)
            .await
            .map(|(value, _)| value)
    }
    pub(super) async fn read_api_with_status(
        &self,
        path: &str,
    ) -> std::result::Result<(Value, u16), crate::jobs::Failure> {
        use crate::jobs::Failure;
        let token = self.bearer(None).await?;
        let send = |token: String| {
            self.http
                .get(format!("{}{path}", self.api))
                .timeout(Duration::from_secs(30))
                .bearer_auth(token)
                .header("Accept", "application/json")
                .send()
        };
        let mut response = send(token.clone()).await.map_err(|_| {
            Failure::transient("Torah Anytime read failed. Check connectivity and retry.")
        })?;
        if response.status() == StatusCode::UNAUTHORIZED {
            drop(response);
            let renewed = self.bearer(Some(&token)).await?;
            response = send(renewed.clone()).await.map_err(|_| {
                Failure::transient("Torah Anytime read failed. Check connectivity and retry.")
            })?;
            if response.status() == StatusCode::UNAUTHORIZED {
                let _guard = self.refresh.lock().await;
                if let Some(raw) = self.vault.read(TOKEN_SLOT)? {
                    if serde_json::from_str::<SavedToken>(&raw)
                        .ok()
                        .is_some_and(|s| s.token == renewed)
                    {
                        self.vault.write(TOKEN_SLOT, "")?;
                    }
                }
                return Err(Failure::permanent(format!("{}: Torah Anytime rejected the renewed token. Verify the account and upload permissions before retrying.", api_context("GET", path, StatusCode::UNAUTHORIZED))));
            }
        }
        let status = response.status();
        if status.as_u16() == 429 || status.is_server_error() {
            return Err(Failure::transient(format!(
                "{}: Try again later.",
                api_context("GET", path, status)
            )));
        }
        checked_api(response, "GET", path)
            .await?
            .json()
            .await
            .map(|value| (value, status.as_u16()))
            .map_err(|_| Failure::permanent("Torah Anytime returned an unreadable response."))
    }
    pub(super) async fn post_api(
        &self,
        path: &str,
        payload: &Value,
        token: &str,
    ) -> std::result::Result<Response, crate::jobs::Failure> {
        use crate::jobs::Failure;
        let response=self.http.post(format!("{}{path}",self.api)).timeout(Duration::from_secs(60)).bearer_auth(token).header("Accept","application/json").json(payload).send().await.map_err(|_|Failure::uncertain("Torah Anytime write result is uncertain. Review the remote resource before any retry."))?;
        if response.status().is_server_error() || response.status() == StatusCode::REQUEST_TIMEOUT {
            return Err(Failure::uncertain(format!(
                "{}: The write result is uncertain. Review the remote resource before any retry.",
                api_context("POST", path, response.status())
            )));
        }
        checked_api(response, "POST", path).await
    }
    pub async fn test_connection(&self) -> Result<String> {
        let data = self
            .read_api("/uploads")
            .await
            .map_err(|error| error.message)?;
        if !data.is_array() {
            return Err(
                "Torah Anytime responded, but its uploads response was not the expected format."
                    .into(),
            );
        }
        Ok(
            "Torah Anytime login and read-only upload access verified. No lecture was submitted."
                .into(),
        )
    }
}

fn api_context(method: &str, path: &str, status: StatusCode) -> String {
    format!(
        "Torah Anytime {method} {} failed (HTTP {})",
        path.split('?').next().unwrap_or(path),
        status.as_u16()
    )
}

async fn checked_api(
    response: Response,
    method: &str,
    path: &str,
) -> std::result::Result<Response, crate::jobs::Failure> {
    use crate::jobs::Failure;
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    // Only selected validation field names are exposed, never provider messages or values.
    let body = response.json::<Value>().await.ok();
    let fields: Vec<_> = [
        "name",
        "url",
        "uploader_version",
        "user_agent",
        "title",
        "desc",
        "speaker",
        "category",
        "schedule_publish",
        "date_recorded",
    ]
    .into_iter()
    .filter(|field| {
        body.as_ref()
            .is_some_and(|b| b["errors"].get(*field).is_some())
    })
    .collect();
    let hint = match status.as_u16() {
        400 | 422 => "The API rejected the request data.",
        404 if path.starts_with("/uploads/") => "The saved upload was not found. Review the remote upload; another import will not be created automatically.",
        404 => "The requested API resource was not found.",
        401 => "Authorization expired. Test the connection to sign in again.",
        403 => "The account lacks the permissions required for this request.",
        _ => "The API rejected this request.",
    };
    let validation = if fields.is_empty() {
        String::new()
    } else {
        format!(" Invalid fields: {}.", fields.join(", "))
    };
    Err(Failure::permanent(format!(
        "{}: {hint}{validation}",
        api_context(method, path, status)
    )))
}

fn checked(response: Response, login: bool) -> Result<Response> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    // Deliberately do not include response bodies, URLs, or reqwest errors in user-visible errors.
    let message = match status.as_u16() {
        400 | 401 | 422 if login => {
            "Torah Anytime rejected the login. Check the username (email) and password."
        }
        401 => "Torah Anytime authorization expired. Test the connection again to sign in.",
        403 => "Torah Anytime denied access. Check the account's speaker/upload permissions.",
        429 => "Torah Anytime rate-limited the request. Wait before testing again.",
        500..=599 => "Torah Anytime is temporarily unavailable. Try again later.",
        _ => "Torah Anytime rejected the request. Verify account access and try again.",
    };
    Err(if login {
        format!("{}: {message}", api_context("POST", "/login", status))
    } else {
        message.into()
    })
}
fn valid_token(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|b| (0x21..=0x7e).contains(&b))
}
fn jwt_expiry(token: &str) -> Option<i64> {
    // exp is only a hint for renewal. This does not verify the JWT; the remote API verifies it.
    let mut parts = token.split('.');
    parts.next()?;
    let payload = parts.next()?;
    if parts.next().is_none() || parts.next().is_some() {
        return None;
    }
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload)
        .ok()?;
    serde_json::from_slice::<Value>(&bytes)
        .ok()?
        .get("exp")?
        .as_i64()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::{collections::HashMap, sync::Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[derive(Default)]
    pub(crate) struct MemoryVault(Mutex<HashMap<String, String>>);
    impl CredentialStore for MemoryVault {
        fn read(&self, name: &str) -> Result<Option<String>> {
            Ok(self.0.lock().unwrap().get(name).cloned())
        }
        fn write(&self, name: &str, value: &str) -> Result<()> {
            let mut values = self.0.lock().unwrap();
            if value.is_empty() {
                values.remove(name);
            } else {
                values.insert(name.into(), value.into());
            }
            Ok(())
        }
    }
    pub(crate) struct Reply {
        pub(crate) method: &'static str,
        pub(crate) path: String,
        pub(crate) status: u16,
        pub(crate) body: String,
        pub(crate) bearer: Option<&'static str>,
        pub(crate) expected: Option<Value>,
    }
    pub(crate) fn login(body: &'static str) -> Reply {
        Reply {
            method: "POST",
            path: "/login".into(),
            status: 200,
            body: body.into(),
            bearer: None,
            expected: None,
        }
    }
    fn uploads(status: u16, bearer: &'static str) -> Reply {
        Reply {
            method: "GET",
            path: "/uploads".into(),
            status,
            body: "[]".into(),
            bearer: Some(bearer),
            expected: None,
        }
    }
    pub(crate) async fn fixture(
        replies: Vec<Reply>,
    ) -> (
        Arc<TorahAnytime>,
        Arc<MemoryVault>,
        tokio::task::JoinHandle<()>,
    ) {
        let (api, server) = http_fixture(replies).await;
        let vault = Arc::new(MemoryVault::default());
        vault
            .write("torah-email", "fixture@example.invalid")
            .unwrap();
        vault.write("torah-password", "fixture-password").unwrap();
        let mut adapter = TorahAnytime::new(
            Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap(),
            vault.clone(),
        );
        adapter.api = api;
        (Arc::new(adapter), vault, server)
    }
    pub(crate) async fn http_fixture(replies: Vec<Reply>) -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            for reply in replies {
                let (mut socket, _) =
                    tokio::time::timeout(Duration::from_secs(5), listener.accept())
                        .await
                        .unwrap()
                        .unwrap();
                let mut request = Vec::new();
                let mut buffer = [0_u8; 4096];
                let (header_end, length) = loop {
                    let count = socket.read(&mut buffer).await.unwrap();
                    assert!(count > 0);
                    request.extend_from_slice(&buffer[..count]);
                    if let Some(pos) = request.windows(4).position(|v| v == b"\r\n\r\n") {
                        let header = String::from_utf8_lossy(&request[..pos]).to_lowercase();
                        let length = header
                            .lines()
                            .find_map(|line| line.strip_prefix("content-length:"))
                            .and_then(|s| s.trim().parse::<usize>().ok())
                            .unwrap_or(0);
                        break (pos + 4, length);
                    }
                };
                while request.len() < header_end + length {
                    let count = socket.read(&mut buffer).await.unwrap();
                    assert!(count > 0);
                    request.extend_from_slice(&buffer[..count]);
                }
                let head = String::from_utf8_lossy(&request[..header_end]);
                assert!(head.starts_with(&format!("{} {} HTTP/1.1", reply.method, reply.path)));
                if let Some(bearer) = reply.bearer {
                    assert!(head
                        .to_lowercase()
                        .contains(&format!("authorization: bearer {bearer}")));
                }
                if reply.method == "DELETE" {
                    assert_eq!(length, 0, "DELETE must have an empty body");
                }
                if let Some(expected) = reply.expected {
                    let payload: Value =
                        serde_json::from_slice(&request[header_end..header_end + length]).unwrap();
                    for (key, value) in expected.as_object().unwrap() {
                        assert_eq!(&payload[key], value, "Unexpected payload field: {key}");
                    }
                }
                if reply.path == "/login" {
                    let payload: Value =
                        serde_json::from_slice(&request[header_end..header_end + length]).unwrap();
                    assert_eq!(
                        payload,
                        json!({"email":"fixture@example.invalid","password":"fixture-password","base_url":"https://torahanytime.com"})
                    );
                }
                socket.write_all(format!("HTTP/1.1 {} Test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",reply.status,reply.body.len(),reply.body).as_bytes()).await.unwrap();
            }
        });
        (api, server)
    }
    #[tokio::test]
    async fn api_rejections_identify_request_status_and_validation_fields_without_values() {
        for (method, path, status, body, expected) in [
            (
                "GET",
                "/uploads",
                400,
                r#"{"message":"private-provider-body"}"#,
                "request data",
            ),
            (
                "GET",
                "/uploads/missing-id",
                404,
                r#"{}"#,
                "upload was not found",
            ),
            (
                "POST",
                "/uploads/url-fetch",
                422,
                r#"{"errors":{"url":["private-provider-body"]},"token":"private-token"}"#,
                "Invalid fields: url",
            ),
        ] {
            let (client, _, server) = fixture(vec![
                login(r#"{"token":"fixture-token"}"#),
                Reply {
                    method,
                    path: path.into(),
                    status,
                    body: body.into(),
                    bearer: Some("fixture-token"),
                    expected: None,
                },
            ])
            .await;
            let error = if method == "GET" {
                client.read_api(path).await.unwrap_err()
            } else {
                let token = client.bearer(None).await.unwrap();
                match client.post_api(path, &json!({}), &token).await {
                    Err(error) => error,
                    Ok(_) => panic!("Expected a rejected request"),
                }
            };
            assert!(error.message.contains(&format!("{method} {path}")));
            assert!(error.message.contains(&format!("HTTP {status}")));
            assert!(error.message.contains(expected));
            assert!(!error.message.contains("private-provider-body"));
            assert!(!error.message.contains("private-token"));
            assert!(!error.message.contains("fixture-token"));
            server.await.unwrap();
        }
    }

    #[tokio::test]
    async fn login_uses_script_contract_and_reuses_securely_saved_token() {
        let (client, vault, server) = fixture(vec![
            login(r#"{"token":"fixture-token"}"#),
            uploads(200, "fixture-token"),
            uploads(200, "fixture-token"),
        ])
        .await;
        let message = client.test_connection().await.unwrap();
        assert!(!message.contains("fixture-token"));
        client.test_connection().await.unwrap();
        assert!(vault.read(TOKEN_SLOT).unwrap().is_some());
        server.await.unwrap();
    }
    #[tokio::test]
    async fn unauthorized_read_renews_once() {
        let (client, _, server) = fixture(vec![
            login(r#"{"token":"old"}"#),
            uploads(401, "old"),
            login(r#"{"token":"new"}"#),
            uploads(200, "new"),
        ])
        .await;
        client.test_connection().await.unwrap();
        server.await.unwrap();
    }
    #[tokio::test]
    async fn rejected_renewal_stops_and_removes_token() {
        let (client, vault, server) = fixture(vec![
            login(r#"{"token":"old"}"#),
            uploads(401, "old"),
            login(r#"{"token":"new"}"#),
            uploads(401, "new"),
        ])
        .await;
        assert!(client
            .test_connection()
            .await
            .unwrap_err()
            .contains("rejected the renewed token"));
        assert!(vault.read(TOKEN_SLOT).unwrap().is_none());
        server.await.unwrap();
    }
    #[tokio::test]
    async fn forbidden_is_a_permission_error_not_a_refresh_loop() {
        let (client, _, server) = fixture(vec![
            login(r#"{"token":"fixture-token"}"#),
            uploads(403, "fixture-token"),
        ])
        .await;
        assert!(client
            .test_connection()
            .await
            .unwrap_err()
            .contains("permissions"));
        server.await.unwrap();
    }
    #[tokio::test]
    async fn changing_password_invalidates_previous_session() {
        let (client, vault, server) = fixture(vec![
            login(r#"{"token":"fixture-token"}"#),
            uploads(200, "fixture-token"),
        ])
        .await;
        client.test_connection().await.unwrap();
        client
            .save_credential("torah-password", "replacement")
            .await
            .unwrap();
        assert!(vault.read(TOKEN_SLOT).unwrap().is_none());
        assert_eq!(
            vault.read("torah-password").unwrap().unwrap(),
            "replacement"
        );
        server.await.unwrap();
    }
    #[tokio::test]
    async fn failed_login_does_not_leak_provider_body_or_save_token() {
        let reply = Reply {
            method: "POST",
            path: "/login".into(),
            status: 401,
            body: r#"{"password":"echoed-private-data"}"#.into(),
            bearer: None,
            expected: None,
        };
        let (client, vault, server) = fixture(vec![reply]).await;
        let error = client.test_connection().await.unwrap_err();
        assert!(!error.contains("echoed-private-data"));
        assert!(vault.read(TOKEN_SLOT).unwrap().is_none());
        server.await.unwrap();
    }
    #[tokio::test]
    async fn login_without_token_is_not_success() {
        let (client, vault, server) = fixture(vec![login(r#"{"message":"ok"}"#)]).await;
        assert!(client
            .test_connection()
            .await
            .unwrap_err()
            .contains("valid bearer token"));
        assert!(vault.read(TOKEN_SLOT).unwrap().is_none());
        server.await.unwrap();
    }
    #[test]
    fn jwt_expiration_is_only_a_renewal_hint() {
        let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(br#"{"exp":1}"#);
        let value = format!("header.{payload}.signature");
        assert_eq!(jwt_expiry(&value), Some(1));
        assert!(!SavedToken {
            token: value,
            expires_at: Some(1)
        }
        .fresh());
        assert_eq!(jwt_expiry("opaque-token"), None);
        assert!(!valid_token("token\r\nInjected: value"));
    }
    #[tokio::test]
    async fn concurrent_checks_share_one_login() {
        let (client, _, server) = fixture(vec![
            login(r#"{"token":"shared"}"#),
            uploads(200, "shared"),
            uploads(200, "shared"),
        ])
        .await;
        let (a, b) = tokio::join!(client.test_connection(), client.test_connection());
        a.unwrap();
        b.unwrap();
        server.await.unwrap();
    }
}
