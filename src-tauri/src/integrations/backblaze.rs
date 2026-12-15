#[path = "backblaze_cleanup.rs"]
mod cleanup;
use crate::{
    auth,
    domain::*,
    jobs::{Failure, Job},
    AppState,
};
pub(crate) use cleanup::{rename_sources, run as cleanup_renames};
use futures_util::TryStreamExt;
use serde_json::{json, Value};
use sha1::{Digest, Sha1};
use std::{sync::Arc, time::Duration};
use tauri::Emitter;
use tokio::io::AsyncReadExt;
use tokio_util::io::ReaderStream;
type Outcome<T> = std::result::Result<T, Failure>;
struct B2 {
    client: reqwest::Client,
    api: String,
    token: String,
    bucket_id: String,
}
impl B2 {
    async fn connect(state: &AppState, bucket: &str) -> Outcome<Self> {
        let key = auth::get("b2-key-id")?;
        let secret = auth::get("b2-application-key")?;
        let r = super::response(
            state
                .http
                .get("https://api.backblazeb2.com/b2api/v2/b2_authorize_account")
                .basic_auth(key, Some(secret))
                .send()
                .await,
        )
        .await?;
        let data: Value = r
            .json()
            .await
            .map_err(|_| Failure::permanent("Invalid B2 authorization response"))?;
        let api = data["apiUrl"]
            .as_str()
            .ok_or_else(|| Failure::permanent("B2 API URL missing"))?
            .to_string();
        super::trusted_url(&api, "backblazeb2.com")?;
        let token = data["authorizationToken"]
            .as_str()
            .ok_or_else(|| Failure::permanent("B2 authorization token missing"))?
            .to_string();
        let mut b2 = Self {
            client: state.http.clone(),
            api,
            token,
            bucket_id: String::new(),
        };
        if data["allowed"]["bucketName"].as_str() == Some(bucket) {
            b2.bucket_id = data["allowed"]["bucketId"]
                .as_str()
                .unwrap_or_default()
                .into();
        } else {
            let buckets = b2
                .call(
                    "b2_list_buckets",
                    json!({"accountId":data["accountId"],"bucketName":bucket}),
                )
                .await?;
            b2.bucket_id = buckets["buckets"]
                .as_array()
                .and_then(|b| b.first())
                .and_then(|b| b["bucketId"].as_str())
                .ok_or_else(|| {
                    Failure::permanent("Configured B2 bucket was not found or is inaccessible")
                })?
                .into();
        }
        Ok(b2)
    }
    async fn call(&self, method: &str, body: Value) -> Outcome<Value> {
        let r = super::response(
            self.client
                .post(format!("{}/b2api/v2/{method}", self.api))
                .header("Authorization", &self.token)
                .json(&body)
                .send()
                .await,
        )
        .await?;
        r.json()
            .await
            .map_err(|_| Failure::permanent("Invalid B2 API response"))
    }
    async fn find(&self, name: &str) -> Outcome<Option<Value>> {
        let data = self
            .call(
                "b2_list_file_names",
                json!({"bucketId":self.bucket_id,"startFileName":name,"maxFileCount":1}),
            )
            .await?;
        Ok(data["files"]
            .as_array()
            .and_then(|a| a.first())
            .filter(|f| f["fileName"].as_str() == Some(name))
            .cloned())
    }
}
fn resource(data: &Value, e: &Episode, url: String) -> Outcome<Resource> {
    let mut result = Resource {
        id: data["fileId"]
            .as_str()
            .ok_or_else(|| Failure::permanent("B2 file ID missing"))?
            .into(),
        object_name: data["fileName"]
            .as_str()
            .ok_or_else(|| Failure::permanent("B2 object name missing"))?
            .into(),
        url,
        bytes: data["contentLength"].as_u64().unwrap_or_default(),
        identity: e
            .media
            .get("audio")
            .map(|m| m.identity.clone())
            .unwrap_or_default(),
        verified: true,
        episode_id: e.id.clone(),
        ..Default::default()
    };
    if let Some(old) = e.remote.get("audio") {
        if old.id == result.id {
            result.previous = old.previous.clone();
        } else {
            result.previous.push(old.clone());
        }
    }
    Ok(result)
}
async fn verify(b2: &B2, file: &Value) -> Outcome<()> {
    let id = file["fileId"]
        .as_str()
        .ok_or_else(|| Failure::permanent("Missing file ID"))?;
    let info = b2.call("b2_get_file_info", json!({"fileId":id})).await?;
    if info["contentLength"] != file["contentLength"] || info["fileName"] != file["fileName"] {
        return Err(Failure::transient(
            "The replacement B2 object has not been verified",
        ));
    }
    Ok(())
}
async fn linked_at_path(
    b2: &B2,
    job: &mut Job,
    state: &AppState,
    e: &Episode,
    media_identity: &str,
    object_name: &str,
    public_url: &str,
) -> Outcome<Option<Resource>> {
    let Some(existing) = b2.find(object_name).await? else {
        return Ok(None);
    };
    let owner = existing["fileInfo"]["episode_id"].as_str();
    let identity = existing["fileInfo"]["media_identity"].as_str();
    if owner != Some(&e.id) {
        return Err(Failure::permanent("B2 filename collision: this object belongs to another episode. Change the title before retrying."));
    }
    if identity == Some(media_identity) {
        verify(b2, &existing).await?;
        job.require_listed_object = false;
        job.result = Some(existing.clone());
        state.db.save_job(job)?;
        return resource(&existing, e, public_url.into()).map(Some);
    }
    if job.operation == "audioRename" {
        return Err(Failure::permanent("The desired object name contains a different audio version. Review the collision before copying."));
    }
    Ok(None)
}
pub async fn run(state: Arc<AppState>, job: &mut Job, e: &Episode) -> Outcome<Resource> {
    let settings = state.db.settings()?;
    let c = &settings.series[&e.series];
    let b2 = B2::connect(&state, &c.bucket).await?;
    let d = derive(e, &settings);
    let media = e
        .media
        .get("audio")
        .ok_or_else(|| Failure::permanent("Select audio first"))?;
    if let Some(existing) = linked_at_path(
        &b2,
        job,
        &state,
        e,
        &media.identity,
        &d.object_name,
        &d.suggested_audio_url,
    )
    .await?
    {
        return Ok(existing);
    }
    if job.require_listed_object {
        job.require_listed_object = false;
        state.db.save_job(job)?;
        return Err(Failure::permanent(format!(
            "No audio file is listed at “{}” in bucket “{}”. Open Backblaze with that exact path (Settings → series bucket and directory), or use Upload again.",
            d.object_name, c.bucket
        )));
    }
    if job.operation == "audioRename" {
        let current = e
            .remote
            .get("audio")
            .ok_or_else(|| Failure::permanent("No uploaded audio to rename"))?;
        if current.bytes > 5_000_000_000 {
            return Err(Failure::permanent("This audio exceeds B2 single-copy size; multipart copy must be enabled before renaming."));
        }
        job.initiating = true;
        state.db.save_job(job)?;
        let copied=b2.call("b2_copy_file",json!({"sourceFileId":current.id,"fileName":d.object_name,"metadataDirective":"COPY","destinationBucketId":b2.bucket_id})).await.map_err(|error|if error.retryable{Failure::uncertain("B2 copy response was uncertain. Reconcile the destination object before retrying.")}else{error})?;
        job.result = Some(copied.clone());
        job.initiating = false;
        state.db.save_job(job)?;
        verify(&b2, &copied).await?;
        return resource(&copied, e, d.suggested_audio_url);
    }
    let metadata = tokio::fs::metadata(&media.path).await.map_err(|_| {
        Failure::permanent("The selected audio file is unavailable. Select it again.")
    })?;
    if metadata.len() != media.size {
        return Err(Failure::permanent(
            "Audio file changed on disk. Select the new file before uploading.",
        ));
    }
    if media.size > 5_000_000_000 {
        return Err(Failure::permanent("This audio requires B2 multipart upload. Large-file support must be enabled before uploading."));
    }
    let mut file = tokio::fs::File::open(&media.path)
        .await
        .map_err(|_| Failure::permanent("Cannot open selected audio"))?;
    let mut hash = Sha1::new();
    let mut buffer = vec![0_u8; 1024 * 1024];
    loop {
        let n = file
            .read(&mut buffer)
            .await
            .map_err(|_| Failure::permanent("Cannot read audio"))?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    let sha = format!("{:x}", hash.finalize());
    let upload = b2
        .call("b2_get_upload_url", json!({"bucketId":b2.bucket_id}))
        .await?;
    let upload_url = upload["uploadUrl"]
        .as_str()
        .ok_or_else(|| Failure::permanent("B2 upload URL missing"))?;
    trusted_upload_url(upload_url)?;
    let file = tokio::fs::File::open(&media.path)
        .await
        .map_err(|_| Failure::permanent("Cannot reopen audio"))?;
    let size = media.size;
    let handle = state.handle.clone();
    let episode_id = e.id.clone();
    let job_id = job.id.clone();
    let mut sent = 0_u64;
    let mut last = std::time::Instant::now();
    let stream=ReaderStream::with_capacity(file,256*1024).map_ok(move|bytes|{sent+=bytes.len()as u64;if last.elapsed()>Duration::from_millis(200){let _=handle.emit("upload-progress",json!({"episodeId":episode_id,"operation":"audio","jobId":job_id,"progress":sent as f64/size as f64*100.}));last=std::time::Instant::now();}bytes});
    job.initiating = true;
    job.media_identity = Some(media.identity.clone());
    state.db.save_job(job)?;
    let r=super::response(state.http.post(upload_url).header("Authorization",upload["authorizationToken"].as_str().unwrap_or_default()).header("X-Bz-File-Name",urlencoding::encode(&d.object_name).as_ref()).header("X-Bz-Content-Sha1",sha).header("X-Bz-Info-episode_id",&e.id).header("X-Bz-Info-media_identity",&media.identity).header("Content-Type","audio/mpeg").header("Content-Length",media.size).body(reqwest::Body::wrap_stream(stream)).send().await).await.map_err(|error|if error.retryable{Failure::uncertain("B2 upload response was uncertain. Inspect this episode's object before restarting.")}else{error})?;
    let data: Value = r.json().await.map_err(|_| {
        Failure::uncertain(
            "B2 response was unreadable. Verify the uploaded object before restarting.",
        )
    })?;
    job.result = Some(data.clone());
    job.initiating = false;
    state.db.save_job(job)?;
    verify(&b2, &data).await?;
    resource(&data, e, d.suggested_audio_url)
}
pub async fn test(state: &AppState, bucket: &str) -> Outcome<()> {
    B2::connect(state, bucket).await?;
    Ok(())
}

/// Download the public podcast URL, following tracking redirects, and inspect the body.
pub async fn verify_public_audio(url: &str, expected_bytes: u64) -> Outcome<()> {
    if expected_bytes == 0 {
        return Err(Failure::permanent(
            "Audio verification requires a known file size.",
        ));
    }
    let parsed = url::Url::parse(url).map_err(|_| Failure::permanent("Invalid audio URL."))?;
    if parsed.scheme() != "https" || parsed.host_str().is_none() {
        return Err(Failure::permanent(
            "Audio verification requires an HTTPS URL.",
        ));
    }
    let download = tempfile::NamedTempFile::new()
        .map_err(|_| Failure::transient("Cannot create audio verification download."))?;
    let output = tokio::process::Command::new("curl")
        .args([
            "--silent",
            "--show-error",
            "--location",
            "--max-redirs",
            "10",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--connect-timeout",
            "20",
            "--max-time",
            "300",
            "--max-filesize",
            &expected_bytes.to_string(),
            "--output",
        ])
        .arg(download.path())
        .args(["--write-out", "%{http_code}", "--url", url])
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|_| Failure::transient("Could not run curl to verify audio."))?;
    if !output.status.success() || output.stdout != b"200" {
        return Err(Failure::transient(
            "Audio URL did not return a complete HTTP 200 download.",
        ));
    }
    let body = tokio::fs::read(download.path())
        .await
        .map_err(|_| Failure::transient("Cannot read downloaded audio."))?;
    if body.len() as u64 != expected_bytes {
        return Err(Failure::transient(format!(
            "Audio size mismatch: expected {expected_bytes} bytes, received {}.",
            body.len()
        )));
    }
    if !valid_mp3(&body) {
        return Err(Failure::permanent(
            "Audio URL returned invalid MP3 content.",
        ));
    }
    Ok(())
}

