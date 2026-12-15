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
    // A persisted response is reconciled without creating another object.
    if let Some(data) = &job.result {
        verify(&b2, data).await?;
        if data["fileName"].as_str() != Some(d.object_name.as_str()) {
            return Err(Failure::permanent(
                "The saved upload reference points at a different object name than this episode expects. Use Upload again after review.",
            ));
        }
        if b2.find(&d.object_name).await?.is_none() {
            return Err(Failure::permanent(format!(
                "The saved upload file ID is not listed at “{}”. The file may be hidden or removed. Use Upload again.",
                d.object_name
            )));
        }
        return resource(
            data,
            e,
            format!(
                "{}{}",
                c.prefix,
                encode_filename(
                    data["fileName"]
                        .as_str()
                        .unwrap_or_default()
                        .strip_prefix(&c.directory)
                        .unwrap_or_default()
                )
            ),
        );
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

#[derive(Clone, Debug)]
pub struct ListingMatch {
    pub bucket: String,
    pub object_name: String,
    pub file_id: String,
    pub bytes: u64,
}

pub enum TrackedListing {
    Valid(ListingMatch),
    Relinked(Resource),
}

fn file_belongs_to_episode(file: &Value, e: &Episode, media_identity: &str) -> bool {
    file["fileInfo"]["episode_id"].as_str() == Some(e.id.as_str())
        && file["fileInfo"]["media_identity"].as_str() == Some(media_identity)
}

fn listing_match(bucket: &str, file: &Value) -> ListingMatch {
    ListingMatch {
        bucket: bucket.into(),
        object_name: file["fileName"].as_str().unwrap_or_default().into(),
        file_id: file["fileId"].as_str().unwrap_or_default().into(),
        bytes: file["contentLength"].as_u64().unwrap_or_default(),
    }
}

async fn matches_tracked(
    b2: &B2,
    e: &Episode,
    remote: &Resource,
    media_identity: &str,
    bucket: &str,
) -> Outcome<Option<ListingMatch>> {
    let Some(file) = b2.find(&remote.object_name).await? else {
        return Ok(None);
    };
    if file["fileId"].as_str() != Some(remote.id.as_str()) {
        return Ok(None);
    }
    if !file_belongs_to_episode(&file, e, media_identity) {
        return Ok(None);
    }
    verify(b2, &file).await?;
    Ok(Some(listing_match(bucket, &file)))
}

async fn listing_for_episode(
    b2: &B2,
    e: &Episode,
    media_identity: &str,
    object_name: &str,
) -> Outcome<Option<Value>> {
    let Some(existing) = b2.find(object_name).await? else {
        return Ok(None);
    };
    if !file_belongs_to_episode(&existing, e, media_identity) {
        return Ok(None);
    }
    verify(b2, &existing).await?;
    Ok(Some(existing))
}

pub async fn reconcile_tracked_listing(state: &AppState, e: &Episode) -> Outcome<TrackedListing> {
    let settings = state.db.settings()?;
    let c = &settings.series[&e.series];
    let media = e
        .media
        .get("audio")
        .ok_or_else(|| Failure::permanent("Select podcast audio first."))?;
    let remote = e.remote.get("audio").ok_or_else(|| {
        Failure::permanent("This episode has no tracked Backblaze audio to verify.")
    })?;
    let d = derive(e, &settings);
    let b2 = B2::connect(state, &c.bucket).await?;
    if let Some(found) = matches_tracked(&b2, e, remote, &media.identity, &c.bucket).await? {
        return Ok(TrackedListing::Valid(found));
    }
    if remote.object_name != d.object_name {
        if let Some(file) = listing_for_episode(&b2, e, &media.identity, &d.object_name).await? {
            return resource(&file, e, d.suggested_audio_url).map(TrackedListing::Relinked);
        }
    }
    for old in &remote.previous {
        if old.object_name.is_empty() || old.object_name == remote.object_name {
            continue;
        }
        if let Some(file) = listing_for_episode(&b2, e, &media.identity, &old.object_name).await? {
            return resource(&file, e, d.suggested_audio_url).map(TrackedListing::Relinked);
        }
    }
    Err(Failure::permanent(format!(
        "No file with this episode’s metadata is listed at “{}” or “{}” in bucket “{}”. The Backblaze web UI only shows files when you open that bucket and search the full path (folders included). After a title change, wait for **Audio filename** and cleanup, or use Upload again.",
        remote.object_name, d.object_name, c.bucket
    )))
}

pub fn listing_match_message(found: &ListingMatch) -> String {
    format!(
        "API listing: bucket “{}”, path “{}”, file ID {}, {:} bytes. In Backblaze, open that bucket and search this exact path (not the public podcast URL).",
        found.bucket, found.object_name, found.file_id, found.bytes,
    )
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
