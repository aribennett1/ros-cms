use crate::{domain::Result, jobs::Job, storage::Database};
use chrono::Utc;
use rusqlite::{params, OptionalExtension};
use serde_json::json;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewResumeAction {
    Reconcile,
    RetryWrite,
}

pub fn supports(operation: &str) -> bool {
    matches!(operation, "audio" | "audioRename" | "squarespace")
}

fn clear_squarespace_thumbnail_checkpoint(job: &mut Job) {
    let Some(result) = job.result.as_mut() else {
        return;
    };
    let Some(object) = result.as_object_mut() else {
        return;
    };
    object.remove("thumbnailIdentity");
    object.remove("previousCoverUrl");
    if object.get("stage").and_then(|v| v.as_str()) == Some("Image uploaded") {
        object.insert("stage".into(), json!("Duplicated"));
    }
}

pub fn apply(
    db: &Database,
    episode_id: &str,
    operation: &str,
    action: ReviewResumeAction,
    fingerprint: Option<String>,
) -> Result<()> {
    if !supports(operation) {
        return Err(format!(
            "Review recovery for “{operation}” is not wired up yet. Inspect the remote destination manually."
        ));
    }
    let c = db.0.lock().map_err(|_| "Database lock failed")?;
    let text: Option<String> = c
        .query_row(
            "SELECT document FROM jobs WHERE episode_id=?1 AND operation=?2 AND state='Review required' ORDER BY rowid DESC LIMIT 1",
            params![episode_id, operation],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| "Cannot read review state")?;
    let Some(text) = text else {
        return Err("No operation is awaiting review for this destination.".into());
    };
    let mut job: Job = serde_json::from_str(&text).map_err(|_| "Invalid saved job")?;
    if operation == "squarespace" {
        let episode = {
            let text: String = c
                .query_row(
                    "SELECT document FROM episodes WHERE id=?1",
                    [episode_id],
                    |row| row.get(0),
                )
                .map_err(|_| "Cannot read episode")?;
            serde_json::from_str::<crate::domain::Episode>(&text).map_err(|_| "Invalid episode")?
        };
        let has_duplicate = episode
            .remote
            .get("squarespace")
            .is_some_and(|r| !r.id.is_empty())
            || job
                .result
                .as_ref()
                .is_some_and(|r| r["duplicateId"].as_str().is_some_and(|id| !id.is_empty()));
        if !has_duplicate {
            return Err("No saved duplicate ID is available. Inspect Squarespace and recover the duplicate before continuing; creation will not be repeated.".into());
        }
        if action == ReviewResumeAction::Reconcile {
            if let Some(result) = job
                .result
                .as_mut()
                .filter(|r| r.get("previousCoverUrl").is_some())
            {
                let thumbnail = episode
                    .media
                    .get("thumbnail")
                    .ok_or("Select a thumbnail first")?;
                result["thumbnailIdentity"] = json!(thumbnail.identity);
            }
        }
    }
    job.initiating = false;
    job.state = "Pending".into();
    job.attempts = 0;
    job.next_attempt = Utc::now().timestamp();
    job.message.clear();
    job.session = None;
    job.offset = 0;
    match (operation, action) {
        ("audio" | "audioRename", ReviewResumeAction::Reconcile) => {
            job.require_listed_object = true;
            job.result = None;
        }
        ("audio" | "audioRename", ReviewResumeAction::RetryWrite) => {
            job.require_listed_object = false;
            job.result = None;
        }
        ("squarespace", ReviewResumeAction::Reconcile) => {
            job.require_listed_object = false;
        }
        ("squarespace", ReviewResumeAction::RetryWrite) => {
            job.require_listed_object = false;
            let has_duplicate = job
                .result
                .as_ref()
                .and_then(|r| r["duplicateId"].as_str())
                .is_some();
            if has_duplicate {
                clear_squarespace_thumbnail_checkpoint(&mut job);
            } else {
                job.result = None;
            }
        }
        _ => unreachable!(),
    }
    if let Some(fingerprint) = fingerprint {
        job.fingerprint = fingerprint;
    }
    c.execute(
        "UPDATE jobs SET state='Pending',attempts=0,next_attempt=?2,fingerprint=?4,document=?3 WHERE id=?1",
        params![
            job.id,
            job.next_attempt,
            serde_json::to_string(&job).map_err(|_| "Invalid job")?,
            job.fingerprint,
        ],
    )
    .map_err(|_| "Cannot resume review")?;
    drop(c);
    let status_message = match (operation, action) {
        ("audio", ReviewResumeAction::Reconcile) => "Checking Backblaze for this episode's audio…",
        ("audio", ReviewResumeAction::RetryWrite) => "Queued to upload audio again.",
        ("audioRename", ReviewResumeAction::Reconcile) => {
            "Checking Backblaze for the renamed audio file…"
        }
        ("audioRename", ReviewResumeAction::RetryWrite) => {
            "Queued to retry the server-side rename."
        }
        ("squarespace", ReviewResumeAction::Reconcile) => {
            "Queued to continue with the saved duplicate draft."
        }
        ("squarespace", ReviewResumeAction::RetryWrite) => {
            "Queued to retry thumbnail upload on the saved duplicate."
        }
        _ => unreachable!(),
    };
    db.update(episode_id, |episode| {
        let op = episode.operations.entry(operation.to_string()).or_default();
        op.status = "Changes pending".into();
        op.message = status_message.into();
        Ok(())
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::Episode,
        jobs::{complete, Failure},
        storage::Database,
    };
    fn review_job(db: &Database, episode_id: &str) -> Job {
        let c = db.0.lock().unwrap();
        let text: String = c
            .query_row(
                "SELECT document FROM jobs WHERE episode_id=?1 AND operation='audio'",
                [episode_id],
                |row| row.get(0),
            )
            .unwrap();
        serde_json::from_str(&text).unwrap()
    }
    fn queue_review_job(db: &Database, episode: &Episode) -> Job {
        db.queue(episode, "audio", "media-1".into()).unwrap();
        let mut job = db.claim().unwrap().unwrap();
        job.result = Some(serde_json::json!({"fileId":"f1"}));
        complete(
            &mut job,
            Err(Failure::uncertain("B2 upload response was uncertain.")),
        );
        assert_eq!(job.state, "Review required");
        db.save_job(&job).unwrap();
        job
    }
    #[test]
    fn reconcile_requires_a_listed_object() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().join("db")).unwrap();
        let episode = Episode::new("main", Some(1), "America/New_York").unwrap();
        db.insert(&episode).unwrap();
        queue_review_job(&db, &episode);
        apply(
            &db,
            &episode.id,
            "audio",
            ReviewResumeAction::Reconcile,
            None,
        )
        .unwrap();
        let job = review_job(&db, &episode.id);
        assert!(job.require_listed_object);
        assert!(job.result.is_none());
        assert_eq!(job.state, "Pending");
    }
    #[test]
    fn retry_write_clears_saved_result() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().join("db")).unwrap();
        let episode = Episode::new("main", Some(1), "America/New_York").unwrap();
        db.insert(&episode).unwrap();
        queue_review_job(&db, &episode);
        apply(
            &db,
            &episode.id,
            "audio",
            ReviewResumeAction::RetryWrite,
            None,
        )
        .unwrap();
        let job = review_job(&db, &episode.id);
        assert!(job.result.is_none());
        assert_eq!(job.state, "Pending");
    }
    #[test]
    fn squarespace_without_duplicate_cannot_resume_either_action() {
        for action in [
            ReviewResumeAction::Reconcile,
            ReviewResumeAction::RetryWrite,
        ] {
            let dir = tempfile::tempdir().unwrap();
            let db = Database::open(&dir.path().join("db")).unwrap();
            let episode = Episode::new("main", Some(1), "UTC").unwrap();
            db.insert(&episode).unwrap();
            db.queue(&episode, "squarespace", "fp".into()).unwrap();
            let mut job = db.claim().unwrap().unwrap();
            job.initiating = true;
            complete(&mut job, Err(Failure::uncertain("Copy response lost")));
            db.save_job(&job).unwrap();
            assert!(apply(&db, &episode.id, "squarespace", action, None).is_err());
            assert!(db.claim().unwrap().is_none());
        }
    }
    #[test]
    fn squarespace_reconcile_keeps_duplicate_checkpoint() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().join("db")).unwrap();
        let episode = Episode::new("main", Some(1), "America/New_York").unwrap();
        db.insert(&episode).unwrap();
        db.queue(&episode, "squarespace", "fp".into()).unwrap();
        let mut job = db.claim().unwrap().unwrap();
        job.result = Some(serde_json::json!({
            "sourceId":"src",
            "duplicateId":"dup",
            "thumbnailIdentity":"old"
        }));
        complete(
            &mut job,
            Err(Failure::uncertain("Thumbnail upload may have succeeded.")),
        );
        db.save_job(&job).unwrap();
        apply(
            &db,
            &episode.id,
            "squarespace",
            ReviewResumeAction::Reconcile,
            None,
        )
        .unwrap();
        let c = db.0.lock().unwrap();
        let text: String = c
            .query_row(
                "SELECT document FROM jobs WHERE episode_id=?1 AND operation='squarespace'",
                [&episode.id],
                |row| row.get(0),
            )
            .unwrap();
        let job: Job = serde_json::from_str(&text).unwrap();
        assert_eq!(job.result.as_ref().unwrap()["duplicateId"], "dup");
    }
    #[test]
    fn squarespace_retry_clears_only_thumbnail_checkpoint() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().join("db")).unwrap();
        let episode = Episode::new("main", Some(1), "America/New_York").unwrap();
        db.insert(&episode).unwrap();
        db.queue(&episode, "squarespace", "fp".into()).unwrap();
        let mut job = db.claim().unwrap().unwrap();
        job.result = Some(serde_json::json!({
            "sourceId":"src",
            "duplicateId":"dup",
            "thumbnailIdentity":"old",
            "previousCoverUrl":"https://old",
            "stage":"Image uploaded"
        }));
        complete(&mut job, Err(Failure::uncertain("Thumbnail uncertain.")));
        db.save_job(&job).unwrap();
        apply(
            &db,
            &episode.id,
            "squarespace",
            ReviewResumeAction::RetryWrite,
            None,
        )
        .unwrap();
        let c = db.0.lock().unwrap();
        let text: String = c
            .query_row(
                "SELECT document FROM jobs WHERE episode_id=?1 AND operation='squarespace'",
                [&episode.id],
                |row| row.get(0),
            )
            .unwrap();
        let job: Job = serde_json::from_str(&text).unwrap();
        let result = job.result.as_ref().unwrap();
        assert_eq!(result["duplicateId"], "dup");
        assert!(result.get("thumbnailIdentity").is_none());
        assert!(result.get("previousCoverUrl").is_none());
        assert_eq!(result["stage"], "Duplicated");
    }
}
