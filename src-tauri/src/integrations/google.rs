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
        ("prompt", "consent"),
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
        value["items"][0]["snippet"]["title"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| Failure::permanent("No YouTube channel was found"))
    } else {
        Ok(value["user"]["displayName"]
            .as_str()
            .unwrap_or("Google Drive")
            .into())
    }
}
pub async fn upload(state: Arc<AppState>, job: &mut Job, e: &Episode) -> Outcome<Resource> {
    let key = &job.operation;
    let (kind, account) = match key.as_str() {
        "youtube" => ("video", "youtube"),
        "driveVideo" => ("video", "drive"),
        _ => ("thumbnail", "drive"),
    };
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
        let access = token(&state, account).await?;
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
    let access = token(&state, account).await?;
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
        let access = token(&state, account).await?;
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
pub async fn metadata(state: &AppState, e: &Episode) -> Outcome<Option<String>> {
    let settings = state.db.settings()?;
    let d = derive(e, &settings);
    let resource = e
        .remote
        .get("youtube")
        .ok_or_else(|| Failure::permanent("YouTube video is not uploaded"))?;
    let id = &resource.id;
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
            return Err(Failure::transient(
                "YouTube is still processing; retry when complete",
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
    if checked["items"][0]["snippet"]["title"] != d.title
        || checked["items"][0]["snippet"]["description"] != d.description
    {
        return Err(Failure::transient(
            "YouTube metadata readback has not matched yet",
        ));
    }
    if let Some(when) = &schedule {
        let received = checked["items"][0]["status"]["publishAt"]
            .as_str()
            .and_then(|v| chrono::DateTime::parse_from_rfc3339(v).ok());
        let wanted = chrono::DateTime::parse_from_rfc3339(when).ok();
        if received != wanted {
            return Err(Failure::transient("YouTube schedule is not verified"));
        }
    }
    Ok(schedule)
}
pub async fn thumbnail(state: &AppState, e: &Episode) -> Outcome<()> {
    let id = &e
        .remote
        .get("youtube")
        .ok_or_else(|| Failure::permanent("Upload the YouTube video first"))?
        .id;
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
    super::response(
        state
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
            .await,
    )
    .await?;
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