// Require consecutive complete MPEG Layer III frames after the optional ID3v2 tag.
fn valid_mp3(body: &[u8]) -> bool {
    let mut offset = 0;
    if body.starts_with(b"ID3") {
        if body.len() < 10 || body[6..10].iter().any(|b| b & 0x80 != 0) {
            return false;
        }
        let size = body[6..10]
            .iter()
            .fold(0usize, |size, b| (size << 7) | *b as usize);
        offset = 10
            + size
            + if body[3] == 4 && body[5] & 0x10 != 0 {
                10
            } else {
                0
            };
    }
    let mut frames = 0;
    while offset < body.len() {
        let remaining = &body[offset..];
        if frames >= 2
            && ((remaining.len() == 128 && remaining.starts_with(b"TAG"))
                || remaining.iter().all(|b| *b == 0))
        {
            return true;
        }
        if remaining.len() < 4 {
            return false;
        }
        let h = &remaining[..4];
        let version = (h[1] >> 3) & 3;
        let bitrate_index = (h[2] >> 4) as usize;
        let sample_index = ((h[2] >> 2) & 3) as usize;
        if h[0] != 0xff
            || h[1] & 0xe0 != 0xe0
            || version == 1
            || (h[1] >> 1) & 3 != 1
            || bitrate_index == 0
            || bitrate_index == 15
            || sample_index == 3
        {
            return false;
        }
        let bitrate = if version == 3 {
            [
                0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
            ][bitrate_index]
        } else {
            [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160][bitrate_index]
        };
        let sample_rate = [44100, 48000, 32000][sample_index]
            / if version == 3 {
                1
            } else if version == 2 {
                2
            } else {
                4
            };
        let length = (if version == 3 { 144000 } else { 72000 }) * bitrate / sample_rate
            + ((h[2] >> 1) & 1) as usize;
        if length > remaining.len() {
            return false;
        }
        offset += length;
        frames += 1;
    }
    frames >= 2
}

