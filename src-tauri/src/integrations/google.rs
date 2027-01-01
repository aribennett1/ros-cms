use crate::{
    auth,
    domain::*,
    jobs::{Failure, Job},
    AppState,
};
use base64::Engine;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use tauri::Emitter;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
type Outcome<T> = std::result::Result<T, Failure>;
#[derive(Serialize, Deserialize)]
struct Tokens {
    access_token: String,
    refresh_token: String,
    expires_at: i64,
}
pub async fn connect(state: &AppState, account: &str) -> Result<String> {
    if !["youtube", "drive"].contains(&account) {
        return Err("Unknown Google connection".into());
    }
    let settings = state.db.settings()?;
    if settings.google_client_id.trim().is_empty() {
        return Err("Save a Desktop OAuth client ID first".into());
    }
    let listener = tokio::net::TcpListener::bind("localhost:0")
        .await
        .map_err(|_| "Cannot open OAuth loopback callback")?;
    let address = listener
        .local_addr()
        .map_err(|_| "Cannot read OAuth callback address")?;
    if !address.ip().is_loopback() {
        return Err("OAuth callback must bind to a loopback address".into());
    }
    let port = address.port();
    let redirect = format!("http://localhost:{port}/oauth");
    let verifier = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(Sha256::digest(verifier.as_bytes()));
    let csrf = uuid::Uuid::new_v4().to_string();
    let scope = if account == "youtube" {
        "https://www.googleapis.com/auth/youtube.force-ssl"
    } else {
        "https://www.googleapis.com/auth/drive.file"
    };
    let mut url = url::Url::parse("https://accounts.google.com/o/oauth2/v2/auth")
        .map_err(|_| "Invalid OAuth URL")?;
    url.query_pairs_mut().extend_pairs([
        ("client_id", settings.google_client_id.as_str()),
        ("redirect_uri", redirect.as_str()),
        ("response_type", "code"),
        ("scope", scope),
        ("state", csrf.as_str()),
        ("code_challenge", challenge.as_str()),
        ("code_challenge_method", "S256"),
        ("access_type", "offline"),
        ("prompt", "select_account consent"),
    ]);
    open::that(url.as_str()).map_err(|_| "Cannot open the system browser")?;
    let (mut stream, _) =
        tokio::time::timeout(std::time::Duration::from_secs(180), listener.accept())
            .await
            .map_err(|_| "Google sign-in timed out")?
            .map_err(|_| "OAuth callback failed")?;
    let mut bytes = vec![0; 8192];
    let n = tokio::time::timeout(std::time::Duration::from_secs(5), stream.read(&mut bytes))
        .await
        .map_err(|_| "OAuth callback timed out")?
        .map_err(|_| "Cannot read OAuth callback")?;
    let request = String::from_utf8_lossy(&bytes[..n]);
    let path = request
        .split_whitespace()
        .nth(1)
        .ok_or("Invalid OAuth callback")?;
    let callback = url::Url::parse(&format!("http://localhost:{port}{path}"))
        .map_err(|_| "Invalid OAuth callback")?;
    let params: std::collections::HashMap<_, _> = callback.query_pairs().into_owned().collect();
    if callback.path() != "/oauth" || params.get("state") != Some(&csrf) {
        return Err("OAuth callback state was rejected".into());
    }
    let code = params
        .get("code")
        .ok_or("Google authorization was declined")?;
    let body = "You can return to Orlofsky Publishing Studio.";
    let _=stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await;
    let mut form = vec![
        ("client_id", settings.google_client_id),
        ("code", code.clone()),
        ("code_verifier", verifier),
        ("redirect_uri", redirect),
        ("grant_type", "authorization_code".into()),
    ];
    if let Ok(secret) = auth::get("google-client-secret") {
        form.push(("client_secret", secret));
    }
    let r = token_response(
        account,
        state
            .http
            .post("https://oauth2.googleapis.com/token")
            .form(&form)
            .send()
            .await,
    )
    .await
    .map_err(|e| e.message)?;
    let value: Value = r
        .json()
        .await
        .map_err(|_| "Invalid Google token response")?;
    let tokens = Tokens {
        access_token: value["access_token"]
            .as_str()
            .ok_or("Access token missing")?
            .into(),
        refresh_token: value["refresh_token"]
            .as_str()
            .ok_or("Offline refresh token missing; reconnect and allow access")?
            .into(),
        expires_at: Utc::now().timestamp() + value["expires_in"].as_i64().unwrap_or(3600),
    };
    auth::set(
        &format!("google-{account}"),
        &serde_json::to_string(&tokens).map_err(|_| "Cannot store Google authorization")?,
    )?;
    Ok("Google account connected".into())
}
// Keep provider descriptions and credentials out of persisted job diagnostics.
async fn token_response(
    account: &str,
    response: std::result::Result<reqwest::Response, reqwest::Error>,
) -> Outcome<reqwest::Response> {
    let response = response.map_err(|_| {
        Failure::transient("Google authorization request failed. Check connectivity and retry.")
    })?;
    let status = response.status().as_u16();
    if response.status().is_success() {
        return Ok(response);
    }
    if status == 429 || status >= 500 {
        return Err(Failure::transient(format!(
            "Google authorization temporarily unavailable (HTTP {status})."
        )));
    }
    let body: Value = response.json().await.unwrap_or(Value::Null);
    let destination = if account == "youtube" {
        "YouTube"
    } else {
        "Google Drive"
    };
    let message = match body["error"].as_str() {
        Some("invalid_grant") => format!("{destination} authorization expired or was revoked (invalid_grant). Reconnect {destination} in Settings, then retry the failed operation. Google OAuth apps in Testing may require reconnection every seven days."),
        Some("invalid_client" | "unauthorized_client" | "deleted_client") => format!("Google rejected the OAuth client for {destination}. Check the Desktop OAuth client ID and client secret in Settings, then reconnect {destination} and retry."),
        Some("access_denied" | "admin_policy_enforced") => format!("Google denied authorization for {destination}. Review account or administrator permissions, then reconnect {destination} in Settings and retry."),
        _ => format!("Google authorization failed for {destination} (HTTP {status}). Check the Desktop OAuth client configuration in Settings, reconnect {destination}, then retry."),
    };
    Err(Failure::authentication(message))
}
pub async fn token(state: &AppState, account: &str) -> Outcome<String> {
    let _guard = state.google_lock.lock().await;
    let raw = auth::get(&format!("google-{account}"))?;
    let mut saved: Tokens = serde_json::from_str(&raw)
        .map_err(|_| Failure::permanent("Google credentials are invalid; reconnect"))?;
    if saved.expires_at > Utc::now().timestamp() + 60 {
        return Ok(saved.access_token);
    }
    let settings = state.db.settings()?;
    let mut form = vec![
        ("client_id", settings.google_client_id),
        ("refresh_token", saved.refresh_token.clone()),
        ("grant_type", "refresh_token".into()),
    ];
    if let Ok(secret) = auth::get("google-client-secret") {
        form.push(("client_secret", secret));
    }
    let r = token_response(
        account,
        state
            .http
            .post("https://oauth2.googleapis.com/token")
            .form(&form)
            .send()
            .await,
    )
    .await?;
    let data: Value = r
        .json()
        .await
        .map_err(|_| Failure::permanent("Invalid token refresh response"))?;
    saved.access_token = data["access_token"]
        .as_str()
        .ok_or_else(|| Failure::permanent("Google refresh returned no access token"))?
        .into();
    saved.expires_at = Utc::now().timestamp() + data["expires_in"].as_i64().unwrap_or(3600);
    auth::set(
        &format!("google-{account}"),
        &serde_json::to_string(&saved)
            .map_err(|_| Failure::permanent("Invalid credential data"))?,
    )?;
    Ok(saved.access_token)
}
async fn json_request(
    state: &AppState,
    account: &str,
    method: reqwest::Method,
    url: &str,
    body: Option<Value>,
) -> Outcome<Value> {
    let token = token(state, account).await?;
    let mut request = state.http.request(method, url).bearer_auth(token);
    if let Some(body) = body {
        request = request.json(&body)
    }
    let r = super::response(request.send().await).await?;
    if r.status().as_u16() == 204 {
        return Ok(json!({}));
    }
    r.json()
        .await
        .map_err(|_| Failure::permanent("Invalid Google API response"))
}
pub async fn test(state: &AppState, account: &str) -> Outcome<String> {
    let url = if account == "youtube" {
        "https://www.googleapis.com/youtube/v3/channels?part=snippet&mine=true"
    } else {
        "https://www.googleapis.com/drive/v3/about?fields=user(displayName,emailAddress)"
    };
    let value = json_request(state, account, reqwest::Method::GET, url, None).await?;
    if account == "youtube" {
        let (id, title) = authorized_channel(&value)?;
        check_target_channel(state, &token(state, "youtube").await?, id).await?;
        Ok(format!("{title} ({id})"))
    } else {
        Ok(value["user"]["displayName"]
            .as_str()
            .unwrap_or("Google Drive")
            .into())
    }
}
fn authorized_channel(value: &Value) -> Outcome<(&str, &str)> {
    let items = value["items"].as_array().filter(|a| a.len() == 1)
        .ok_or_else(|| Failure::permanent("Authorize exactly one YouTube channel. Reconnect and choose the intended channel or Brand Account."))?;
    let id = items[0]["id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| Failure::permanent("YouTube returned no channel ID"))?;
    Ok((
        id,
        items[0]["snippet"]["title"].as_str().unwrap_or("YouTube"),
    ))
}
fn require_channel(expected: &str, actual: &str) -> Outcome<()> {
    if expected.trim().is_empty() {
        return Err(Failure::permanent(format!("Connected YouTube channel: {actual}. Set the intended channel ID in Settings before uploading or updating videos.")));
    }
    if expected.trim() != actual {
        return Err(Failure::permanent(format!("YouTube channel mismatch: connected {actual}, required {}. Reconnect YouTube and choose the correct channel or Brand Account. No video was changed.", expected.trim())));
    }
    Ok(())
}
fn require_upload_channel(saved: Option<&str>, actual: &str) -> Outcome<()> {
    if saved != Some(actual) {
        return Err(Failure::uncertain("This upload session belongs to a different or unrecorded YouTube channel. Review the original channel before starting a replacement upload. The app will not resume this session on the new channel."));
    }
    Ok(())
}
async fn upload_token(state: &AppState, account: &str, job: &Job) -> Outcome<String> {
    if account == "youtube" {
        let (access, channel) = youtube_access(state).await?;
        require_upload_channel(job.youtube_channel_id.as_deref(), &channel)?;
        Ok(access)
    } else {
        token(state, account).await
    }
}
async fn check_target_channel(state: &AppState, access: &str, actual: &str) -> Outcome<()> {
    let target = state.db.settings()?.youtube_channel_id;
    let target = target.trim();
    if target.starts_with('@') {
        let response = super::response(
            state
                .http
                .get("https://www.googleapis.com/youtube/v3/channels")
                .query(&[("part", "snippet"), ("forHandle", target)])
                .bearer_auth(access)
                .send()
                .await,
        )
        .await?;
        let value: Value = response
            .json()
            .await
            .map_err(|_| Failure::permanent("Invalid YouTube handle response"))?;
        let (expected, _) = authorized_channel(&value)?;
        require_channel(expected, actual)
    } else {
        require_channel(target, actual)
    }
}
async fn youtube_access(state: &AppState) -> Outcome<(String, String)> {
    let access = token(state, "youtube").await?;
    let response = super::response(
        state
            .http
            .get("https://www.googleapis.com/youtube/v3/channels?part=snippet&mine=true")
            .bearer_auth(&access)
            .send()
            .await,
    )
    .await?;
    let value: Value = response
        .json()
        .await
        .map_err(|_| Failure::permanent("Invalid YouTube channel response"))?;
    let (id, _) = authorized_channel(&value)?;
    check_target_channel(state, &access, id).await?;
    Ok((access, id.into()))
}
fn require_video_channel(video: &Value, channel: &str) -> Outcome<()> {
    if video["snippet"]["channelId"].as_str() != Some(channel) {
        return Err(Failure::permanent("This saved YouTube video is missing or belongs to another channel. Reconnecting does not move existing videos. Review the video on its original channel before retrying."));
    }
    Ok(())
}
pub(crate) async fn youtube_video_access(state: &AppState, id: &str) -> Outcome<()> {
    let (access, channel) = youtube_access(state).await?;
    let response = super::response(
        state
            .http
            .get(format!(
                "https://www.googleapis.com/youtube/v3/videos?part=snippet&id={}",
                urlencoding::encode(id)
            ))
            .bearer_auth(access)
            .send()
            .await,
    )
    .await?;
    let value: Value = response
        .json()
        .await
        .map_err(|_| Failure::permanent("Invalid YouTube video response"))?;
    require_video_channel(&value["items"][0], &channel)
}
pub async fn upload(state: Arc<AppState>, job: &mut Job, e: &Episode) -> Outcome<Resource> {
    let mut notice = None;
    if job.operation == "youtube" {
        if let Some(old) = e.remote.get("youtube") {
            if job.result.as_ref().and_then(|r| r["id"].as_str()) == Some(old.id.as_str()) {
                notice = old.youtube_notice.clone();
            } else {
                let url = format!(
                    "https://www.googleapis.com/youtube/v3/videos?part=snippet,status&id={}",
                    urlencoding::encode(&old.id)
                );
                let current =
                    json_request(&state, "youtube", reqwest::Method::GET, &url, None).await?;
                if let Some(status) = replacement_disposition(&current, Utc::now())? {
                    notice = Some(replacement_notice(&old.id, status));
                    state.db.update(&e.id, |episode| {
                        if let Some(resource) = episode.remote.get_mut("youtube") {
                            resource.youtube_notice = notice.clone();
                            resource.youtube_cleanup_status = Some(status.into());
                        }
                        Ok(())
                    })?;
                    let _ = state.handle.emit("episode-changed", &e.id);
                }
            }
        }
    }
    let mut result = upload_inner(state, job, e).await?;
    result.youtube_notice = notice;
    Ok(result)
}
async fn upload_inner(state: Arc<AppState>, job: &mut Job, e: &Episode) -> Outcome<Resource> {
    let key = &job.operation;
    let (kind, account) = match key.as_str() {
        "youtube" => ("video", "youtube"),
        "driveVideo" => ("video", "drive"),
        _ => ("thumbnail", "drive"),
    };
    if account == "youtube" {
        let (_, channel) = youtube_access(&state).await?;
        if job.session.is_some() || job.result.is_some() {
            require_upload_channel(job.youtube_channel_id.as_deref(), &channel)?;
        }
        job.youtube_channel_id = Some(channel);
    }
    let media = e
        .media
        .get(kind)
        .ok_or_else(|| Failure::permanent("Media file not selected"))?;
    let settings = state.db.settings()?;
    let d = derive(e, &settings);
    if let Some(result) = &job.result {
        return uploaded_resource(result, e, media, account);
    }
    let metadata = tokio::fs::metadata(&media.path)
        .await
        .map_err(|_| Failure::permanent("Media file is unavailable. Select it again."))?;
    if metadata.len() != media.size {
        return Err(Failure::permanent(
            "Media file changed on disk. Select it again.",
        ));
    }
    if job.initiating && job.session.is_none() {
        return Err(Failure::uncertain(
            "Session creation was interrupted. Review the destination before restarting.",
        ));
    }
    let mime = if kind == "video" {
        "video/mp4"
    } else if media.name.to_lowercase().ends_with(".png") {
        "image/png"
    } else {
        "image/jpeg"
    };
    if job.session.is_none() {
        let (url, body) = if account == "youtube" {
            ("https://www.googleapis.com/upload/youtube/v3/videos?uploadType=resumable&part=snippet,status".to_string(),json!({"snippet":{"title":d.title,"description":d.description,"categoryId":"27"},"status":{"privacyStatus":"private"}}))
        } else {
            let folder = if settings.series[&e.series].drive_folder.is_empty() {
                &settings.drive_folder
            } else {
                &settings.series[&e.series].drive_folder
            };
            let mut body =
                json!({"name":media.name,"appProperties":{"episodeId":e.id,"kind":kind}});
            if !folder.is_empty() {
                body["parents"] = json!([folder]);
            }
            ("https://www.googleapis.com/upload/drive/v3/files?uploadType=resumable&fields=id,name,webViewLink".into(),body)
        };
        let access = upload_token(&state, account, job).await?;
        job.initiating = true;
        job.media_identity = Some(media.identity.clone());
        state.db.save_job(job)?;
        let response=super::response(state.http.post(url).bearer_auth(access).header("X-Upload-Content-Length",media.size).header("X-Upload-Content-Type",mime).json(&body).send().await).await.map_err(|error|if error.retryable{Failure::uncertain("Google upload session response was uncertain. Inspect remote resources before restarting.")}else{error})?;
        let location = response
            .headers()
            .get("Location")
            .and_then(|v| v.to_str().ok())
            .ok_or_else(|| Failure::uncertain("Google session URL was missing"))?;
        super::trusted_url(location, "googleapis.com")?;
        job.session = Some(location.into());
        job.initiating = false;
        state.db.save_job(job)?;
    }
    let session = job.session.as_ref().expect("session present").clone();
    super::trusted_url(&session, "googleapis.com")?;
    let access = upload_token(&state, account, job).await?;
    let probe = super::response(
        state
            .http
            .put(&session)
            .bearer_auth(access)
            .header("Content-Length", 0)
            .header("Content-Range", format!("bytes */{}", media.size))
            .send()
            .await,
    )
    .await?;
    if probe.status().is_success() {
        let value = probe
            .json()
            .await
            .map_err(|_| Failure::uncertain("Upload completion response is invalid"))?;
        job.result = Some(value);
        state.db.save_job(job)?;
        return uploaded_resource(
            job.result.as_ref().expect("saved result"),
            e,
            media,
            account,
        );
    }
    job.offset = probe
        .headers()
        .get("Range")
        .and_then(|r| r.to_str().ok())
        .and_then(|r| r.rsplit('-').next())
        .and_then(|r| r.parse::<u64>().ok())
        .map(|n| n + 1)
        .unwrap_or(0);
    let mut file = tokio::fs::File::open(&media.path)
        .await
        .map_err(|_| Failure::permanent("Cannot open media file"))?;
    file.seek(std::io::SeekFrom::Start(job.offset))
        .await
        .map_err(|_| Failure::permanent("Cannot resume local media"))?;
    while job.offset < media.size {
        if state.cancelled.lock().await.contains(&job.id) {
            return Err(Failure::permanent(
                "Upload cancelled. The remote session is retained for a later explicit retry.",
            ));
        }
        let len = (media.size - job.offset).min(8 * 1024 * 1024) as usize;
        let mut bytes = vec![0_u8; len];
        file.read_exact(&mut bytes)
            .await
            .map_err(|_| Failure::permanent("Media could not be read"))?;
        let access = upload_token(&state, account, job).await?;
        let r = super::response(
            state
                .http
                .put(&session)
                .bearer_auth(access)
                .header("Content-Type", mime)
                .header("Content-Length", len)
                .header(
                    "Content-Range",
                    format!(
                        "bytes {}-{}/{}",
                        job.offset,
                        job.offset + len as u64 - 1,
                        media.size
                    ),
                )
                .body(bytes)
                .send()
                .await,
        )
        .await?;
        if r.status().is_success() {
            job.result = Some(
                r.json()
                    .await
                    .map_err(|_| Failure::uncertain("Final upload response was invalid"))?,
            );
            state.db.save_job(job)?;
            return uploaded_resource(
                job.result.as_ref().expect("saved result"),
                e,
                media,
                account,
            );
        }
        let next = r
            .headers()
            .get("Range")
            .and_then(|r| r.to_str().ok())
            .and_then(|r| r.rsplit('-').next())
            .and_then(|n| n.parse::<u64>().ok())
            .map(|n| n + 1)
            .unwrap_or(0);
        if next <= job.offset {
            return Err(Failure::transient("Google upload made no progress"));
        }
        job.offset = next;
        job.progress = next as f64 / media.size as f64 * 100.;
        state.db.save_job(job)?;
        let _ = state.handle.emit(
            "upload-progress",
            json!({"episodeId":e.id,"operation":key,"progress":job.progress}),
        );
        file.seek(std::io::SeekFrom::Start(next))
            .await
            .map_err(|_| Failure::permanent("Cannot seek media file"))?;
    }
    Err(Failure::transient("Upload completion needs reconciliation"))
}
fn uploaded_resource(
    value: &Value,
    e: &Episode,
    media: &Media,
    account: &str,
) -> Outcome<Resource> {
    let id = value["id"]
        .as_str()
        .ok_or_else(|| Failure::uncertain("Google returned no resource ID"))?;
    Ok(Resource {
        id: id.into(),
        url: if account == "youtube" {
            format!("https://www.youtube.com/watch?v={id}")
        } else {
            format!("https://drive.google.com/file/d/{id}/view")
        },
        identity: media.identity.clone(),
        bytes: media.size,
        episode_id: e.id.clone(),
        verified: true,
        ..Default::default()
    })
}
// Public videos are managed in YouTube; metadata edits must not reschedule them.
fn pending_schedule<'a>(video: &Value, publication: Option<&'a str>) -> Option<&'a str> {
    if video["status"]["privacyStatus"] == "public" {
        None
    } else {
        publication
    }
}

