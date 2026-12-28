use crate::{
    domain::*,
    integrations::{backblaze, google, torah_workflow},
    jobs::{complete, Failure, Job},
    AppState,
};
use chrono::Utc;
use serde_json::json;
use std::sync::Arc;
use tauri::Emitter;
fn drive_upload_fingerprint(e: &Episode, operation: &str) -> Option<String> {
    let kind = if operation == "driveVideo" {
        "video"
    } else {
        "thumbnail"
    };
    let media = e.media.get(kind)?;
    match e.remote.get(operation) {
        Some(remote) if remote.deleted_at.is_some() || remote.id.is_empty() => Some(fingerprint(
            &(&media.identity, &remote.id, &remote.deleted_at),
        )),
        Some(remote) if remote.identity == media.identity && !remote.object_name.is_empty() => {
            Some(remote.object_name.clone())
        }
        None if e
            .operations
            .get(operation)
            .is_some_and(|op| op.last_success.is_some()) =>
        {
            Some(fingerprint(&(
                &media.identity,
                "missing Drive file",
                e.operations
                    .get(operation)
                    .and_then(|op| op.last_success.as_ref()),
            )))
        }
        _ => Some(media.identity.clone()),
    }
}
pub(crate) fn current_fingerprint(e: &Episode, s: &Settings, operation: &str) -> Option<String> {
    let d = derive(e, s);
    match operation {
        "driveVideoSharing" => e.remote.get("driveVideo").map(|r| r.id.clone()),
        "torahIngest" => torah_workflow::ingest_fingerprint(e, s),
        "torahSubmit" => torah_workflow::submission_fingerprint(e),
        "squarespace" => Some(crate::integrations::squarespace_plan::draft_fingerprint(
            e, s,
        )),
        "audio" => e.media.get("audio").map(|m| m.identity.clone()),
        "audioCleanup" => e.remote.get("audio").map(|r| r.id.clone()),
        "audioRename" => e
            .remote
            .get("audio")
            .map(|r| fingerprint(&(r.identity.as_str(), d.object_name))),
        "youtubeCleanup" => e.remote.get("youtube").map(|r| r.id.clone()),
        "youtube" => e.media.get("video").map(|m| match e.remote.get("youtube") {
            Some(r) if r.identity != m.identity => fingerprint(&(&m.identity, &r.id)),
            Some(r) if !r.object_name.is_empty() => r.object_name.clone(),
            _ => m.identity.clone(),
        }),
        "driveVideo" | "driveThumbnail" => drive_upload_fingerprint(e, operation),
        "youtubeThumbnail" => e.remote.get("youtube").and_then(|r| {
            e.media
                .get("thumbnail")
                .map(|m| fingerprint(&(&r.id, &m.identity)))
        }),
        "youtubeMetadata" => e.remote.get("youtube").map(|r| {
            fingerprint(&(
                &r.id,
                d.title,
                d.description,
                &e.publish_at,
                e.media.get("thumbnail").map(|m| &m.identity),
                e.operations
                    .get("youtubeThumbnail")
                    .map(|op| &op.fingerprint),
            ))
        }),
        _ => None,
    }
}
pub(crate) fn automatic_operations(e: &Episode, s: &Settings) -> Vec<&'static str> {
    let mut ops = vec![];
    let enabled = &s.series[&e.series].enabled;
    let restore_drive = enabled.iter().any(|p| p == "torah")
        && (e.submitted.is_none() || !torah_changed_fields(e, s).is_empty());
    if enabled.iter().any(|p| p == "backblaze") && !backblaze::rename_sources(e).is_empty() {
        ops.push("audioCleanup");
    }
    for (op, kind, platform) in [
        ("audio", "audio", "backblaze"),
        ("youtube", "video", "youtube"),
        ("driveVideo", "video", "drive"),
        ("driveThumbnail", "thumbnail", "drive"),
    ] {
        if enabled.iter().any(|p| p == platform) {
            if let Some(media) = e.media.get(kind) {
                if e.remote.get(op).is_none_or(|r| {
                    r.identity != media.identity
                        || (matches!(op, "driveVideo" | "driveThumbnail")
                            && restore_drive
                            && (r.deleted_at.is_some() || r.id.is_empty()))
                }) {
                    ops.push(op);
                }
            }
        }
    }
    if e.remote
        .get("youtube")
        .is_some_and(|r| !google::replacement_sources(r).is_empty())
    {
        ops.push("youtubeCleanup");
    }
    let d = derive(e, s);
    if enabled.iter().any(|p| p == "backblaze")
        && e.remote
            .get("audio")
            .is_some_and(|r| r.object_name != d.object_name)
        && e.remote.get("audio").map(|r| r.identity.as_str())
            == e.media.get("audio").map(|m| m.identity.as_str())
    {
        ops.push("audioRename")
    }
    let quiet = chrono::DateTime::parse_from_rfc3339(&e.updated_at)
        .map(|dt| Utc::now().timestamp_millis() - dt.timestamp_millis() > 900)
        .unwrap_or(true);
    if quiet && e.remote.contains_key("youtube") {
        ops.push("youtubeMetadata");
        if e.media.contains_key("thumbnail") {
            ops.push("youtubeThumbnail");
        }
    }
    if enabled.iter().any(|p| p == "torah") {
        if let Some(video) = e.remote.get("driveVideo").filter(|r| {
            r.verified
                && r.deleted_at.is_none()
                && e.media
                    .get("video")
                    .is_none_or(|m| m.identity == r.identity)
        }) {
            if !video.shared {
                ops.push("driveVideoSharing");
            } else if e
                .torah_submission
                .as_ref()
                .is_none_or(|sub| sub.stage == "Submitted")
                && (!e
                    .remote
                    .get("torahUpload")
                    .is_some_and(|r| r.verified && r.identity == video.id)
                    || (!torah_changed_fields(e, s).is_empty()
                        && e.submitted.is_some()
                        && e.remote.get("torahUpload").is_none_or(|r| {
                            Some(r.object_name.clone()) != torah_workflow::ingest_fingerprint(e, s)
                        })))
            {
                ops.push("torahIngest");
            }
        }
    }
    if quiet
        && enabled.iter().any(|p| p == "squarespace")
        && crate::integrations::squarespace_plan::plan(e, s, &d)
            .blockers
            .is_empty()
    {
        ops.push("squarespace");
    }
    ops
}
pub fn plan(state: &AppState, e: &Episode, s: &Settings) -> Result<()> {
    for op in automatic_operations(e, s) {
        if let Some(fp) = current_fingerprint(e, s, op) {
            state.db.cancel_pending(&e.id, op, &fp)?;
            state.db.queue(e, op, fp)?;
        }
    }
    Ok(())
}

