use super::*;
use crate::storage::Database;
use std::collections::BTreeSet;

pub(crate) fn rename_sources(e: &Episode) -> Vec<Resource> {
    let Some(current) = e
        .remote
        .get("audio")
        .filter(|r| r.verified && r.deleted_at.is_none())
    else {
        return vec![];
    };
    if !e
        .media
        .get("audio")
        .is_some_and(|m| m.identity == current.identity)
    {
        return vec![];
    }
    let mut pending: Vec<_> = current.previous.iter().collect();
    let mut seen = BTreeSet::new();
    let mut sources = vec![];
    while let Some(old) = pending.pop() {
        pending.extend(old.previous.iter());
        if old.verified
            && old.deleted_at.is_none()
            && !old.id.is_empty()
            && old.id != current.id
            && old.object_name != current.object_name
            && old.identity == current.identity
            && old.episode_id == e.id
            && seen.insert(old.id.clone())
        {
            sources.push(old.clone());
        }
    }
    sources
}

// Only documented absence responses count as absent; a denied read is never deletion evidence.
async fn call(b2: &B2, method: &str, body: Value) -> Outcome<Option<Value>> {
    let response = b2.client.post(format!("{}/b2api/v2/{method}", b2.api))
        .timeout(Duration::from_secs(30)).header("Authorization", &b2.token).json(&body)
        .send().await.map_err(|_| Failure::transient("Backblaze cleanup request was interrupted. Retry cleanup to reconcile the exact file version."))?;
    let status = response.status();
    let value: Value = response.json().await.map_err(|_| Failure::transient("Backblaze cleanup response could not be read. Retry cleanup to reconcile the exact file version."))?;
    if (method == "b2_get_file_info" && status.as_u16() == 404 && value["code"] == "not_found")
        || (method == "b2_delete_file_version"
            && status.as_u16() == 400
            && value["code"] == "file_not_present")
    {
        return Ok(None);
    }
    if status.is_success() {
        return Ok(Some(value));
    }
    if status.as_u16() == 429 || status.is_server_error() {
        return Err(Failure::transient(format!("Backblaze cleanup temporarily failed (HTTP {}). Retry cleanup only; the renamed copy is retained.", status.as_u16())));
    }
    Err(Failure::permanent(format!("Backblaze cleanup was rejected (HTTP {}). Check readFiles/deleteFiles permissions and any file retention or legal hold. The renamed copy is retained.", status.as_u16())))
}

fn verified_info(b2: &B2, e: &Episode, expected: &Resource, info: &Value) -> Outcome<()> {
    if info["fileId"] != expected.id
        || info["fileName"] != expected.object_name
        || info["contentLength"].as_u64() != Some(expected.bytes)
        || expected.bytes == 0
        || info["bucketId"] != b2.bucket_id
        || info["action"] != "upload"
        || info["fileInfo"]["episode_id"] != e.id
        || info["fileInfo"]["media_identity"] != expected.identity
    {
        return Err(Failure::permanent("Backblaze cleanup ownership, identity, bucket, filename, or size verification failed. This file was not deleted."));
    }
    Ok(())
}

pub(crate) async fn run(state: &AppState, job: &mut Job, e: &Episode) -> Outcome<()> {
    if rename_sources(e).is_empty() {
        return Ok(());
    }
    let settings = state.db.settings()?;
    if !settings.series[&e.series]
        .enabled
        .iter()
        .any(|platform| platform == "backblaze")
    {
        return Err(Failure::waiting(
            "Enable Backblaze to resume original-file cleanup.",
        ));
    }
    let b2 = B2::connect(state, &settings.series[&e.series].bucket).await?;
    cleanup(&b2, &state.db, job, e, Some(&state.squarespace)).await
}

async fn verify_squarespace_audio(
    squarespace: Option<&crate::integrations::squarespace::Squarespace>,
    e: &Episode,
    settings: &Settings,
) -> Outcome<()> {
    if !e.remote.contains_key("squarespace") {
        return Ok(());
    }
    squarespace
        .ok_or_else(|| Failure::waiting("Squarespace must be readable before deleting old audio."))?
        .verify_audio_link(e, settings)
        .await
}