pub async fn check_metadata(state: &AppState, e: &Episode, job: &crate::jobs::Job) -> Outcome<()> {
    let settings = state.db.settings()?;
    let expected = derive(e, &settings);
    let video = e
        .remote
        .get("youtube")
        .ok_or_else(|| Failure::permanent("No saved YouTube video."))?;
    youtube_video_access(state, &video.id).await?;
    let url = format!(
        "https://www.googleapis.com/youtube/v3/videos?part=snippet,status,processingDetails&id={}",
        urlencoding::encode(&video.id)
    );
    let remote = json_request(state, "youtube", reqwest::Method::GET, &url, None).await?;
    let actual = &remote["items"][0];
    state.db.record_sync(job, "metadata_readback", json!({"method":"GET","path":"/youtube/v3/videos","videoId":video.id,"requestedPublication":e.publish_at,"savedPublication":actual["status"]["publishAt"],"privacyStatus":actual["status"]["privacyStatus"],"processingStatus":actual["processingDetails"]["processingStatus"],"titleMatches":actual["snippet"]["title"]==expected.title,"descriptionMatches":actual["snippet"]["description"]==expected.description}));
    if actual["snippet"]["title"] != expected.title
        || actual["snippet"]["description"] != expected.description
    {
        return Err(Failure::permanent("YouTube video exists; its saved title or description differs from this episode. This check made no changes."));
    }
    if let Some(wanted) = pending_schedule(actual, e.publish_at.as_deref()) {
        if !actual["status"]["publishAt"]
            .as_str()
            .is_some_and(|when| super::readback::same_instant(wanted, when))
        {
            return Err(Failure::permanent(format!("YouTube video exists; schedule confirmation is incomplete. Requested {wanted}; returned {} (privacy {}). This check made no changes.", actual["status"]["publishAt"],actual["status"]["privacyStatus"])));
        }
    }
    Ok(())
}
pub async fn metadata(
    state: &AppState,
    e: &Episode,
    job: &crate::jobs::Job,
) -> Outcome<Option<String>> {
    let settings = state.db.settings()?;
    let d = derive(e, &settings);
    let resource = e
        .remote
        .get("youtube")
        .ok_or_else(|| Failure::permanent("YouTube video is not uploaded"))?;
    let id = &resource.id;
    youtube_video_access(state, id).await?;
    let url = format!(
        "https://www.googleapis.com/youtube/v3/videos?part=snippet,status,processingDetails&id={}",
        urlencoding::encode(id)
    );
    let current = json_request(state, "youtube", reqwest::Method::GET, &url, None).await?;
    let video = &current["items"][0];
    if video.is_null() {
        return Err(Failure::permanent("YouTube video was not found"));
    }
    let body = json!({"id":id,"snippet":{"title":d.title,"description":d.description,"categoryId":video["snippet"]["categoryId"].as_str().unwrap_or("27"),"tags":video["snippet"]["tags"].as_array().cloned().unwrap_or_default()}});
    json_request(
        state,
        "youtube",
        reqwest::Method::PUT,
        "https://www.googleapis.com/youtube/v3/videos?part=snippet",
        Some(body),
    )
    .await?;
    let thumbnail_ready = e.media.get("thumbnail").is_some_and(|m| {
        e.operations.get("youtubeThumbnail").is_some_and(|op| {
            op.status == "Synchronized"
                && op.fingerprint == fingerprint(&(&resource.id, &m.identity))
        })
    });
    let schedule = if !e.title.is_empty() && thumbnail_ready {
        pending_schedule(video, e.publish_at.as_deref()).map(str::to_owned)
    } else {
        None
    };
    if let Some(when) = &schedule {
        if e.title.is_empty() || !e.media.contains_key("thumbnail") {
            return Err(Failure::permanent(
                "Add a title and thumbnail before scheduling",
            ));
        }
        if chrono::DateTime::parse_from_rfc3339(when)
            .map(|d| d.timestamp() <= Utc::now().timestamp())
            .unwrap_or(true)
        {
            return Err(Failure::permanent("Publication time must be in the future"));
        }
        json_request(
            state,
            "youtube",
            reqwest::Method::PUT,
            "https://www.googleapis.com/youtube/v3/videos?part=status",
            Some(json!({"id":id,"status":{"privacyStatus":"private","publishAt":when}})),
        )
        .await?;
    }
    let checked = json_request(state, "youtube", reqwest::Method::GET, &url, None).await?;
    state.db.record_sync(job, "schedule_readback", json!({"method":"GET","path":"/youtube/v3/videos","videoId":id,"requestedPublication":schedule,"savedPublication":checked["items"][0]["status"]["publishAt"],"privacyStatus":checked["items"][0]["status"]["privacyStatus"]}));
    if checked["items"][0]["snippet"]["title"] != d.title
        || checked["items"][0]["snippet"]["description"] != d.description
    {
        return Err(Failure::transient(
            "YouTube metadata readback has not matched yet",
        ));
    }
    if let Some(when) = pending_schedule(&checked["items"][0], schedule.as_deref()) {
        if !checked["items"][0]["status"]["publishAt"]
            .as_str()
            .is_some_and(|actual| super::readback::same_instant(when, actual))
        {
            return Err(Failure::waiting(
                "Waiting for YouTube to confirm the saved schedule",
            ));
        }
    }
    Ok(schedule)
}
async fn thumbnail_response(
    response: std::result::Result<reqwest::Response, reqwest::Error>,
) -> Outcome<reqwest::Response> {
    if response.as_ref().is_ok_and(|r| r.status().as_u16() == 404) {
        return Err(Failure::permanent("YouTube could not find this video for the connected channel (HTTP 404). Check the saved video link and the authorized channel in Settings. A video uploaded to another channel cannot be moved by reconnecting. The existing video was retained."));
    }
    if response.as_ref().is_ok_and(|r| r.status().as_u16() == 403) {
        let data: Value = response.unwrap().json().await.unwrap_or_default();
        let reason = data["error"]["errors"][0]["reason"]
            .as_str()
            .unwrap_or("unknown");
        return Err(match reason {
            "quotaExceeded" | "dailyLimitExceeded" => Failure::permanent("YouTube thumbnail quota exceeded. Wait for the quota to reset, then retry the thumbnail."),
            "rateLimitExceeded" | "userRateLimitExceeded" => Failure::transient("YouTube thumbnail rate limit reached. Retry later."),
            "insufficientPermissions" => Failure::permanent("YouTube thumbnail access is missing an OAuth permission. Reconnect YouTube in Settings, then retry the thumbnail."),
            _ => Failure::permanent("YouTube rejected the custom thumbnail (HTTP 403). Check custom thumbnail eligibility in YouTube Studio > Settings > Channel > Feature eligibility, and confirm the connected channel owns this video. Then retry the thumbnail; the uploaded video is retained."),
        });
    }
    super::response(response).await
}

