use crate::{domain::Result, jobs::Job, storage::Database};
use chrono::Utc;
use rusqlite::{params, OptionalExtension};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewResumeAction {
    Reconcile,
    RetryWrite,
}

pub fn supports(operation: &str) -> bool {
    matches!(operation, "audio" | "audioRename")
}

pub fn apply(
    db: &Database,
    episode_id: &str,
    operation: &str,
    action: ReviewResumeAction,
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
    job.initiating = false;
    job.state = "Pending".into();
    job.attempts = 0;
    job.next_attempt = Utc::now().timestamp();
    job.message.clear();
    match action {
        ReviewResumeAction::Reconcile => {
            job.require_listed_object = true;
            job.result = None;
            job.session = None;
            job.offset = 0;
        }
        ReviewResumeAction::RetryWrite => {
            job.require_listed_object = false;
            job.result = None;
            job.session = None;
            job.offset = 0;
        }
    }
    c.execute(
        "UPDATE jobs SET state='Pending',attempts=0,next_attempt=?2,document=?3 WHERE id=?1",
        params![
            job.id,
            job.next_attempt,
            serde_json::to_string(&job).map_err(|_| "Invalid job")?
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
        apply(&db, &episode.id, "audio", ReviewResumeAction::Reconcile).unwrap();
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
        apply(&db, &episode.id, "audio", ReviewResumeAction::RetryWrite).unwrap();
        let job = review_job(&db, &episode.id);
        assert!(job.result.is_none());
        assert_eq!(job.state, "Pending");
    }
    #[test]
    fn unsupported_operation_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().join("db")).unwrap();
        let episode = Episode::new("qa", None, "UTC").unwrap();
        assert!(apply(
            &db,
            &episode.id,
            "squarespace",
            ReviewResumeAction::Reconcile
        )
        .is_err());
    }
}
