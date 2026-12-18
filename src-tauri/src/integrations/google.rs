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
    let r = super::response(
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
    let r = super::response(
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
    if let Some(wanted) = &e.publish_at {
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
        e.publish_at.clone()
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
        if video["status"]["privacyStatus"] == "public" {
            return Err(Failure::permanent(
                "Video is already public; review in YouTube Studio",
            ));
        }
        if video["processingDetails"]["processingStatus"] != "succeeded" {
            return Err(Failure::waiting(
                "YouTube is still processing; the schedule will be applied automatically",
            ));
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
    if let Some(when) = &schedule {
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

pub async fn cleanup_after_torah(state: &AppState, job: &mut Job, e: &Episode) -> Outcome<()> {
    let resource=submitted_drive_video(e).ok_or_else(||Failure::permanent("Drive cleanup requires a confirmed Torah Anytime submission and its matching video record."))?;
    if resource.deleted_at.is_some() {
        return Ok(());
    }
    let access = token(state, "drive").await?;
    cleanup_drive_video(
        &state.http,
        &access,
        "https://www.googleapis.com/drive/v3",
        &state.db,
        job,
        e,
    )
    .await
}

async fn cleanup_drive_video(
    http: &reqwest::Client,
    access: &str,
    api: &str,
    db: &crate::storage::Database,
    job: &mut Job,
    e: &Episode,
) -> Outcome<()> {
    let resource=submitted_drive_video(e).ok_or_else(||Failure::permanent("Drive cleanup requires a confirmed Torah Anytime submission and its matching video record."))?;
    if resource.deleted_at.is_some() {
        return Ok(());
    }
    let file_id = resource.id.clone();
    if job.operation != "driveVideoCleanup" || job.fingerprint != file_id {
        return Err(Failure::permanent(
            "Cleanup job does not match the submitted Drive video. No file was deleted.",
        ));
    }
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
    let requested = job
        .result
        .as_ref()
        .is_some_and(|v| v["deleteRequested"] == true && v["fileId"].as_str() == Some(&file_id));
    if metadata.status() == reqwest::StatusCode::NOT_FOUND {
        if requested {
            return record_drive_video_deleted(db, &e.id, &file_id);
        }
        return Err(Failure::permanent("The submitted Drive video could not be found. Verify the connected Drive account and file access before retrying cleanup."));
    }
    let metadata = super::response(Ok(metadata)).await?;
    let metadata: Value = metadata.json().await.map_err(|_| {
        Failure::permanent("Drive returned invalid cleanup metadata. No file was deleted.")
    })?;
    if metadata["id"].as_str() != Some(&file_id)
        || metadata["appProperties"]["episodeId"].as_str() != Some(&e.id)
        || metadata["appProperties"]["kind"] != "video"
        || !metadata["mimeType"]
            .as_str()
            .is_some_and(|mime| mime.starts_with("video/"))
    {
        return Err(Failure::permanent("Drive ownership/type metadata does not match this episode's staged video. No file was deleted."));
    }
    job.result = Some(json!({"fileId":file_id,"deleteRequested":true}));
    db.save_job(job)?;
    // files.delete permanently removes only this ID. Never empty the user's Trash.
    let response=http.delete(&file_url).bearer_auth(access).timeout(std::time::Duration::from_secs(30)).send().await.map_err(|_|Failure::transient("Drive deletion response was interrupted. Retry cleanup to check the same file; the lecture will not be resubmitted."))?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return record_drive_video_deleted(db, &e.id, &file_id);
    }
    super::response(Ok(response)).await?;
    let checked=http.get(format!("{file_url}&fields=id")).bearer_auth(access).timeout(std::time::Duration::from_secs(30)).send().await.map_err(|_|Failure::transient("Drive deletion was accepted, but verification failed. Retry cleanup without resubmitting the lecture."))?;
    if checked.status() != reqwest::StatusCode::NOT_FOUND {
        super::response(Ok(checked)).await?;
        return Err(Failure::transient("The Drive video is still accessible. Retry its cleanup operation; the lecture is already submitted."));
    }
    record_drive_video_deleted(db, &e.id, &file_id)
}
fn record_drive_video_deleted(
    db: &crate::storage::Database,
    episode_id: &str,
    file_id: &str,
) -> Outcome<()> {
    db.update(episode_id, |e| {
        let resource = e
            .remote
            .get_mut("driveVideo")
            .and_then(|r| r.find_mut(file_id))
            .ok_or("The deleted Drive video's local record is missing.")?;
        resource.deleted_at = Some(Utc::now().to_rfc3339());
        resource.shared = false;
        Ok(())
    })?;
    Ok(())
}

#[cfg(test)]
mod cleanup_tests {
    use super::*;
    use crate::{
        integrations::torah_anytime::tests::{http_fixture, Reply},
        storage::Database,
    };
    const META: &str = "/files/drive-video?supportsAllDrives=true&fields=id,mimeType,appProperties";
    const FILE: &str = "/files/drive-video?supportsAllDrives=true";
    const VERIFY: &str = "/files/drive-video?supportsAllDrives=true&fields=id";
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
    fn metadata(e: &Episode) -> Value {
        json!({"id":"drive-video","mimeType":"video/mp4","appProperties":{"episodeId":e.id,"kind":"video"}})
    }
    fn prepared() -> (tempfile::TempDir, Database, Episode, Job) {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().join("db")).unwrap();
        let mut e = Episode::new("qa", None, "America/New_York").unwrap();
        e.media.insert(
            "video".into(),
            Media {
                identity: "selected-video".into(),
                ..Default::default()
            },
        );
        e.remote.insert(
            "driveVideo".into(),
            Resource {
                id: "drive-video".into(),
                identity: "selected-video".into(),
                episode_id: e.id.clone(),
                verified: true,
                shared: true,
                url: "https://drive.google.com/file/d/drive-video/view".into(),
                ..Default::default()
            },
        );
        e.remote.insert(
            "driveThumbnail".into(),
            Resource {
                id: "drive-thumbnail".into(),
                ..Default::default()
            },
        );
        e.torah_submission = Some(TorahSubmission {
            snapshot: TorahSnapshot {
                title: "Submitted title".into(),
                description: String::new(),
                publication: None,
                recorded_at: None,
                timezone: e.timezone.clone(),
                config: TorahConfig::default(),
                upload_id: "7".into(),
                drive_video_id: "drive-video".into(),
                thumbnail: Media::default(),
            },
            stage: "Submitted".into(),
            lecture_id: Some("22".into()),
            requested_at: Utc::now().to_rfc3339(),
            submitted_at: Some(Utc::now().to_rfc3339()),
        });
        e.submitted = Some(json!({"lectureId":"22"}));
        db.insert(&e).unwrap();
        db.queue(&e, "driveVideoCleanup", "drive-video".into())
            .unwrap();
        let job = db.claim().unwrap().unwrap();
        (dir, db, e, job)
    }
    async fn cleanup(api: &str, db: &Database, job: &mut Job, e: &Episode) -> Outcome<()> {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        cleanup_drive_video(&client, "fixture-token", api, db, job, e).await
    }
    #[tokio::test]
    async fn permanently_deletes_only_submitted_video_then_prevents_reupload() {
        let (_dir, db, e, mut job) = prepared();
        let (api, server) = http_fixture(vec![
            reply("GET", META, 200, metadata(&e)),
            reply("DELETE", FILE, 204, Value::Null),
            reply("GET", VERIFY, 404, json!({})),
        ])
        .await;
        cleanup(&api, &db, &mut job, &e).await.unwrap();
        let saved = db.get(&e.id).unwrap();
        assert!(saved.remote["driveVideo"].deleted_at.is_some());
        assert_eq!(saved.remote["driveThumbnail"].id, "drive-thumbnail");
        assert!(saved.submitted.is_some());
        assert_eq!(saved.torah_submission.as_ref().unwrap().stage, "Submitted");
        let operations = crate::sync::automatic_operations(&saved, &Settings::default());
        for operation in [
            "driveVideo",
            "driveVideoSharing",
            "torahIngest",
            "torahSubmit",
            "driveVideoCleanup",
        ] {
            assert!(!operations.contains(&operation));
        }
        assert!(!torah_preview(&saved, &Settings::default())
            .changed_fields
            .contains(&"video".into()));
        assert!(!torah_preview(&saved, &Settings::default())
            .reasons
            .iter()
            .any(|reason| reason.contains("Wait for")));
        server.await.unwrap();
    }
    #[tokio::test]
    async fn cannot_delete_before_final_publish_succeeds() {
        let (_dir, db, mut e, mut job) = prepared();
        let (api, server) = http_fixture(vec![]).await;
        for stage in ["Authorized", "Lecture created", "Publishing"] {
            e.torah_submission.as_mut().unwrap().stage = stage.into();
            assert!(cleanup(&api, &db, &mut job, &e).await.is_err());
            assert!(!crate::sync::automatic_operations(&e, &Settings::default())
                .contains(&"driveVideoCleanup"));
        }
        server.await.unwrap();
    }
    #[tokio::test]
    async fn deletes_snapshot_video_and_preserves_a_new_replacement() {
        let (_dir, db, mut e, mut job) = prepared();
        let old = e.remote["driveVideo"].clone();
        e.remote.insert(
            "driveVideo".into(),
            Resource {
                id: "replacement".into(),
                identity: "new-video".into(),
                episode_id: e.id.clone(),
                verified: true,
                shared: true,
                previous: vec![old],
                ..Default::default()
            },
        );
        db.update(&e.id, |current| {
            *current = e.clone();
            Ok(())
        })
        .unwrap();
        let (api, server) = http_fixture(vec![
            reply("GET", META, 200, metadata(&e)),
            reply("DELETE", FILE, 204, Value::Null),
            reply("GET", VERIFY, 404, json!({})),
        ])
        .await;
        cleanup(&api, &db, &mut job, &e).await.unwrap();
        let saved = db.get(&e.id).unwrap();
        assert_eq!(saved.remote["driveVideo"].id, "replacement");
        assert!(saved.remote["driveVideo"].deleted_at.is_none());
        assert!(saved.remote["driveVideo"].previous[0].deleted_at.is_some());
        server.await.unwrap();
    }
    #[tokio::test]
    async fn retry_after_ambiguous_delete_recognizes_absent_file_without_resubmission() {
        let (_dir, db, e, mut job) = prepared();
        let (api, server) = http_fixture(vec![
            reply("GET", META, 200, metadata(&e)),
            reply("DELETE", FILE, 503, json!({})),
            reply("GET", META, 404, json!({})),
        ])
        .await;
        let error = cleanup(&api, &db, &mut job, &e).await.unwrap_err();
        assert!(error.retryable);
        crate::jobs::complete(&mut job, Err(error));
        job.next_attempt = 0;
        db.save_job(&job).unwrap();
        let mut resumed = db.claim().unwrap().unwrap();
        assert_eq!(resumed.operation, "driveVideoCleanup");
        assert!(resumed.result.as_ref().unwrap()["deleteRequested"]
            .as_bool()
            .unwrap());
        cleanup(&api, &db, &mut resumed, &db.get(&e.id).unwrap())
            .await
            .unwrap();
        assert!(db.get(&e.id).unwrap().remote["driveVideo"]
            .deleted_at
            .is_some());
        assert!(db.get(&e.id).unwrap().submitted.is_some());
        server.await.unwrap();
    }
    #[tokio::test]
    async fn refuses_unrelated_or_nonvideo_file_even_if_id_matches() {
        for mismatch in ["episode", "kind", "folder"] {
            let (_dir, db, e, mut job) = prepared();
            let mut remote = metadata(&e);
            match mismatch {
                "episode" => remote["appProperties"]["episodeId"] = json!("different-episode"),
                "kind" => remote["appProperties"]["kind"] = json!("thumbnail"),
                _ => remote["mimeType"] = json!("application/vnd.google-apps.folder"),
            }
            let (api, server) = http_fixture(vec![reply("GET", META, 200, remote)]).await;
            assert!(cleanup(&api, &db, &mut job, &e)
                .await
                .unwrap_err()
                .message
                .contains("No file was deleted"));
            assert!(db.get(&e.id).unwrap().remote["driveVideo"]
                .deleted_at
                .is_none());
            server.await.unwrap();
        }
    }
    #[tokio::test]
    async fn deletion_failure_preserves_successful_submission_and_can_be_retried_alone() {
        let (_dir, db, e, mut job) = prepared();
        let (api, server) = http_fixture(vec![
            reply("GET", META, 200, metadata(&e)),
            reply("DELETE", FILE, 403, json!({})),
        ])
        .await;
        let error = cleanup(&api, &db, &mut job, &e).await.unwrap_err();
        assert!(!error.retryable);
        crate::jobs::complete(&mut job, Err(error));
        db.save_job(&job).unwrap();
        assert_eq!(
            db.get(&e.id).unwrap().torah_submission.unwrap().stage,
            "Submitted"
        );
        db.retry(&e.id, "driveVideoCleanup").unwrap();
        assert_eq!(db.claim().unwrap().unwrap().operation, "driveVideoCleanup");
        server.await.unwrap();
    }
    #[tokio::test]
    async fn already_recorded_deleted_video_does_not_send_another_request() {
        let (_dir, db, e, mut job) = prepared();
        record_drive_video_deleted(&db, &e.id, "drive-video").unwrap();
        let (api, server) = http_fixture(vec![]).await;
        cleanup(&api, &db, &mut job, &db.get(&e.id).unwrap())
            .await
            .unwrap();
        server.await.unwrap();
    }
    #[tokio::test]
    async fn missing_file_before_first_delete_requires_account_review() {
        let (_dir, db, e, mut job) = prepared();
        let (api, server) = http_fixture(vec![reply("GET", META, 404, json!({}))]).await;
        assert!(cleanup(&api, &db, &mut job, &e)
            .await
            .unwrap_err()
            .message
            .contains("connected Drive account"));
        assert!(db.get(&e.id).unwrap().remote["driveVideo"]
            .deleted_at
            .is_none());
        server.await.unwrap();
    }
    #[test]
    fn legacy_resource_without_deletion_field_still_loads() {
        let resource = Resource::default();
        let mut value = serde_json::to_value(resource).unwrap();
        value.as_object_mut().unwrap().remove("deletedAt");
        let decoded: Resource = serde_json::from_value(value).unwrap();
        assert!(decoded.deleted_at.is_none());
    }
}

#[cfg(test)]
mod channel_tests {
    use super::*;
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