pub async fn thumbnail(state: &AppState, e: &Episode) -> Outcome<()> {
    let id = &e
        .remote
        .get("youtube")
        .ok_or_else(|| Failure::permanent("Upload the YouTube video first"))?
        .id;
    youtube_video_access(state, id).await?;
    let media = e
        .media
        .get("thumbnail")
        .ok_or_else(|| Failure::permanent("Select a thumbnail first"))?;
    let file = tokio::fs::File::open(&media.path)
        .await
        .map_err(|_| Failure::permanent("Thumbnail is unavailable"))?;
    let mime = if media.name.to_lowercase().ends_with(".png") {
        "image/png"
    } else {
        "image/jpeg"
    };
    let access = token(state, "youtube").await?;
    let response = state
        .http
        .post(format!(
            "https://www.googleapis.com/upload/youtube/v3/thumbnails/set?videoId={}",
            urlencoding::encode(id)
        ))
        .bearer_auth(access)
        .header("Content-Type", mime)
        .header("Content-Length", media.size)
        .body(reqwest::Body::wrap_stream(
            tokio_util::io::ReaderStream::new(file),
        ))
        .send()
        .await;
    thumbnail_response(response).await?;
    Ok(())
}

async fn drive_file_present(http: &reqwest::Client, access: &str, url: &str) -> Outcome<bool> {
    let response = http
        .get(url)
        .bearer_auth(access)
        .send()
        .await
        .map_err(|_| {
            Failure::transient("Cannot check the staged Drive file. Check connectivity and retry.")
        })?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(false);
    }
    let value: Value = super::response(Ok(response))
        .await?
        .json()
        .await
        .map_err(|_| Failure::transient("Drive file status was unreadable."))?;
    Ok(value["trashed"] != true)
}