fn trusted_upload_url(value: &str) -> Outcome<url::Url> {
    super::trusted_url(value, "backblazeb2.com")
        .or_else(|_| super::trusted_url(value, "backblaze.com"))
}

#[cfg(test)]
mod upload_url_tests {
    use super::*;
    #[test]
    fn accepts_documented_hosts_and_rejects_untrusted_urls() {
        for value in [
            "https://pod-000-1143-18.backblaze.com/b2api/v2/b2_upload_file/token",
            "https://pod.backblazeb2.com/upload",
        ] {
            assert!(trusted_upload_url(value).is_ok());
        }
        for value in [
            "http://pod.backblaze.com/upload",
            "https://backblaze.com.evil.test/upload",
            "https://evilbackblaze.com/upload",
            "https://user:secret@pod.backblaze.com/upload",
        ] {
            assert!(trusted_upload_url(value).is_err());
        }
    }
}

#[cfg(test)]
mod audio_verification_tests {
    use super::valid_mp3;

    #[test]
    fn validates_frames_and_rejects_error_pages_and_truncated_audio() {
        let mut frame = vec![0u8; 417];
        frame[..4].copy_from_slice(&[0xff, 0xfb, 0x90, 0]);
        let audio = frame.repeat(3);
        assert!(valid_mp3(&audio));
        assert!(!valid_mp3(b"<html>Not found</html>"));
        assert!(!valid_mp3(b"ID3"));
        assert!(!valid_mp3(&audio[..audio.len() - 1]));
        let mut tagged = b"ID3\x04\x00\x00\x00\x00\x00\x00".to_vec();
        tagged.extend_from_slice(&audio);
        assert!(valid_mp3(&tagged));
        assert!(!valid_mp3(&frame));
    }
}
