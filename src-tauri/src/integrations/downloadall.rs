use crate::domain::Result;
use serde_json::{json, Value};
use std::time::Duration;

fn resolution(value: &Value) -> Result<(String, String)> {
    if value["ok"] == false || value["success"] == false || value["status"] == "error" {
        return Err("DownloadAll could not resolve this video; retry later".into());
    }
    let data = value.get("data").unwrap_or(value);
    let url = data
        .get("downloadUrl")
        .or_else(|| data.get("url"))
        .and_then(Value::as_str)
        .ok_or("DownloadAll did not return a direct download URL")?;
    let parsed = if url.starts_with("/api/download/") {
        url::Url::parse("https://www.downloadall.app").and_then(|base| base.join(url))
    } else {
        url::Url::parse(url)
    }
    .map_err(|_| "Invalid DownloadAll media URL")?;
    if parsed.scheme() != "https" || !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("DownloadAll media URL must use HTTPS".into());
    }
    let name = data
        .get("filename")
        .or_else(|| data.get("fileName"))
        .and_then(Value::as_str)
        .unwrap_or("");
    Ok((parsed.into(), name.into()))
}
pub(crate) fn client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .user_agent("OrlofskyPublisher/0.1")
        .connect_timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::limited(5))
        .https_only(true)
        .build()
        .map_err(|_| "Cannot initialize Shorts source resolver".into())
}
pub(crate) async fn resolve(client: &reqwest::Client, id: &str) -> Result<(String, String)> {
    let value: Value = super::response(client.post("https://www.downloadall.app/api/analyze")
        .json(&json!({"url":format!("https://www.youtube.com/shorts/{}",id),"videoQuality":"720","downloadMode":"auto","audioFormat":"mp3"}))
        .timeout(Duration::from_secs(90)).send().await).await.map_err(|e| e.message)?
        .json().await.map_err(|_| "Invalid DownloadAll resolution response")?;
    resolution(&value)
}
pub(crate) async fn resolve_logged(
    client: &reqwest::Client,
    db: &crate::storage::Database,
    id: &str,
) -> Result<(String, String)> {
    db.record_shorts(
        Some(id),
        "download_resolution_started",
        json!({"provider":"DownloadAll","quality":"720"}),
    );
    let started = tokio::time::Instant::now();
    let result = resolve(client, id).await;
    // Signed media links and raw resolver responses must never be persisted.
    let host = result
        .as_ref()
        .ok()
        .and_then(|(url, _)| url::Url::parse(url).ok())
        .and_then(|u| u.host_str().map(str::to_owned));
    db.record_shorts(Some(id), "download_resolution_finished", json!({"success":result.is_ok(),"mediaHost":host,"hasFilename":result.as_ref().ok().map(|(_,name)| !name.is_empty()),"durationMs":started.elapsed().as_millis() as u64,"error":result.as_ref().err()}));
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_tunnel_urls_and_rejects_unsafe_sources() {
        let (url, name) = resolution(
            &json!({"ok":true,"url":"/api/download/stream?u=fixture","filename":"Short.mp4"}),
        )
        .unwrap();
        assert_eq!(
            url,
            "https://www.downloadall.app/api/download/stream?u=fixture"
        );
        assert_eq!(name, "Short.mp4");
        for url in [
            "//evil.example/file",
            "http://example.com/file",
            "file:///tmp/file",
            "/other",
            "https://user:pass@example.com/file",
        ] {
            assert!(resolution(&json!({"url":url})).is_err());
        }
        assert!(resolution(&json!({"ok": false})).is_err());
    }
}