fn mark_drive_missing(
    db: &crate::storage::Database,
    e: &Episode,
    key: &str,
    id: &str,
) -> Outcome<()> {
    db.update(&e.id, |latest| {
        if let Some(remote) = latest.remote.get_mut(key).filter(|r| r.id == id) {
            remote.deleted_at = Some(Utc::now().to_rfc3339());
            remote.verified = false;
            remote.shared = false;
        }
        Ok(())
    })?;
    Ok(())
}

pub async fn ensure_torah_drive_files(state: &AppState, e: &Episode) -> Outcome<()> {
    let access = token(state, "drive").await?;
    let mut missing = false;
    for key in ["driveVideo", "driveThumbnail"] {
        let Some(remote) = e.remote.get(key) else {
            missing = true;
            continue;
        };
        if remote.deleted_at.is_some() || remote.id.is_empty() {
            missing = true;
            continue;
        }
        let url = format!(
            "https://www.googleapis.com/drive/v3/files/{}?fields=id,trashed",
            urlencoding::encode(&remote.id)
        );
        if !drive_file_present(&state.http, &access, &url).await? {
            mark_drive_missing(&state.db, e, key, &remote.id)?;
            missing = true;
        }
    }
    if missing {
        return Err(Failure::waiting("Restoring missing Drive video or thumbnail from the selected local files before Torah Anytime ingestion."));
    }
    Ok(())
}

pub async fn share_for_torah(state: &AppState, e: &Episode) -> Outcome<()> {
    let resource = e
        .remote
        .get("driveVideo")
        .ok_or_else(|| Failure::permanent("Wait for the Drive video upload."))?;
    let base = format!(
        "https://www.googleapis.com/drive/v3/files/{}/permissions",
        urlencoding::encode(&resource.id)
    );
    let get = format!("{base}?fields=permissions(type,role)");
    let access = token(state, "drive").await?;
    let metadata_url = format!(
        "https://www.googleapis.com/drive/v3/files/{}?fields=id,trashed",
        urlencoding::encode(&resource.id)
    );
    if !drive_file_present(&state.http, &access, &metadata_url).await? {
        mark_drive_missing(&state.db, e, "driveVideo", &resource.id)?;
        return Err(Failure::waiting(
            "The Drive video is missing. Restoring it from the selected local video.",
        ));
    }
    let data = json_request(state, "drive", reqwest::Method::GET, &get, None).await?;
    let shared = |data: &Value| {
        data["permissions"].as_array().is_some_and(|ps| {
            ps.iter()
                .any(|p| p["type"] == "anyone" && p["role"] == "reader")
        })
    };
    if !shared(&data) {
        json_request(
            state,
            "drive",
            reqwest::Method::POST,
            &base,
            Some(json!({"type":"anyone","role":"reader","allowFileDiscovery":false})),
        )
        .await?;
    }
    let verified = json_request(state, "drive", reqwest::Method::GET, &get, None).await?;
    if !shared(&verified) {
        return Err(Failure::transient("Drive sharing has not been verified."));
    }
    state.db.update(&e.id, |e| {
        if let Some(current) = e.remote.get_mut("driveVideo") {
            if current.id == resource.id {
                current.shared = true;
            }
        }
        Ok(())
    })?;
    Ok(())
}

// Reuses the permanent files.delete cleanup introduced in 9056870, moved from
// Torah Anytime submission to explicit episode removal and extended to thumbnails.
pub async fn cleanup_for_removal(state: &AppState, e: &Episode) -> Outcome<()> {
    let mut targets = Vec::new();
    fn collect<'a>(r: &'a Resource, targets: &mut Vec<&'a Resource>) {
        if !r.id.is_empty() {
            targets.push(r);
        }
        for previous in &r.previous {
            collect(previous, targets);
        }
    }
    for key in ["driveVideo", "driveThumbnail"] {
        if let Some(resource) = e.remote.get(key) {
            let mut resources = Vec::new();
            collect(resource, &mut resources);
            targets.extend(resources.into_iter().map(|r| (key, r)));
        }
    }
    if targets.is_empty() {
        return Ok(());
    }
    let access = token(state, "drive").await?;
    for (key, resource) in targets {
        cleanup_drive_resource(
            &state.http,
            &access,
            "https://www.googleapis.com/drive/v3",
            &state.db,
            key,
            resource,
            e,
        )
        .await?;
    }
    Ok(())
}

async fn cleanup_drive_resource(
    http: &reqwest::Client,
    access: &str,
    api: &str,
    db: &crate::storage::Database,
    key: &str,
    resource: &Resource,
    e: &Episode,
) -> Outcome<()> {
    if resource.id.is_empty() {
        return Ok(());
    }
    let kind = if key == "driveVideo" {
        "video"
    } else {
        "thumbnail"
    };
    let mime_prefix = if kind == "video" { "video/" } else { "image/" };
    let file_id = resource.id.clone();
    let file_url = format!(
        "{api}/files/{}?supportsAllDrives=true",
        urlencoding::encode(&file_id)
    );
    let metadata = http
        .get(format!("{file_url}&fields=id,mimeType,appProperties"))
        .bearer_auth(access)
        .timeout(std::time::Duration::from_secs(30))
        .send()
        .await
        .map_err(|_| {
            Failure::transient(
                "Could not verify the Drive cleanup target. Check connectivity and retry cleanup.",
            )
        })?;
    // A previous removal attempt may have deleted this ID before the app stopped.
    if metadata.status() == reqwest::StatusCode::NOT_FOUND {
        return record_drive_resource_deleted(db, &e.id, key, &file_id);
    }
    let metadata = super::response(Ok(metadata)).await?;
    let metadata: Value = metadata.json().await.map_err(|_| {
        Failure::permanent("Drive returned invalid cleanup metadata. No file was deleted.")
    })?;
    if metadata["id"].as_str() != Some(&file_id)
        || metadata["appProperties"]["episodeId"].as_str() != Some(&e.id)
        || metadata["appProperties"]["kind"] != kind
        || !metadata["mimeType"]
            .as_str()
            .is_some_and(|mime| mime.starts_with(mime_prefix))
    {
        return Err(Failure::permanent("Drive ownership/type metadata does not match this episode's staged media. No file was deleted."));
    }
    // files.delete permanently removes only this ID. Never empty the user's Trash.
    let response=http.delete(&file_url).bearer_auth(access).timeout(std::time::Duration::from_secs(30)).send().await.map_err(|_|Failure::transient("Drive deletion response was interrupted. Retry cleanup to check the same file; the local episode is retained."))?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return record_drive_resource_deleted(db, &e.id, key, &file_id);
    }
    super::response(Ok(response)).await?;
    let checked=http.get(format!("{file_url}&fields=id")).bearer_auth(access).timeout(std::time::Duration::from_secs(30)).send().await.map_err(|_|Failure::transient("Drive deletion was accepted, but verification failed. Retry cleanup by removing the episode again."))?;
    if checked.status() != reqwest::StatusCode::NOT_FOUND {
        super::response(Ok(checked)).await?;
        return Err(Failure::transient(
            "The Drive file is still accessible. Retry removing the episode.",
        ));
    }
    record_drive_resource_deleted(db, &e.id, key, &file_id)
}
fn record_drive_resource_deleted(
    db: &crate::storage::Database,
    episode_id: &str,
    key: &str,
    file_id: &str,
) -> Outcome<()> {
    db.update(episode_id, |e| {
        let resource = e
            .remote
            .get_mut(key)
            .and_then(|r| r.find_mut(file_id))
            .ok_or("The deleted Drive file's local record is missing.")?;
        resource.deleted_at = Some(Utc::now().to_rfc3339());
        resource.shared = false;
        Ok(())
    })?;
    Ok(())
}

#[cfg(test)]
mod removal_tests {
    use super::*;
    use crate::{
        integrations::torah_anytime::tests::{http_fixture, Reply},
        storage::Database,
    };