async fn cleanup(
    b2: &B2,
    db: &Database,
    job: &mut Job,
    e: &Episode,
    squarespace: Option<&crate::integrations::squarespace::Squarespace>,
) -> Outcome<()> {
    let sources = rename_sources(e);
    if sources.is_empty() {
        return Ok(());
    }
    verify_squarespace_audio(squarespace, &db.get(&e.id)?, &db.settings()?).await?;
    let current = &e.remote["audio"];
    let replacement = call(b2, "b2_get_file_info", json!({"fileId":current.id}))
        .await?
        .ok_or_else(|| {
            Failure::permanent(
                "The renamed Backblaze copy is missing. The original was not deleted.",
            )
        })?;
    verified_info(b2, e, current, &replacement)?;
    for old in sources {
        let latest = db.get(&e.id)?;
        if latest.remote.get("audio").map(|r| &r.id) != Some(&current.id)
            || !rename_sources(&latest).iter().any(|r| r.id == old.id)
        {
            return Err(Failure::permanent(
                "The current audio changed before cleanup. No further files were deleted.",
            ));
        }
        if let Some(info) = call(b2, "b2_get_file_info", json!({"fileId":old.id})).await? {
            verified_info(b2, e, &old, &info)?;
            let sha = info["contentSha1"].as_str().unwrap_or_default();
            if sha.len() != 40
                || !sha.bytes().all(|b| b.is_ascii_hexdigit())
                || info["contentSha1"] != replacement["contentSha1"]
            {
                return Err(Failure::permanent("The original and renamed Backblaze files do not have matching verified audio checksums. This original was not deleted."));
            }
            verify_squarespace_audio(squarespace, &db.get(&e.id)?, &db.settings()?).await?;
            if let Some(deleted) = call(
                b2,
                "b2_delete_file_version",
                json!({"fileName":old.object_name,"fileId":old.id}),
            )
            .await?
            {
                if deleted["fileId"] != old.id || deleted["fileName"] != old.object_name {
                    return Err(Failure::transient("Backblaze deletion acknowledgement did not match the original file version. Retry cleanup to reconcile it."));
                }
            }
            if call(b2, "b2_get_file_info", json!({"fileId":old.id}))
                .await?
                .is_some()
            {
                return Err(Failure::transient("Backblaze has not confirmed removal of the original file version. Retry cleanup only."));
            }
        }
        db.update(&e.id, |latest| {
            if let Some(resource) = latest
                .remote
                .get_mut("audio")
                .and_then(|r| r.find_mut(&old.id))
            {
                resource.deleted_at = Some(chrono::Utc::now().to_rfc3339());
            }
            Ok(())
        })?;
        job.result = Some(json!({"lastDeletedFileId":old.id,"replacementFileId":current.id}));
        db.save_job(job)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    fn setup() -> (tempfile::TempDir, Database, Episode, Job) {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().join("cleanup.sqlite")).unwrap();
        let mut e = Episode::new("main", Some(1), "UTC").unwrap();
        e.id = "episode".into();
        e.media.insert(
            "audio".into(),
            Media {
                identity: "audio-v1".into(),
                ..Default::default()
            },
        );
        let original = Resource {
            id: "original".into(),
            object_name: "episodes/original.mp3".into(),
            identity: "audio-v1".into(),
            episode_id: e.id.clone(),
            bytes: 100,
            verified: true,
            ..Default::default()
        };
        e.remote.insert(
            "audio".into(),
            Resource {
                id: "renamed".into(),
                object_name: "episodes/renamed.mp3".into(),
                url: "https://media.example.invalid/renamed.mp3".into(),
                previous: vec![original],
                identity: "audio-v1".into(),
                episode_id: e.id.clone(),
                bytes: 100,
                verified: true,
                ..Default::default()
            },
        );
        db.insert(&e).unwrap();
        db.queue(&e, "audioCleanup", "renamed".into()).unwrap();
        let job = db.claim().unwrap().unwrap();
        (dir, db, e, job)
    }
    fn info(id: &str) -> Value {
        json!({"fileId":id,"fileName":format!("episodes/{id}.mp3"),"bucketId":"bucket","contentLength":100,"action":"upload","contentSha1":"0123456789012345678901234567890123456789","fileInfo":{"episode_id":"episode","media_identity":"audio-v1"}})
    }
    struct Step(&'static str, Value, u16, Value);
    fn get(id: &str) -> Step {
        Step("b2_get_file_info", json!({"fileId":id}), 200, info(id))
    }
    fn absent(id: &str) -> Step {
        Step(
            "b2_get_file_info",
            json!({"fileId":id}),
            404,
            json!({"code":"not_found"}),
        )
    }
    fn delete(status: u16) -> Step {
        Step(
            "b2_delete_file_version",
            json!({"fileId":"original","fileName":"episodes/original.mp3"}),
            status,
            if status == 200 {
                json!({"fileId":"original","fileName":"episodes/original.mp3"})
            } else {
                json!({"code":"rejected"})
            },
        )
    }
    async fn server(steps: Vec<Step>) -> (B2, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let b2 = B2 {
            client: reqwest::Client::new(),
            api: format!("http://{}", listener.local_addr().unwrap()),
            token: "fixture-token".into(),
            bucket_id: "bucket".into(),
        };
        let handle = tokio::spawn(async move {
            for Step(method, expected, status, reply) in steps {
                let (mut socket, _) =
                    tokio::time::timeout(Duration::from_secs(5), listener.accept())
                        .await
                        .unwrap()
                        .unwrap();
                let mut data = vec![];
                let mut buffer = [0; 4096];
                let end = loop {
                    let n = socket.read(&mut buffer).await.unwrap();
                    assert!(n > 0);
                    data.extend_from_slice(&buffer[..n]);
                    if let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                        break end + 4;
                    }
                };
                let headers = String::from_utf8_lossy(&data[..end]).to_string();
                assert!(headers.starts_with(&format!("POST /b2api/v2/{method} HTTP/1.1")));
                assert!(headers
                    .to_lowercase()
                    .contains("authorization: fixture-token"));
                let length: usize = headers
                    .lines()
                    .find_map(|l| {
                        l.to_lowercase()
                            .strip_prefix("content-length:")
                            .map(|v| v.trim().parse().unwrap())
                    })
                    .unwrap();
                while data.len() < end + length {
                    let n = socket.read(&mut buffer).await.unwrap();
                    assert!(n > 0);
                    data.extend_from_slice(&buffer[..n]);
                }
                assert_eq!(
                    serde_json::from_slice::<Value>(&data[end..end + length]).unwrap(),
                    expected
                );
                let text = reply.to_string();
                socket.write_all(format!("HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",text.len()).as_bytes()).await.unwrap();
            }
        });
        (b2, handle)
    }
    #[tokio::test]
    async fn unreadable_existing_post_retains_original_without_backblaze_requests() {
        let (_dir, db, mut e, mut job) = setup();
        e.remote.insert("squarespace".into(), Resource::default());
        db.update(&e.id, |latest| {
            *latest = e.clone();
            Ok(())
        })
        .unwrap();
        let (b2, server) = server(vec![]).await;
        assert!(cleanup(&b2, &db, &mut job, &e, None).await.is_err());
        assert!(db.get(&e.id).unwrap().remote["audio"]
            .find("original")
            .unwrap()
            .deleted_at
            .is_none());
        server.await.unwrap();
    }

    #[tokio::test]
    async fn deletes_exact_original_only_after_verifying_copy_and_does_not_repeat() {
        let (_dir, db, e, mut job) = setup();
        assert!(
            crate::sync::automatic_operations(&e, &Settings::default()).contains(&"audioCleanup")
        );
        let (b2, server) = server(vec![
            get("renamed"),
            get("original"),
            delete(200),
            absent("original"),
        ])
        .await;
        cleanup(&b2, &db, &mut job, &e, None).await.unwrap();
        let saved = db.get(&e.id).unwrap();
        assert!(
            !crate::sync::automatic_operations(&saved, &Settings::default())
                .contains(&"audioCleanup")
        );
        assert_eq!(saved.remote["audio"].id, "renamed");
        assert_eq!(saved.remote["audio"].url, e.remote["audio"].url);
        assert!(saved.remote["audio"]
            .find("original")
            .unwrap()
            .deleted_at
            .is_some());
        assert!(rename_sources(&saved).is_empty());
        cleanup(&b2, &db, &mut job, &saved, None).await.unwrap();
        server.await.unwrap();
    }
    #[tokio::test]
    async fn failed_delete_preserves_copy_and_retry_reconciles_an_ambiguous_success() {
        let (_dir, db, e, mut job) = setup();
        let (b2, first) = server(vec![get("renamed"), get("original"), delete(503)]).await;
        assert!(
            cleanup(&b2, &db, &mut job, &e, None)
                .await
                .unwrap_err()
                .retryable
        );
        first.await.unwrap();
        let saved = db.get(&e.id).unwrap();
        assert_eq!(saved.remote["audio"].id, "renamed");
        assert!(saved.remote["audio"]
            .find("original")
            .unwrap()
            .deleted_at
            .is_none());
        let (b2, second) = server(vec![get("renamed"), absent("original")]).await;
        cleanup(&b2, &db, &mut job, &saved, None).await.unwrap();
        assert!(rename_sources(&db.get(&e.id).unwrap()).is_empty());
        second.await.unwrap();
    }
    #[tokio::test]
    async fn mismatched_hash_owner_bucket_or_size_prevents_deletion() {
        for (field, value) in [
            ("contentSha1", json!("different")),
            ("bucketId", json!("wrong")),
            ("contentLength", json!(101)),
            (
                "fileInfo",
                json!({"episode_id":"unrelated","media_identity":"audio-v1"}),
            ),
        ] {
            let (_dir, db, e, mut job) = setup();
            let mut bad = info("original");
            bad[field] = value;
            let (b2, server) = server(vec![
                get("renamed"),
                Step("b2_get_file_info", json!({"fileId":"original"}), 200, bad),
            ])
            .await;
            assert!(cleanup(&b2, &db, &mut job, &e, None).await.is_err());
            assert!(db.get(&e.id).unwrap().remote["audio"]
                .find("original")
                .unwrap()
                .deleted_at
                .is_none());
            server.await.unwrap();
        }
    }
    #[tokio::test]
    async fn missing_replacement_or_denied_deletion_never_marks_original_deleted() {
        for steps in [
            vec![absent("renamed")],
            vec![get("renamed"), get("original"), delete(401)],
        ] {
            let (_dir, db, e, mut job) = setup();
            let (b2, server) = server(steps).await;
            assert!(cleanup(&b2, &db, &mut job, &e, None).await.is_err());
            assert!(db.get(&e.id).unwrap().remote["audio"]
                .find("original")
                .unwrap()
                .deleted_at
                .is_none());
            server.await.unwrap();
        }
    }
    #[test]
    fn replacement_uploads_and_unrelated_or_deleted_versions_are_not_cleanup_targets() {
        let (_dir, _db, mut e, _job) = setup();
        let original = e.remote["audio"].previous[0].clone();
        let mut replaced = original.clone();
        replaced.identity = "different-audio".into();
        let mut unverified = original.clone();
        unverified.verified = false;
        let mut current = original.clone();
        current.id = "renamed".into();
        for old in [replaced, unverified, current] {
            e.remote.get_mut("audio").unwrap().previous = vec![old];
            assert!(rename_sources(&e).is_empty());
        }
        let mut old = original.clone();
        old.episode_id = "unrelated".into();
        e.remote.get_mut("audio").unwrap().previous = vec![old];
        assert!(rename_sources(&e).is_empty());
        let mut old = original;
        old.deleted_at = Some("already deleted".into());
        e.remote.get_mut("audio").unwrap().previous = vec![old];
        assert!(rename_sources(&e).is_empty());
    }
    #[test]
    fn reconciled_copy_response_retains_original_and_existing_history() {
        let (_dir, _db, e, _job) = setup();
        let mut before = e.clone();
        before
            .remote
            .insert("audio".into(), e.remote["audio"].previous[0].clone());
        let renamed = resource(&info("renamed"), &before, "new-url".into()).unwrap();
        assert_eq!(renamed.previous[0].id, "original");
        before.remote.insert("audio".into(), renamed);
        let resumed = resource(&info("renamed"), &before, "new-url".into()).unwrap();
        assert_eq!(resumed.previous[0].id, "original");
    }
}