pub async fn worker(state: Arc<AppState>) {
    let slots = Arc::new(tokio::sync::Semaphore::new(4));
    loop {
        if !crate::auth::ready() {
            tokio::time::sleep(std::time::Duration::from_millis(750)).await;
            continue;
        }
        if let (Ok(episodes), Ok(settings)) = (state.db.list(), state.db.settings()) {
            for e in episodes {
                let _ = plan(&state, &e, &settings);
            }
        }
        while let Ok(permit) = slots.clone().try_acquire_owned() {
            match state.db.claim() {
                Ok(Some(job)) => {
                    let s = state.clone();
                    tauri::async_runtime::spawn(async move {
                        let _permit = permit;
                        run(s, job).await;
                    });
                }
                _ => break,
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(750)).await;
    }
}
async fn run(state: Arc<AppState>, mut job: Job) {
    state
        .db
        .record_sync(&job, "attempt_started", json!({"attempts":job.attempts}));
    let outcome = execute(state.clone(), &mut job).await;
    complete(&mut job, outcome);
    state.db.record_sync(
        &job,
        "attempt_finished",
        json!({"state":job.state,"attempts":job.attempts,"nextAttempt":job.next_attempt,"message":job.message}),
    );
    let _ = state.db.save_job(&job);
    let settings = state.db.settings().ok();
    let _ = state.db.update(&job.episode_id, |e| {
        let current = settings
            .as_ref()
            .and_then(|s| current_fingerprint(e, s, &job.operation));
        let stale = current.as_ref() != Some(&job.fingerprint);
        let op = e.operations.entry(job.operation.clone()).or_default();
        op.status = match job.state.as_str() {
            "Completed" => {
                if matches!(job.operation.as_str(), "youtubeMetadata" | "squarespace")
                    && job
                        .result
                        .as_ref()
                        .and_then(|v| v["publishAt"].as_str())
                        .is_some()
                    && !stale
                {
                    "Scheduled"
                } else if job.operation == "squarespace" {
                    "Synchronized"
                } else if job.operation == "torahSubmit" {
                    "Submitted"
                } else {
                    "Synchronized"
                }
            }
            "Pending" if job.attempts == 0 && !job.message.is_empty() => "Waiting",
            "Pending" => "Changes pending",
            other => other,
        }
        .into();
        if stale && job.state == "Completed" {
            op.status = "Changes pending".into();
        }
        op.message = if matches!(job.operation.as_str(), "audio" | "audioRename")
            && job.state == "Completed"
        {
            "Valid".into()
        } else if job.operation == "squarespace" && job.state == "Completed" {
            if job.result.as_ref().is_some_and(|r| r["stage"] == "Updated") {
                "Published post updated; content, published status, and original publication time verified on Squarespace.".into()
            } else {
                "Scheduled state, publication time, and content verified on Squarespace.".into()
            }
        } else if job.operation == "audioCleanup" && job.state == "Completed" {
            "Original Backblaze file versions were deleted after verifying the renamed audio copy and, when a Squarespace post exists, its new audio URL."
                .into()
        } else {
            job.message.clone()
        };
        op.progress = job.progress;
        op.fingerprint = job.fingerprint.clone();
        if job.state == "Completed" {
            op.last_success = Some(Utc::now().to_rfc3339());
            if matches!(job.operation.as_str(), "youtubeMetadata" | "squarespace") {
                op.confirmed_publication = job
                    .result
                    .as_ref()
                    .and_then(|v| v["publishAt"].as_str())
                    .map(str::to_string);
            }
        }
        Ok(())
    });
    let _ = state.handle.emit("episode-changed", &job.episode_id);
}
async fn execute(state: Arc<AppState>, job: &mut Job) -> std::result::Result<(), Failure> {
    if !crate::auth::ready() {
        return Err(Failure::waiting(
            "Unlock the credential vault in Settings to continue.",
        ));
    }
    let e = state.db.get(&job.episode_id)?;
    let settings = state.db.settings()?;
    if current_fingerprint(&e, &settings, &job.operation).as_ref() != Some(&job.fingerprint) {
        return Err(Failure::permanent("Desired state changed before the job started. The current operation is queued separately."));
    }
    state.db.update(&e.id, |e| {
        let op = e.operations.entry(job.operation.clone()).or_default();
        op.status = if ["audio", "youtube", "driveVideo", "driveThumbnail"]
            .contains(&job.operation.as_str())
        {
            "Uploading"
        } else {
            "Synchronizing"
        }
        .into();
        op.fingerprint = job.fingerprint.clone();
        op.message.clear();
        Ok(())
    })?;
    let _ = state.handle.emit("episode-changed", &e.id);
    match job.operation.as_str() {
        "audio" | "audioRename" => {
            let result = backblaze::run(state.clone(), job, &e).await?;
            let expected = e.media.get("audio").map(|m| m.size).unwrap_or(result.bytes);
            backblaze::verify_public_audio(&result.url, expected).await?;
            state.db.update(&e.id, |e| {
                e.remote.insert("audio".into(), result);
                Ok(())
            })?;
        }
        "youtube" | "driveVideo" | "driveThumbnail" => {
            let result = google::upload(state.clone(), job, &e).await?;
            state.db.update(&e.id, |e| {
                let mut result = result;
                if matches!(
                    job.operation.as_str(),
                    "youtube" | "driveVideo" | "driveThumbnail"
                ) {
                    result.object_name = job.fingerprint.clone();
                }
                if let Some(old) = e.remote.get(&job.operation) {
                    if old.id != result.id {
                        result.previous.push(old.clone());
                    } else {
                        result.previous = old.previous.clone();
                    }
                }
                e.remote.insert(job.operation.clone(), result);
                Ok(())
            })?;
        }
        "youtubeCleanup" => google::cleanup_replaced_videos(&state, job).await?,
        "audioCleanup" => backblaze::cleanup_renames(&state, job, &e).await?,
        "driveVideoSharing" => google::share_for_torah(&state, &e).await?,
        "torahIngest" => {
            google::ensure_torah_drive_files(&state, &e).await?;
            torah_workflow::ingest(&state.torah, &state.db, job, &e).await?;
        }
        "torahSubmit" => torah_workflow::submit(&state.torah, &state.db, job, &e).await?,
        "youtubeMetadata" => {
            let confirmed = google::metadata(&state, &e, job).await?;
            job.result = Some(json!({"publishAt":confirmed}));
        }
        "youtubeThumbnail" => google::thumbnail(&state, &e).await?,
        "squarespace" => {
            google::youtube_video_access(
                &state,
                e.remote
                    .get("youtube")
                    .ok_or_else(|| "Upload the video first".to_string())?
                    .id
                    .as_str(),
            )
            .await?;
            state
                .squarespace
                .save_main_draft(&state.db, job, &e, &settings)
                .await?;
        }
        _ => {
            return Err(Failure::permanent(
                "This platform operation is not yet verified",
            ))
        }
    }
    let _ = state
        .handle
        .emit("job-completed", json!({"episodeId":e.id,"jobId":job.id}));
    Ok(())
}

#[cfg(test)]
mod publishing_tests {
    use super::*;
    #[test]
    fn replacement_uploads_and_cleanup_have_distinct_restart_safe_checkpoints() {
        let settings = Settings::default();
        let mut e = Episode::new("qa", None, "UTC").unwrap();
        e.media.insert(
            "video".into(),
            Media {
                identity: "new-file".into(),
                ..Default::default()
            },
        );
        let old = Resource {
            id: "original".into(),
            identity: "old-file".into(),
            ..Default::default()
        };
        e.remote.insert("youtube".into(), old.clone());
        assert!(automatic_operations(&e, &settings).contains(&"youtube"));
        let upload_fp = current_fingerprint(&e, &settings, "youtube").unwrap();
        assert_ne!(upload_fp, "new-file");
        e.remote.insert(
            "youtube".into(),
            Resource {
                id: "replacement".into(),
                identity: "new-file".into(),
                object_name: upload_fp.clone(),
                previous: vec![old],
                ..Default::default()
            },
        );
        assert_eq!(
            current_fingerprint(&e, &settings, "youtube"),
            Some(upload_fp)
        );
        let ops = automatic_operations(&e, &settings);
        assert!(!ops.contains(&"youtube"));
        assert!(ops.contains(&"youtubeCleanup"));
        assert_eq!(
            current_fingerprint(&e, &settings, "youtubeCleanup"),
            Some("replacement".into())
        );
        e.remote.get_mut("youtube").unwrap().previous[0].deleted_at = Some("deleted".into());
        assert!(!automatic_operations(&e, &settings).contains(&"youtubeCleanup"));
        // Choosing a previously uploaded file must create a fresh upload, not reuse its completed job.
        e.media.get_mut("video").unwrap().identity = "old-file".into();
        assert_ne!(
            current_fingerprint(&e, &settings, "youtube"),
            Some("old-file".into())
        );
    }
    #[test]
    fn description_edit_restores_missing_drive_files_with_fresh_upload_checkpoints() {
        let mut settings = Settings::default();
        settings.series.get_mut("qa").unwrap().torah_config =
            r#"{"speaker":256,"category":102}"#.into();
        for key in ["driveVideo", "driveThumbnail"] {
            for missing_record in [false, true] {
                let dir = tempfile::tempdir().unwrap();
                let db = crate::storage::Database::open(&dir.path().join("db")).unwrap();
                let mut e = Episode::new("qa", None, "America/New_York").unwrap();
                e.title = "Scheduled episode".into();
                e.date = "2099-12-23".into();
                e.time = "09:00".into();
                e.publish_at = publication(&e.date, &e.time, &e.timezone).unwrap();
                for (kind, op) in [("video", "driveVideo"), ("thumbnail", "driveThumbnail")] {
                    e.media.insert(
                        kind.into(),
                        Media {
                            identity: kind.into(),
                            ..Default::default()
                        },
                    );
                    e.remote.insert(
                        op.into(),
                        Resource {
                            id: op.into(),
                            identity: kind.into(),
                            verified: true,
                            shared: true,
                            ..Default::default()
                        },
                    );
                }
                e.remote.insert(
                    "torahUpload".into(),
                    Resource {
                        id: "used-upload".into(),
                        identity: "driveVideo".into(),
                        verified: true,
                        ..Default::default()
                    },
                );
                let snapshot = torah_snapshot(&e, &settings).unwrap();
                e.submitted = Some(json!({"snapshot":snapshot,"lectureId":"22"}));
                e.torah_submission = Some(TorahSubmission {
                    snapshot,
                    stage: "Submitted".into(),
                    lecture_id: Some("22".into()),
                    requested_at: "2026-01-01T00:00:00Z".into(),
                    submitted_at: Some("2026-01-01T00:00:00Z".into()),
                });
                let original_fp = current_fingerprint(&e, &settings, key).unwrap();
                db.insert(&e).unwrap();
                db.queue(&e, key, original_fp.clone()).unwrap();
                let mut old_job = db.claim().unwrap().unwrap();
                old_job.state = "Completed".into();
                old_job.session = Some("old-session-must-not-be-reused".into());
                old_job.result = Some(json!({"id":"deleted-file"}));
                db.save_job(&old_job).unwrap();
                e.operations.insert(
                    key.into(),
                    Operation {
                        fingerprint: original_fp.clone(),
                        last_success: Some("2026-01-01T00:00:00Z".into()),
                        ..Default::default()
                    },
                );
                if missing_record {
                    e.remote.remove(key);
                } else {
                    e.remote.get_mut(key).unwrap().deleted_at = Some("2026-12-22T05:44:35Z".into());
                }
                e.description_override = Some("Edited description".into());
                let ops = automatic_operations(&e, &settings);
                assert!(ops.contains(&key));
                assert!(!ops.contains(&"torahSubmit"));
                assert!(!torah_preview(&e, &settings).ready);
                let restored_fp = current_fingerprint(&e, &settings, key).unwrap();
                assert_ne!(restored_fp, original_fp);
                db.queue(&e, key, restored_fp.clone()).unwrap();
                let job = db
                    .claim()
                    .unwrap()
                    .expect("a new upload is queued even with the same local file");
                assert!(job.session.is_none());
                assert!(job.result.is_none());
                let kind = if key == "driveVideo" {
                    "video"
                } else {
                    "thumbnail"
                };
                e.remote.insert(
                    key.into(),
                    Resource {
                        id: "restored-file".into(),
                        identity: kind.into(),
                        verified: true,
                        shared: true,
                        object_name: restored_fp.clone(),
                        ..Default::default()
                    },
                );
                assert_eq!(current_fingerprint(&e, &settings, key), Some(restored_fp));
                assert!(!automatic_operations(&e, &settings).contains(&key));
                assert!(automatic_operations(&e, &settings).contains(&"torahIngest"));
            }
        }
    }
    #[test]
    fn legacy_drive_cleanup_jobs_have_no_executable_fingerprint() {
        let e = Episode::new("qa", None, "UTC").unwrap();
        assert_eq!(
            current_fingerprint(&e, &Settings::default(), "driveVideoCleanup"),
            None
        );
    }
    #[test]
    fn squarespace_queues_when_ready_for_each_series_but_torah_requires_submit() {
        let s = Settings::default();
        for series in ["main", "qa", "parsha"] {
            let mut e = Episode::new(series, Some(42), "UTC").unwrap();
            e.title = "Ready episode".into();
            e.publish_at = Some("2099-12-29T14:00:00Z".into());
            e.updated_at = "2020-01-01T00:00:00Z".into();
            assert!(!automatic_operations(&e, &s).contains(&"squarespace"));
            for kind in ["audio", "thumbnail"] {
                e.media.insert(
                    kind.into(),
                    Media {
                        identity: kind.into(),
                        ..Default::default()
                    },
                );
            }
            for kind in ["audio", "youtube"] {
                e.remote.insert(
                    kind.into(),
                    Resource {
                        id: "bbbbbbbbbbb".into(),
                        object_name: derive(&e, &s).object_name,
                        identity: kind.into(),
                        verified: true,
                        ..Default::default()
                    },
                );
            }
            let ops = automatic_operations(&e, &s);
            assert!(ops.contains(&"squarespace"), "{series}");
            assert!(!ops.contains(&"torahSubmit"));
        }
    }
}