    fn reply(method: &'static str, path: &str, status: u16, body: Value) -> Reply {
        Reply {
            method,
            path: path.into(),
            status,
            body: if status == 204 {
                String::new()
            } else {
                body.to_string()
            },
            bearer: Some("fixture-token"),
            expected: None,
        }
    }
    fn prepared() -> (tempfile::TempDir, Database, Episode) {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().join("db")).unwrap();
        let mut e = Episode::new("qa", None, "UTC").unwrap();
        for (key, id) in [("driveVideo", "video"), ("driveThumbnail", "thumbnail")] {
            e.remote.insert(
                key.into(),
                Resource {
                    id: id.into(),
                    episode_id: e.id.clone(),
                    ..Default::default()
                },
            );
        }
        db.insert(&e).unwrap();
        db.begin_removal(&e.id).unwrap();
        (dir, db, e)
    }
    #[tokio::test]
    async fn permanently_deletes_video_and_trashed_thumbnail_without_submission() {
        let (_dir, db, mut e) = prepared();
        // Missing-file recovery marks trashed files deleted locally; removal must
        // still permanently delete those IDs from Drive.
        e.remote.get_mut("driveThumbnail").unwrap().deleted_at = Some(Utc::now().to_rfc3339());
        let mut replies = Vec::new();
        for (id, mime) in [("video", "video/mp4"), ("thumbnail", "image/png")] {
            let path = format!("/files/{id}?supportsAllDrives=true");
            replies.push(reply("GET", &format!("{path}&fields=id,mimeType,appProperties"), 200,
                json!({"id":id,"mimeType":mime,"trashed":id == "thumbnail","appProperties":{"episodeId":e.id,"kind":id}})));
            replies.push(reply("DELETE", &path, 204, Value::Null));
            replies.push(reply("GET", &format!("{path}&fields=id"), 404, json!({})));
        }
        let (api, server) = http_fixture(replies).await;
        for key in ["driveVideo", "driveThumbnail"] {
            cleanup_drive_resource(
                &reqwest::Client::new(),
                "fixture-token",
                &api,
                &db,
                key,
                &e.remote[key],
                &e,
            )
            .await
            .unwrap();
            assert!(db.get(&e.id).unwrap().remote[key].deleted_at.is_some());
        }
        db.remove_local(&e.id).unwrap();
        assert!(db.get(&e.id).is_err());
        server.await.unwrap();
    }
    #[tokio::test]
    async fn rejects_wrong_ownership_kind_or_mime_without_deleting() {
        for field in ["episodeId", "kind", "mimeType"] {
            let (_dir, db, e) = prepared();
            let mut meta = json!({"id":"video","mimeType":"video/mp4","appProperties":{"episodeId":e.id,"kind":"video"}});
            if field == "mimeType" {
                meta[field] = json!("image/png");
            } else {
                meta["appProperties"][field] = json!("wrong");
            }
            let (api, server) = http_fixture(vec![reply(
                "GET",
                "/files/video?supportsAllDrives=true&fields=id,mimeType,appProperties",
                200,
                meta,
            )])
            .await;
            assert!(cleanup_drive_resource(
                &reqwest::Client::new(),
                "fixture-token",
                &api,
                &db,
                "driveVideo",
                &e.remote["driveVideo"],
                &e
            )
            .await
            .is_err());
            assert!(db.get(&e.id).unwrap().remote["driveVideo"]
                .deleted_at
                .is_none());
            server.await.unwrap();
        }
    }
    #[tokio::test]
    async fn failed_deletion_retains_episode_and_pauses_uploads_for_retry() {
        let (_dir, db, e) = prepared();
        db.queue(&e, "driveThumbnail", "thumbnail".into()).unwrap();
        let path = "/files/video?supportsAllDrives=true";
        let (api, server) = http_fixture(vec![
            reply("GET", &format!("{path}&fields=id,mimeType,appProperties"), 200,
                json!({"id":"video","mimeType":"video/mp4","appProperties":{"episodeId":e.id,"kind":"video"}})),
            reply("DELETE", path, 403, json!({})),
        ]).await;
        assert!(cleanup_drive_resource(
            &reqwest::Client::new(),
            "fixture-token",
            &api,
            &db,
            "driveVideo",
            &e.remote["driveVideo"],
            &e
        )
        .await
        .is_err());
        assert!(db.get(&e.id).unwrap().remote["driveVideo"]
            .deleted_at
            .is_none());
        assert!(db.claim().unwrap().is_none());
        assert!(db.begin_removal(&e.id).is_ok());
        server.await.unwrap();
    }
    #[tokio::test]
    async fn missing_file_allows_retry_after_interrupted_deletion() {
        let (_dir, db, e) = prepared();
        let (api, server) = http_fixture(vec![reply(
            "GET",
            "/files/video?supportsAllDrives=true&fields=id,mimeType,appProperties",
            404,
            json!({}),
        )])
        .await;
        cleanup_drive_resource(
            &reqwest::Client::new(),
            "fixture-token",
            &api,
            &db,
            "driveVideo",
            &e.remote["driveVideo"],
            &e,
        )
        .await
        .unwrap();
        assert!(db.get(&e.id).unwrap().remote["driveVideo"]
            .deleted_at
            .is_some());
        server.await.unwrap();
    }
}

#[cfg(test)]
mod channel_tests {
    use super::*;
    #[tokio::test]
    async fn drive_checks_restore_only_missing_or_trashed_files() {
        use crate::integrations::torah_anytime::tests::{http_fixture, Reply};
        for (status, body, present) in [
            (200, json!({"id":"file","trashed":false}), Some(true)),
            (200, json!({"id":"file","trashed":true}), Some(false)),
            (404, json!({}), Some(false)),
            (403, json!({}), None),
            (503, json!({}), None),
        ] {
            let (api, server) = http_fixture(vec![Reply {
                method: "GET",
                path: "/file".into(),
                status,
                body: body.to_string(),
                bearer: Some("fixture-token"),
                expected: None,
            }])
            .await;
            let result = drive_file_present(
                &reqwest::Client::new(),
                "fixture-token",
                &format!("{api}/file"),
            )
            .await;
            if let Some(present) = present {
                assert_eq!(result.unwrap(), present);
            } else {
                assert!(
                    result.is_err(),
                    "permissions and transient errors must not trigger duplicate uploads"
                );
            }
            server.await.unwrap();
        }
    }
    #[test]
    fn public_videos_ignore_past_and_future_schedules() {
        let public = json!({"status":{"privacyStatus":"public"}});
        for when in ["2000-01-01T00:00:00Z", "2099-01-01T00:00:00Z", "invalid"] {
            assert_eq!(pending_schedule(&public, Some(when)), None);
        }
        assert_eq!(pending_schedule(&public, None), None);
    }

    #[test]
    fn non_public_videos_retain_schedule_validation_and_confirmation() {
        for privacy in ["private", "unlisted"] {
            let video = json!({"status":{"privacyStatus":privacy}});
            for when in ["2000-01-01T00:00:00Z", "2099-01-01T00:00:00Z"] {
                assert_eq!(pending_schedule(&video, Some(when)), Some(when));
            }
            assert_eq!(pending_schedule(&video, None), None);
        }
    }

    #[tokio::test]
    async fn token_errors_identify_recovery_without_leaking_provider_details() {
        use crate::integrations::torah_anytime::tests::{http_fixture, Reply};
        for (status, code, expected, retryable) in [
            (400, "invalid_grant", "Reconnect", false),
            (401, "invalid_client", "client secret", false),
            (
                400,
                "unknown-private-code",
                "OAuth client configuration",
                false,
            ),
            (503, "invalid_grant", "temporarily unavailable", true),
        ] {
            for account in ["youtube", "drive"] {
                let (api, server) = http_fixture(vec![Reply {
                    method: "POST",
                    path: "/token".into(),
                    status,
                    body: json!({"error": code, "error_description": "private-provider-detail"})
                        .to_string(),
                    bearer: None,
                    expected: None,
                }])
                .await;
                let response = reqwest::Client::new()
                    .post(format!("{api}/token"))
                    .send()
                    .await;
                let error = token_response(account, response).await.unwrap_err();
                assert!(error.message.contains(expected));
                assert!(!error.message.contains("private-provider-detail"));
                assert!(!error.message.contains("unknown-private-code"));
                assert_eq!(error.retryable, retryable);
                assert_eq!(error.authentication, !retryable);
                server.await.unwrap();
            }
        }
    }
    #[test]
    fn rejects_wrong_missing_or_ambiguous_channel() {
        assert!(require_channel("UCwanted", "UCother").is_err());
        assert!(require_channel("", "UCother").is_err());
        assert!(require_channel(" UCwanted ", "UCwanted").is_ok());
        assert!(authorized_channel(&json!({"items":[]})).is_err());
        assert!(authorized_channel(&json!({"items":[{"id":"UCone"},{"id":"UCtwo"}]})).is_err());
        assert_eq!(
            authorized_channel(
                &json!({"items":[{"id":"UCwanted","snippet":{"title":"Expected"}}]})
            )
            .unwrap()
            .0,
            "UCwanted"
        );
    }
    #[test]
    fn saved_upload_cannot_cross_channels_or_silently_resume_legacy_session() {
        assert!(
            require_upload_channel(Some("UCold"), "UCnew")
                .unwrap_err()
                .ambiguous
        );
        assert!(require_upload_channel(None, "UCnew").unwrap_err().ambiguous);
        assert!(require_upload_channel(Some("UCnew"), "UCnew").is_ok());
    }
    #[test]
    fn missing_video_and_wrong_owner_stop_updates() {
        assert!(require_video_channel(&Value::Null, "UCwanted").is_err());
        assert!(
            require_video_channel(&json!({"snippet":{"channelId":"UCother"}}), "UCwanted").is_err()
        );
        assert!(
            require_video_channel(&json!({"snippet":{"channelId":"UCwanted"}}), "UCwanted").is_ok()
        );
    }
    #[tokio::test]
    async fn thumbnail_not_found_has_actionable_redacted_error() {
        use crate::integrations::torah_anytime::tests::{http_fixture, Reply};
        let (api, server) = http_fixture(vec![Reply {
            method: "POST",
            path: "/thumbnail".into(),
            status: 404,
            body: "private-provider-detail".into(),
            bearer: None,
            expected: None,
        }])
        .await;
        let response = reqwest::Client::new()
            .post(format!("{api}/thumbnail"))
            .send()
            .await;
        let error = match thumbnail_response(response).await {
            Err(error) => error,
            Ok(_) => panic!("404 must fail"),
        };
        assert!(error.message.contains("connected channel"));
        assert!(!error.message.contains("private-provider-detail"));
        assert!(!error.retryable);
        server.await.unwrap();
    }
    #[test]
    fn existing_settings_migrate_to_required_rabbi_orlofsky_handle() {
        let mut settings = serde_json::to_value(Settings::default()).unwrap();
        settings.as_object_mut().unwrap().remove("youtubeChannelId");
        let loaded: Settings = serde_json::from_value(settings).unwrap();
        assert_eq!(loaded.youtube_channel_id, "@RabbiOrlofsky");
    }
}

// Keep the complete chain so retries and restarts can finish deletion without another upload.
pub(crate) fn replacement_sources(resource: &Resource) -> Vec<String> {
    fn collect(resource: &Resource, current: &str, ids: &mut Vec<String>) {
        if resource.id != current
            && !resource.id.is_empty()
            && resource.deleted_at.is_none()
            && resource.youtube_cleanup_status.is_none()
            && !ids.contains(&resource.id)
        {
            ids.push(resource.id.clone());
        }
        for previous in &resource.previous {
            collect(previous, current, ids);
        }
    }
    let mut ids = vec![];
    for old in &resource.previous {
        collect(old, &resource.id, &mut ids);
    }
    ids
}
pub(crate) async fn cleanup_replaced_videos(state: &AppState, job: &Job) -> Outcome<()> {
    let e = state.db.get(&job.episode_id)?;
    let settings = state.db.settings()?;
    if !settings.series[&e.series]
        .enabled
        .iter()
        .any(|platform| platform == "youtube")
    {
        return Err(Failure::waiting(
            "Enable YouTube to resume original-video cleanup",
        ));
    }
    let current = e
        .remote
        .get("youtube")
        .ok_or_else(|| Failure::permanent("No replacement video saved"))?;
    if !current.verified
        || current.id != job.fingerprint
        || e.media
            .get("video")
            .is_none_or(|m| m.identity != current.identity)
    {
        return Err(Failure::waiting(
            "Waiting for the current replacement upload",
        ));
    }
    youtube_video_access(state, &current.id).await?;
    let url = format!(
        "https://www.googleapis.com/youtube/v3/videos?part=status,processingDetails&id={}",
        urlencoding::encode(&current.id)
    );
    let checked = json_request(state, "youtube", reqwest::Method::GET, &url, None).await?;
    match checked["items"][0]["processingDetails"]["processingStatus"].as_str() {
        Some("succeeded") => {}
        Some("failed" | "terminated") => {
            return Err(Failure::permanent(
                "Replacement processing failed. Original video retained.",
            ))
        }
        _ => return Err(Failure::waiting(
            "Waiting for YouTube to finish processing the replacement. Original video retained.",
        )),
    }
    let thumbnail_ready = e.media.get("thumbnail").is_some_and(|m| {
        e.operations.get("youtubeThumbnail").is_some_and(|op| {
            op.status == "Synchronized"
                && op.fingerprint == fingerprint(&(&current.id, &m.identity))
        })
    });
    if !thumbnail_ready {
        return Err(Failure::waiting(
            "Waiting for the replacement thumbnail before deleting the original video",
        ));
    }
    if !e.operations.get("youtubeMetadata").is_some_and(|op| {
        matches!(op.status.as_str(), "Scheduled" | "Synchronized")
            && Some(op.fingerprint.clone())
                == crate::sync::current_fingerprint(&e, &settings, "youtubeMetadata")
    }) {
        return Err(Failure::waiting(
            "Waiting for replacement metadata and schedule before deleting the original video",
        ));
    }
    check_metadata(state, &e, job).await?;
    if e.remote.contains_key("squarespace")
        && !e.operations.get("squarespace").is_some_and(|op| {
            matches!(op.status.as_str(), "Scheduled" | "Synchronized")
                && op.fingerprint == super::squarespace_plan::draft_fingerprint(&e, &settings)
        })
    {
        return Err(Failure::waiting(
            "Waiting for the website to use the replacement video before deleting the original",
        ));
    }
    if e.remote.contains_key("squarespace") {
        state.squarespace.verify_video_link(&e, &settings).await?;
    }
    let (access, channel) = youtube_access(state).await?;
    for id in replacement_sources(current) {
        let disposition = cleanup_youtube_video(
            &state.http,
            &access,
            "https://www.googleapis.com/youtube/v3",
            &id,
            &channel,
        )
        .await?;
        let notice = if disposition == "deleted" {
            None
        } else {
            Some(replacement_notice(&id, disposition))
        };
        state.db.update(&e.id, |episode| {
            if let Some(resource) = episode.remote.get_mut("youtube") {
                if let Some(old) = resource.find_mut(&id) {
                    old.youtube_cleanup_status = Some(disposition.into());
                    if disposition == "deleted" {
                        old.deleted_at = Some(Utc::now().to_rfc3339());
                    }
                }
                if let Some(notice) = &notice {
                    resource.youtube_notice = Some(notice.clone());
                }
            }
            Ok(())
        })?;
        state.db.record_sync(job, "replacement_cleanup", json!({"videoId":id,"replacementId":current.id,"disposition":disposition,"notice":notice}));
    }
    Ok(())
}

#[cfg(test)]
mod replacement_tests {
    use super::*;
    use crate::integrations::torah_anytime::tests::{http_fixture, Reply};
    fn reply(method: &'static str, path: &str, status: u16, body: Value) -> Reply {
        Reply {
            method,
            path: path.into(),
            status,
            body: if status == 204 {
                String::new()
            } else {
                body.to_string()
            },
            bearer: Some("fixture-token"),
            expected: None,
        }
    }
    #[tokio::test]
    async fn public_unlisted_private_unscheduled_and_missing_videos_never_send_delete() {
        for (status, expected) in [
            (
                json!({"privacyStatus":"public","publishAt":"2099-01-01T00:00:00Z"}),
                "retained",
            ),
            (
                json!({"privacyStatus":"unlisted","publishAt":"2099-01-01T00:00:00Z"}),
                "retained",
            ),
            (json!({"privacyStatus":"private"}), "retained"),
            (
                json!({"privacyStatus":"private","publishAt":"2000-01-01T00:00:00Z"}),
                "retained",
            ),
            (
                json!({"privacyStatus":"private","publishAt":"invalid"}),
                "retained",
            ),
            (Value::Null, "notFound"),
        ] {
            let items = if status.is_null() {
                json!([])
            } else {
                json!([{"id":"old","snippet":{"channelId":"channel"},"status":status}])
            };
            let (api, server) = http_fixture(vec![reply(
                "GET",
                "/videos?part=snippet%2Cstatus&id=old",
                200,
                json!({"items":items}),
            )])
            .await;
            let disposition = cleanup_youtube_video(
                &reqwest::Client::new(),
                "fixture-token",
                &api,
                "old",
                "channel",
            )
            .await
            .unwrap();
            assert_eq!(disposition, expected);
            let notice = replacement_notice("old", disposition);
            assert!(notice.contains(if expected == "notFound" {
                "not found"
            } else {
                "no longer scheduled"
            }));
            server.await.unwrap();
        }
    }
    #[tokio::test]
    async fn scheduled_video_is_deleted_and_delete_404_is_reported_as_missing() {
        for (status, expected) in [(204, "deleted"), (404, "notFound")] {
            let (api, server) = http_fixture(vec![
                reply("GET", "/videos?part=snippet%2Cstatus&id=old", 200, json!({"items":[{"id":"old","snippet":{"channelId":"channel"},"status":{"privacyStatus":"private","publishAt":"2099-01-01T00:00:00Z"}}]})),
                reply("DELETE", "/videos?id=old", status, json!({})),
            ]).await;
            assert_eq!(
                cleanup_youtube_video(
                    &reqwest::Client::new(),
                    "fixture-token",
                    &api,
                    "old",
                    "channel"
                )
                .await
                .unwrap(),
                expected
            );
            server.await.unwrap();
        }
    }
    #[tokio::test]
    async fn lookup_failure_or_wrong_channel_never_authorizes_delete() {
        for (status, body) in [
            (403, json!({})),
            (200, json!({})),
            (
                200,
                json!({"items":[{"snippet":{"channelId":"other"},"status":{"privacyStatus":"private","publishAt":"2099-01-01T00:00:00Z"}}]}),
            ),
        ] {
            let (api, server) = http_fixture(vec![reply(
                "GET",
                "/videos?part=snippet%2Cstatus&id=old",
                status,
                body,
            )])
            .await;
            assert!(cleanup_youtube_video(
                &reqwest::Client::new(),
                "fixture-token",
                &api,
                "old",
                "channel"
            )
            .await
            .is_err());
            server.await.unwrap();
        }
    }
    #[test]
    fn cleanup_excludes_current_deleted_and_duplicate_ids_but_walks_history() {
        let resource = Resource {
            id: "current".into(),
            previous: vec![
                Resource {
                    id: "old".into(),
                    previous: vec![Resource {
                        id: "older".into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                Resource {
                    id: "old".into(),
                    ..Default::default()
                },
                Resource {
                    id: "deleted".into(),
                    deleted_at: Some("done".into()),
                    ..Default::default()
                },
                Resource {
                    id: "retained".into(),
                    youtube_cleanup_status: Some("retained".into()),
                    ..Default::default()
                },
                Resource {
                    id: "current".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        assert_eq!(replacement_sources(&resource), vec!["old", "older"]);
        // Old saved records deserialize without replacement notification data.
        let mut serialized = serde_json::to_value(&resource).unwrap();
        serialized.as_object_mut().unwrap().remove("youtubeNotice");
        let restored: Resource = serde_json::from_value(serialized).unwrap();
        assert!(restored.youtube_notice.is_none());
    }
}

// Only an explicit, future YouTube schedule permits deletion.
fn replacement_disposition(
    value: &Value,
    now: chrono::DateTime<Utc>,
) -> Outcome<Option<&'static str>> {
    let items = value["items"]
        .as_array()
        .ok_or_else(|| Failure::permanent("Invalid YouTube video lookup. No video was deleted."))?;
    let Some(video) = items.first() else {
        return Ok(Some("notFound"));
    };
    let scheduled = video["status"]["privacyStatus"] == "private"
        && video["status"]["publishAt"]
            .as_str()
            .and_then(|when| chrono::DateTime::parse_from_rfc3339(when).ok())
            .is_some_and(|when| when > now);
    Ok(if scheduled { None } else { Some("retained") })
}
fn replacement_notice(id: &str, disposition: &str) -> String {
    if disposition == "notFound" {
        format!("Old YouTube video {id} was not deleted because it was not found. The replacement upload can continue.")
    } else {
        format!("Old YouTube video {id} is no longer scheduled and was not deleted. The replacement upload can continue.")
    }
}
async fn cleanup_youtube_video(
    http: &reqwest::Client,
    access: &str,
    api: &str,
    id: &str,
    channel: &str,
) -> Outcome<&'static str> {
    let url = format!("{api}/videos");
    let response = super::response(
        http.get(&url)
            .query(&[("part", "snippet,status"), ("id", id)])
            .bearer_auth(access)
            .send()
            .await,
    )
    .await?;
    let value: Value = response
        .json()
        .await
        .map_err(|_| Failure::permanent("Invalid YouTube video response. No video was deleted."))?;
    if let Some(disposition) = replacement_disposition(&value, Utc::now())? {
        return Ok(disposition);
    }
    require_video_channel(&value["items"][0], channel)?;
    let response = http
        .delete(&url)
        .query(&[("id", id)])
        .bearer_auth(access)
        .send()
        .await
        .map_err(|_| {
            Failure::transient(
                "YouTube deletion response was interrupted. Retry cleanup to check the old video.",
            )
        })?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok("notFound");
    }
    super::response(Ok(response)).await?;
    Ok("deleted")
}

/// Missing/default rotation represents an unrotated stream. Explicit unknown
/// rotations remain unclassifiable and are retained for a later metadata retry.
fn stream_rotation(stream: &Value) -> Option<&str> {
    match &stream["rotation"] {
        Value::Null => Some("none"),
        Value::String(rotation) => match rotation.as_str() {
            "" | "none" => Some("none"),
            "clockwise" | "counterClockwise" | "upsideDown" => Some(rotation.as_str()),
            _ => None,
        },
        _ => None,
    }
}
pub(crate) fn vertical_dimensions(stream: &Value) -> Option<(u32, u32)> {
    let mut width = u32::try_from(stream["widthPixels"].as_u64()?).ok()?;
    let mut height = u32::try_from(stream["heightPixels"].as_u64()?).ok()?;
    match stream_rotation(stream)? {
        "clockwise" | "counterClockwise" => std::mem::swap(&mut width, &mut height),
        _ => {}
    }
    (width > 0 && height > width).then_some((width, height))
}
fn recent_public_short(
    v: &Value,
    since: chrono::DateTime<Utc>,
    until: chrono::DateTime<Utc>,
) -> bool {
    v["status"]["privacyStatus"] == "public"
        && v["snippet"]["publishedAt"]
            .as_str()
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
            .is_some_and(|date| date >= since && date <= until)
}
fn classify_short(
    v: &Value,
    channel: &str,
    since: chrono::DateTime<Utc>,
    until: chrono::DateTime<Utc>,
) -> Result<Option<crate::shorts::Short>> {
    if !recent_public_short(v, since, until) {
        return Ok(None);
    }
    require_video_channel(v, channel).map_err(|e| e.message)?;
    let id = v["id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or("YouTube video has no identifier")?;
    let title = v["snippet"]["title"]
        .as_str()
        .filter(|title| !title.trim().is_empty())
        .unwrap_or("Untitled video");
    let published_at = v["snippet"]["publishedAt"]
        .as_str()
        .unwrap_or("unknown date");
    let label = format!("YouTube video {id} — {title} (published {published_at})");
    let stream = v["fileDetails"]["videoStreams"]
        .as_array()
        .and_then(|v| v.first())
        .ok_or_else(|| format!("{label}: original video stream metadata is unavailable."))?;
    if stream["widthPixels"]
        .as_u64()
        .is_none_or(|n| n == 0 || n > u32::MAX as u64)
        || stream["heightPixels"]
            .as_u64()
            .is_none_or(|n| n == 0 || n > u32::MAX as u64)
    {
        return Err(format!(
            "{label}: original width/height is missing or invalid (width={}, height={}).",
            stream["widthPixels"]
                .as_u64()
                .map(|n| n.to_string())
                .unwrap_or_else(|| "missing".into()),
            stream["heightPixels"]
                .as_u64()
                .map(|n| n.to_string())
                .unwrap_or_else(|| "missing".into())
        ));
    }
    if stream_rotation(stream).is_none() {
        return Err(format!(
            "{label}: rotation is unsupported; see video_classified in sync diagnostics."
        ));
    }
    Ok(
        vertical_dimensions(stream).map(|(width, height)| crate::shorts::Short {
            id: id.into(),
            title: v["snippet"]["title"]
                .as_str()
                .unwrap_or("Untitled Short")
                .into(),
            published_at: v["snippet"]["publishedAt"]
                .as_str()
                .unwrap_or_default()
                .into(),
            width,
            height,
            status: "pending".into(),
            ..Default::default()
        }),
    )
}
#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ShortsDiscovery {
    pub pages_scanned: usize,
    pub uploads_seen: usize,
    pub candidates: usize,
    pub vertical: usize,
    pub excluded: usize,
    pub deferred: usize,
    pub already_known: usize,
    #[serde(skip)]
    pub first_error: Option<String>,
}
/// Only selected scalar metadata is logged. No provider bodies, tokens, URLs,
/// thumbnail maps, descriptions, or original filenames enter diagnostics.
fn short_metadata_diagnostic(video: &Value) -> Value {
    let stream = &video["fileDetails"]["videoStreams"][0];
    json!({"title":video["snippet"]["title"].as_str(),
        "publishedAt":video["snippet"]["publishedAt"].as_str(),
        "privacyStatus":video["status"]["privacyStatus"].as_str(),
        "fileDetailsPresent":video["fileDetails"].is_object(),
        "videoStreamCount":video["fileDetails"]["videoStreams"].as_array().map(Vec::len),
        "width":stream["widthPixels"].as_u64(),"height":stream["heightPixels"].as_u64(),
        "rotation":stream["rotation"].as_str(),"effectiveRotation":stream_rotation(stream),
        "rotationDefaulted":stream["rotation"].is_null() || stream["rotation"] == "",
        "aspectRatio":stream["aspectRatio"].as_f64(),
        "processingStatus":video["processingDetails"]["processingStatus"].as_str(),
        "fileDetailsAvailability":video["processingDetails"]["fileDetailsAvailability"].as_str()})
}
fn collect_short_batch(
    db: &crate::storage::Database,
    videos: &[Value],
    channel: &str,
    since: chrono::DateTime<Utc>,
    until: chrono::DateTime<Utc>,
    known: &mut std::collections::HashSet<String>,
    report: &mut ShortsDiscovery,
) -> Result<()> {
    for video in videos {
        let id = video["id"].as_str();
        // Re-read manual decisions because the user can ignore during a request.
        if db
            .shorts()?
            .iter()
            .any(|s| Some(s.id.as_str()) == id && s.status == "ignored")
        {
            report.already_known += 1;
            continue;
        }
        let mut details = short_metadata_diagnostic(video);
        match classify_short(video, channel, since, until) {
            Ok(Some(short)) => {
                if known.insert(short.id.clone()) {
                    db.save_discovery_short(&short)?;
                    report.vertical += 1;
                    details["decision"] = json!("vertical");
                } else {
                    report.already_known += 1;
                    details["decision"] = json!("already_discovered");
                }
            }
            Ok(None) => {
                if let Some(id) = id {
                    db.remove_unresolved_short(id)?;
                }
                report.excluded += 1;
                details["decision"] = json!(if !recent_public_short(video, since, until) {
                    "not_public_or_outside_window"
                } else {
                    "horizontal_or_square"
                });
            }
            Err(error) => {
                if let Some(id) = id {
                    db.save_discovery_short(&crate::shorts::Short {
                        id: id.into(),
                        title: video["snippet"]["title"]
                            .as_str()
                            .unwrap_or("Untitled video")
                            .into(),
                        published_at: video["snippet"]["publishedAt"]
                            .as_str()
                            .unwrap_or_default()
                            .into(),
                        status: "metadata_pending".into(),
                        last_error: Some(error.clone()),
                        ..Default::default()
                    })?;
                }
                report.deferred += 1;
                if report.first_error.is_none() {
                    report.first_error = Some(error.clone());
                }
                details["decision"] = json!("metadata_deferred");
                details["error"] = json!(error);
            }
        }
        db.record_shorts(id, "video_classified", details);
    }
    Ok(())
}
async fn shorts_get(
    state: &AppState,
    access: &str,
    resource: &str,
    query: &[(&str, &str)],
) -> Result<Value> {
    if !auth::ready() {
        return Err("Unlock the credential vault to discover Shorts".into());
    }
    let started = tokio::time::Instant::now();
    state.db.record_shorts(None, "youtube_request_started", json!({"resource":resource,"part":query.iter().find(|(key,_)| *key == "part").map(|(_,value)| *value)}));
    let response = state
        .http
        .get(format!("https://www.googleapis.com/youtube/v3/{resource}"))
        .bearer_auth(access)
        .query(query)
        .timeout(std::time::Duration::from_secs(60))
        .send()
        .await;
    let status = response.as_ref().ok().map(|r| r.status().as_u16());
    let result: Result<Value> = async {
        super::response(response)
            .await
            .map_err(|e| e.message)?
            .json()
            .await
            .map_err(|_| "Invalid YouTube discovery response".into())
    }
    .await;
    state.db.record_shorts(None, "youtube_request_finished", json!({"resource":resource,"httpStatus":status,"durationMs":started.elapsed().as_millis() as u64,"success":result.is_ok(),"items":result.as_ref().ok().and_then(|v| v["items"].as_array()).map(Vec::len),"error":result.as_ref().err()}));
    result
}
pub(crate) async fn discover_shorts(
    state: &AppState,
    since: chrono::DateTime<Utc>,
    until: chrono::DateTime<Utc>,
) -> Result<ShortsDiscovery> {
    let (access, channel) = youtube_access(state).await.map_err(|e| e.message)?;
    state.db.record_shorts(
        None,
        "youtube_channel_verified",
        json!({"channelId":channel}),
    );
    let channels = shorts_get(
        state,
        &access,
        "channels",
        &[("part", "contentDetails"), ("id", &channel)],
    )
    .await?;
    let uploads = channels["items"][0]["contentDetails"]["relatedPlaylists"]["uploads"]
        .as_str()
        .ok_or("YouTube uploads playlist unavailable")?;
    let mut page = String::new();
    let mut report = ShortsDiscovery::default();
    let mut known: std::collections::HashSet<String> = state
        .db
        .shorts()?
        .into_iter()
        .filter(|s| s.status != "metadata_pending")
        .map(|s| s.id)
        .collect();
    loop {
        let playlist = shorts_get(
            state,
            &access,
            "playlistItems",
            &[
                ("part", "contentDetails"),
                ("playlistId", uploads),
                ("maxResults", "50"),
                ("pageToken", &page),
            ],
        )
        .await?;
        let entries = playlist["items"]
            .as_array()
            .ok_or("YouTube playlist items missing")?;
        report.pages_scanned += 1;
        report.uploads_seen += entries.len();
        let ids = entries
            .iter()
            .filter(|v| {
                v["contentDetails"]["videoPublishedAt"]
                    .as_str()
                    .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                    .is_none_or(|date| date >= since && date <= until)
            })
            .filter_map(|v| v["contentDetails"]["videoId"].as_str())
            .filter(|id| {
                if known.contains(*id) {
                    report.already_known += 1;
                    false
                } else {
                    true
                }
            })
            .collect::<Vec<_>>();
        report.candidates += ids.len();
        // Scan every playlist page: old private uploads can become public away
        // from page one. Filter by the video's publication time, not playlist-add time.
        if !ids.is_empty() {
            let ids = ids.join(",");
            let details = shorts_get(
                state,
                &access,
                "videos",
                &[
                    ("part", "snippet,status,fileDetails,processingDetails"),
                    ("id", &ids),
                ],
            )
            .await?;
            collect_short_batch(
                &state.db,
                details["items"]
                    .as_array()
                    .ok_or("YouTube video details missing")?,
                &channel,
                since,
                until,
                &mut known,
                &mut report,
            )?;
        }
        // Persist each healthy record as it is found; a later metadata/network
        // failure cannot discard other Shorts or advance past unresolved items.
        state.db.set_shorts_meta(
            "summary",
            &serde_json::to_string(&report).map_err(|_| "Cannot save Shorts discovery summary")?,
        )?;
        state.db.set_shorts_meta(
            "progress",
            &format!(
                "Checked {} uploads across {} page(s); found {} new vertical video(s).",
                report.uploads_seen, report.pages_scanned, report.vertical
            ),
        )?;
        state.db.record_shorts(
            None,
            "discovery_page",
            serde_json::to_value(&report).unwrap_or_default(),
        );
        let _ = state.handle.emit("shorts-changed", ());
        match playlist["nextPageToken"].as_str() {
            Some(token) => page = token.into(),
            None => break,
        }
    }
    Ok(report)
}

#[cfg(test)]
mod shorts_discovery_tests {
    use super::*;
    #[test]
    fn classifies_effective_dimensions_in_all_rotations_without_duration_rules() {
        for (width, height, rotation, expected) in [
            (720, 1280, "none", Some((720, 1280))),
            (720, 1280, "upsideDown", Some((720, 1280))),
            (1920, 1080, "clockwise", Some((1080, 1920))),
            (1920, 1080, "counterClockwise", Some((1080, 1920))),
            (720, 1280, "clockwise", None),
            (1280, 720, "none", None),
            (720, 720, "none", None),
            (0, 720, "none", None),
            (720, 1280, "other", None),
        ] {
            assert_eq!(
                vertical_dimensions(
                    &json!({"widthPixels":width,"heightPixels":height,"rotation":rotation})
                ),
                expected
            );
        }
    }
    #[test]
    fn omitted_rotation_is_not_a_batch_stopping_error() {
        assert_eq!(
            vertical_dimensions(&json!({"widthPixels":720,"heightPixels":1280})),
            Some((720, 1280))
        );
        assert_eq!(
            vertical_dimensions(&json!({"widthPixels":1280,"heightPixels":720,"rotation":""})),
            None
        );
        assert_eq!(
            vertical_dimensions(&json!({"widthPixels":720,"heightPixels":1280,"rotation":"other"})),
            None
        );
    }
    #[test]
    fn malformed_metadata_does_not_discard_healthy_shorts_and_logs_the_exact_fields() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::storage::Database::open(&dir.path().join("test.sqlite")).unwrap();
        let now = Utc::now();
        let since = now - chrono::Duration::days(7);
        let valid = json!({"id":"good","snippet":{"channelId":"owner","title":"Vertical","publishedAt":now.to_rfc3339(),"description":"private-description-sentinel","thumbnails":{"maxres":{"url":"private-thumbnail-url-sentinel"}}},"status":{"privacyStatus":"public"},"fileDetails":{"fileName":"private-source-name-sentinel","videoStreams":[{"widthPixels":720,"heightPixels":1280}]}});
        let mut invalid = valid.clone();
        invalid["id"] = json!("bad");
        invalid["fileDetails"]["videoStreams"][0]["widthPixels"] = Value::Null;
        let mut report = ShortsDiscovery::default();
        let mut known = std::collections::HashSet::new();
        collect_short_batch(
            &db,
            &[invalid, valid.clone()],
            "owner",
            since,
            now,
            &mut known,
            &mut report,
        )
        .unwrap();
        assert_eq!(report.vertical, 1);
        assert_eq!(report.deferred, 1);
        assert!(report.first_error.as_ref().unwrap().contains("video bad"));
        assert_eq!(db.shorts().unwrap().len(), 2);
        collect_short_batch(&db, &[valid], "owner", since, now, &mut known, &mut report).unwrap();
        assert_eq!(db.shorts().unwrap().len(), 2);
        let export = db.sync_diagnostics().unwrap();
        assert_eq!(
            export["events"][0]["details"]["status"]["decision"],
            "metadata_deferred"
        );
        assert!(export["events"][0]["details"]["status"]["width"].is_null());
        assert_eq!(
            export["events"][1]["details"]["status"]["effectiveRotation"],
            "none"
        );
        for secret in [
            "private-description-sentinel",
            "private-thumbnail-url-sentinel",
            "private-source-name-sentinel",
        ] {
            assert!(!export.to_string().contains(secret));
        }
    }
    #[test]
    fn unresolved_videos_recover_or_remain_ignored_across_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.sqlite");
        let db = crate::storage::Database::open(&path).unwrap();
        let now = Utc::now();
        let since = now - chrono::Duration::days(7);
        let mut video = json!({"id":"blocked","snippet":{"channelId":"owner","title":"Waiting video","publishedAt":now.to_rfc3339()},"status":{"privacyStatus":"public"}});
        let mut report = ShortsDiscovery::default();
        collect_short_batch(
            &db,
            &[video.clone()],
            "owner",
            since,
            now,
            &mut Default::default(),
            &mut report,
        )
        .unwrap();
        assert_eq!(db.shorts().unwrap()[0].status, "metadata_pending");
        assert_eq!(report.deferred, 1);
        db.ignore_short("blocked").unwrap();
        drop(db);
        let db = crate::storage::Database::open(&path).unwrap();
        let mut report = ShortsDiscovery::default();
        collect_short_batch(
            &db,
            &[video.clone()],
            "owner",
            since,
            now,
            &mut Default::default(),
            &mut report,
        )
        .unwrap();
        assert_eq!(report.deferred, 0);
        assert_eq!(db.shorts().unwrap()[0].status, "ignored");
        // Even a late discovery write cannot overwrite the manual decision.
        db.save_discovery_short(&crate::shorts::Short {
            id: "blocked".into(),
            status: "metadata_pending".into(),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(db.shorts().unwrap()[0].status, "ignored");
        video["id"] = json!("recovering");
        collect_short_batch(
            &db,
            &[video.clone()],
            "owner",
            since,
            now,
            &mut Default::default(),
            &mut report,
        )
        .unwrap();
        video["fileDetails"] = json!({"videoStreams":[{"widthPixels":720,"heightPixels":1280}]});
        collect_short_batch(
            &db,
            &[video],
            "owner",
            since,
            now,
            &mut Default::default(),
            &mut report,
        )
        .unwrap();
        let recovered = db
            .shorts()
            .unwrap()
            .into_iter()
            .find(|s| s.id == "recovering")
            .unwrap();
        assert_eq!(recovered.status, "pending");
        assert_eq!(recovered.width, 720);
        assert!(db.ignore_short("recovering").is_err());
    }
    #[test]
    fn discovery_filters_publication_time_privacy_and_owner_and_requires_metadata() {
        let until = chrono::DateTime::parse_from_rfc3339("2026-12-31T20:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let since = until - chrono::Duration::days(7);
        let original = json!({"id":"video-id", "snippet":{"channelId":"owner","title":"No hashtag required","publishedAt":until.to_rfc3339()},"status":{"privacyStatus":"public"},"fileDetails":{"videoStreams":[{"widthPixels":720,"heightPixels":1280,"rotation":"none"}]},"contentDetails":{"duration":"PT2H"}});
        let short = classify_short(&original, "owner", since, until)
            .unwrap()
            .unwrap();
        assert_eq!(short.id, "video-id");
        assert_eq!(short.status, "pending");
        for (privacy, date) in [
            ("private", until),
            ("unlisted", until),
            ("public", since - chrono::Duration::seconds(1)),
            ("public", until + chrono::Duration::seconds(1)),
        ] {
            let mut v = original.clone();
            v["status"]["privacyStatus"] = json!(privacy);
            v["snippet"]["publishedAt"] = json!(date.to_rfc3339());
            assert!(classify_short(&v, "owner", since, until).unwrap().is_none());
        }
        assert!(classify_short(&original, "another-owner", since, until).is_err());
        let mut missing = original.clone();
        missing["fileDetails"] = Value::Null;
        let error = classify_short(&missing, "owner", since, until).unwrap_err();
        assert!(error.contains("video-id"));
        assert!(error.contains("No hashtag required"));
        assert!(error.contains("published 2026-12-31T20:00:00+00:00"));
        // After extended downtime, the last successful poll is the lower bound.
        let mut older = original;
        older["snippet"]["publishedAt"] = json!((until - chrono::Duration::days(25)).to_rfc3339());
        assert!(
            classify_short(&older, "owner", until - chrono::Duration::days(30), until)
                .unwrap()
                .is_some()
        );
    }
}
