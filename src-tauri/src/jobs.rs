use crate::{domain::*, storage::Database};
use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Job {
    pub id: String,
    pub episode_id: String,
    pub operation: String,
    pub fingerprint: String,
    pub state: String,
    pub attempts: u32,
    pub next_attempt: i64,
    pub progress: f64,
    pub message: String,
    pub session: Option<String>,
    pub offset: u64,
    pub initiating: bool,
    pub result: Option<serde_json::Value>,
    pub media_identity: Option<String>,
    #[serde(default)]
    pub youtube_channel_id: Option<String>,
    /// When true, the job must match a file visible at the derived object name (not only a saved file ID).
    #[serde(default)]
    pub require_listed_object: bool,
}
impl Database {
    pub fn authorize_squarespace_draft(&self, id: &str, settings: &Settings) -> Result<()> {
        let c = self.0.lock().map_err(|_| "Database lock failed")?;
        let raw: String = c
            .query_row("SELECT document FROM episodes WHERE id=?1", [id], |r| {
                r.get(0)
            })
            .map_err(|_| "Episode not found")?;
        let episode: Episode = serde_json::from_str(&raw).map_err(|_| "Invalid saved episode")?;
        let p = crate::integrations::squarespace_plan::plan(
            &episode,
            settings,
            &derive(&episode, settings),
        );
        if !p.blockers.is_empty() {
            return Err(p.blockers.join(" "));
        }
        let busy:bool=c.query_row("SELECT EXISTS(SELECT 1 FROM jobs WHERE episode_id=?1 AND operation='squarespace' AND state IN ('Pending','Running','Review required'))",[id],|r|r.get(0)).map_err(|_| "Cannot check draft work")?;
        if busy {
            return Err("A draft operation is already pending, running, or awaiting remote review. It will not be duplicated.".into());
        }
        let fp = crate::integrations::squarespace_plan::draft_fingerprint(&episode, settings);
        let failed:bool=c.query_row("SELECT EXISTS(SELECT 1 FROM jobs WHERE episode_id=?1 AND operation='squarespace' AND fingerprint=?2 AND state IN ('Failed','Authentication required'))",params![id,fp],|r|r.get(0)).map_err(|_| "Cannot check draft checkpoint")?;
        if failed {
            return Err(
                "Use Retry operation for this failed draft to retain its saved checkpoint.".into(),
            );
        }
        enqueue(&c, &episode, "squarespace", fp)
    }
    pub fn latest_job(&self, id: &str, operation: &str) -> Result<Job> {
        let c = self.0.lock().map_err(|_| "Database lock failed")?;
        let raw: String = c.query_row("SELECT document FROM jobs WHERE episode_id=?1 AND operation=?2 ORDER BY rowid DESC LIMIT 1", params![id, operation], |r|r.get(0))
            .map_err(|_| "No saved operation is available to inspect")?;
        serde_json::from_str(&raw).map_err(|_| "Invalid saved job".into())
    }
    pub fn queue(&self, e: &Episode, operation: &str, fingerprint: String) -> Result<()> {
        let c = self.0.lock().map_err(|_| "Database lock failed")?;
        enqueue(&c, e, operation, fingerprint)
    }
    pub fn save_job(&self, job: &Job) -> Result<()> {
        let c = self.0.lock().map_err(|_| "Database lock failed")?;
        c.execute(
            "UPDATE jobs SET state=?2,attempts=?3,next_attempt=?4,document=?5 WHERE id=?1",
            params![
                job.id,
                job.state,
                job.attempts,
                job.next_attempt,
                serde_json::to_string(job).map_err(|_| "Invalid job")?
            ],
        )
        .map_err(|_| "Cannot persist job")?;
        Ok(())
    }
    pub fn claim(&self) -> Result<Option<Job>> {
        let c = self.0.lock().map_err(|_| "Database lock failed")?;
        let text:Option<String>=c.query_row("SELECT document FROM jobs j WHERE state='Pending' AND next_attempt<=?1 AND NOT EXISTS (SELECT 1 FROM episode_removals removal WHERE removal.episode_id=j.episode_id) AND NOT EXISTS (SELECT 1 FROM jobs running WHERE running.episode_id=j.episode_id AND (CASE WHEN running.operation IN ('audio','audioRename','audioCleanup') THEN 'backblaze' WHEN running.operation IN ('driveVideo','driveVideoSharing','driveVideoCleanup') THEN 'driveVideoResource' WHEN running.operation IN ('torahIngest','torahSubmit') THEN 'torahResource' WHEN running.operation IN ('youtube','youtubeMetadata','youtubeThumbnail','youtubeCleanup','squarespace') THEN 'youtubeResource' ELSE running.operation END)=(CASE WHEN j.operation IN ('audio','audioRename','audioCleanup') THEN 'backblaze' WHEN j.operation IN ('driveVideo','driveVideoSharing','driveVideoCleanup') THEN 'driveVideoResource' WHEN j.operation IN ('torahIngest','torahSubmit') THEN 'torahResource' WHEN j.operation IN ('youtube','youtubeMetadata','youtubeThumbnail','youtubeCleanup','squarespace') THEN 'youtubeResource' ELSE j.operation END) AND running.state='Running' ) ORDER BY rowid LIMIT 1",[Utc::now().timestamp()],|r|r.get(0)).optional().map_err(|_|"Cannot read job queue")?;
        let Some(text) = text else { return Ok(None) };
        let mut job: Job = serde_json::from_str(&text).map_err(|_| "Invalid saved job")?;
        job.state = "Running".into();
        c.execute(
            "UPDATE jobs SET state='Running',document=?2 WHERE id=?1",
            params![
                job.id,
                serde_json::to_string(&job).map_err(|_| "Invalid job")?
            ],
        )
        .map_err(|_| "Cannot claim job")?;
        Ok(Some(job))
    }
    pub fn recover(&self) -> Result<()> {
        let c = self.0.lock().map_err(|_| "Database lock failed")?;
        let mut query = c
            .prepare("SELECT document FROM jobs WHERE state='Running'")
            .map_err(|_| "Cannot recover jobs")?;
        let all = query
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|_| "Cannot recover jobs")?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|_| "Cannot recover jobs")?;
        drop(query);
        for raw in all {
            let mut job: Job = serde_json::from_str(&raw).map_err(|_| "Invalid saved job")?;
            if job.operation == "torahSubmit" && job.initiating {
                let episode: String = c
                    .query_row(
                        "SELECT document FROM episodes WHERE id=?1",
                        [&job.episode_id],
                        |row| row.get(0),
                    )
                    .map_err(|_| "Cannot reconcile submission")?;
                let episode: Episode =
                    serde_json::from_str(&episode).map_err(|_| "Invalid saved episode")?;
                if episode
                    .torah_submission
                    .as_ref()
                    .is_some_and(|s| s.stage == "Lecture created" || s.stage == "Submitted")
                {
                    job.initiating = false;
                }
            }
            job.state = if job.initiating && job.session.is_none() && job.result.is_none() {
                "Review required"
            } else {
                "Pending"
            }
            .into();
            job.message = if job.state == "Review required" {
                "Interrupted creation may have succeeded. Inspect the remote destination before retrying.".into()
            } else {
                String::new()
            };
            c.execute(
                "UPDATE jobs SET state=?2,document=?3 WHERE id=?1",
                params![
                    job.id,
                    job.state,
                    serde_json::to_string(&job).map_err(|_| "Invalid job")?
                ],
            )
            .map_err(|_| "Cannot recover job")?;
        }
        Ok(())
    }
    pub fn cancel_pending(&self, id: &str, operation: &str, current: &str) -> Result<()> {
        let c = self.0.lock().map_err(|_| "Database lock failed")?;
        c.execute("UPDATE jobs SET state='Cancelled' WHERE episode_id=?1 AND operation=?2 AND fingerprint<>?3 AND state='Pending'",params![id,operation,current]).map_err(|_|"Cannot supersede job")?;
        Ok(())
    }
    pub fn retry(&self, id: &str, operation: &str) -> Result<()> {
        self.retry_current(id, operation, None)
    }
    pub fn retry_current(
        &self,
        id: &str,
        operation: &str,
        fingerprint: Option<String>,
    ) -> Result<()> {
        let c = self.0.lock().map_err(|_| "Database lock failed")?;
        let text:Option<String>=c.query_row("SELECT document FROM jobs WHERE episode_id=?1 AND operation=?2 AND state IN ('Failed','Authentication required') ORDER BY rowid DESC LIMIT 1",params![id,operation],|r|r.get(0)).optional().map_err(|_|"Cannot retry operation")?;
        let Some(text) = text else {
            return Err("No failed operation is available for retry. Ambiguous operations require remote review.".into());
        };
        let mut job: Job = serde_json::from_str(&text).map_err(|_| "Invalid job")?;
        if let Some(fingerprint) = fingerprint {
            job.fingerprint = fingerprint;
        }
        job.state = "Pending".into();
        job.attempts = 0;
        job.next_attempt = 0;
        c.execute(
            "UPDATE jobs SET state='Pending',attempts=0,next_attempt=0,document=?2,fingerprint=?3 WHERE id=?1",
            params![
                job.id,
                serde_json::to_string(&job).map_err(|_| "Invalid job")?,
                job.fingerprint
            ],
        )
        .map_err(|_| "Cannot retry operation")?;
        Ok(())
    }
}
#[derive(Debug)]
pub struct Failure {
    pub message: String,
    pub retryable: bool,
    pub ambiguous: bool,
    pub waiting: bool,
    pub authentication: bool,
}
impl Failure {
    pub fn authentication(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            retryable: false,
            ambiguous: false,
            waiting: false,
            authentication: true,
        }
    }
    pub fn waiting(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            retryable: true,
            ambiguous: false,
            waiting: true,
            authentication: false,
        }
    }
    pub fn permanent(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            retryable: false,
            ambiguous: false,
            waiting: false,
            authentication: false,
        }
    }
    pub fn transient(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            retryable: true,
            ambiguous: false,
            waiting: false,
            authentication: false,
        }
    }
    pub fn uncertain(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            retryable: false,
            ambiguous: true,
            waiting: false,
            authentication: false,
        }
    }
}
impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self::permanent(message)
    }
}
pub fn complete(job: &mut Job, outcome: std::result::Result<(), Failure>) {
    match outcome {
        Ok(()) => {
            job.state = "Completed".into();
            job.progress = 100.;
            job.message.clear();
        }
        Err(error) => {
            if error.authentication {
                job.state = "Authentication required".into();
                job.message = error.message;
                return;
            }
            if error.waiting {
                job.state = "Pending".into();
                job.next_attempt = Utc::now().timestamp() + 15;
                job.message = error.message;
                return;
            }
            job.attempts += 1;
            job.message = error.message;
            if error.ambiguous {
                job.state = "Review required".into();
            } else if error.retryable && job.attempts < 4 {
                job.state = "Pending".into();
                job.next_attempt = Utc::now().timestamp() + 2_i64.pow(job.attempts + 1);
            } else {
                job.state = "Failed".into();
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn replacement_cleanup_serializes_with_upload_metadata_and_website() {
        for operation in [
            "youtube",
            "youtubeMetadata",
            "youtubeThumbnail",
            "squarespace",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let db = Database::open(&dir.path().join("db")).unwrap();
            let e = Episode::new("qa", None, "UTC").unwrap();
            db.insert(&e).unwrap();
            db.queue(&e, "youtubeCleanup", "new-id".into()).unwrap();
            db.queue(&e, operation, "desired".into()).unwrap();
            let mut cleanup = db.claim().unwrap().unwrap();
            assert_eq!(cleanup.operation, "youtubeCleanup");
            assert!(db.claim().unwrap().is_none());
            assert!(db.select_media(&e.id, "video", Media::default()).is_err());
            cleanup.state = "Completed".into();
            db.save_job(&cleanup).unwrap();
            assert_eq!(db.claim().unwrap().unwrap().operation, operation);
        }
    }
    #[test]
    fn media_replacement_retains_original_until_upload_and_blocks_ambiguous_uploads() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().join("db")).unwrap();
        let mut e = Episode::new("qa", None, "UTC").unwrap();
        e.remote.insert(
            "youtube".into(),
            Resource {
                id: "original".into(),
                ..Default::default()
            },
        );
        db.insert(&e).unwrap();
        db.select_media(
            &e.id,
            "video",
            Media {
                identity: "replacement".into(),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(db.get(&e.id).unwrap().remote["youtube"].id, "original");
        db.queue(&e, "youtube", "replacement".into()).unwrap();
        let mut job = db.claim().unwrap().unwrap();
        job.state = "Review required".into();
        db.save_job(&job).unwrap();
        assert!(db.select_media(&e.id, "video", Media::default()).is_err());
        assert_eq!(
            db.get(&e.id).unwrap().media["video"].identity,
            "replacement"
        );
    }
    #[test]
    fn dedup_and_ambiguous_recovery() {
        let d = tempfile::tempdir().unwrap();
        let db = Database::open(&d.path().join("db")).unwrap();
        let e = Episode::new("qa", None, "UTC").unwrap();
        db.insert(&e).unwrap();
        db.queue(&e, "youtube", "a".into()).unwrap();
        db.queue(&e, "youtube", "a".into()).unwrap();
        let mut job = db.claim().unwrap().unwrap();
        assert!(db.claim().unwrap().is_none());
        job.initiating = true;
        db.save_job(&job).unwrap();
        db.recover().unwrap();
        assert!(db.claim().unwrap().is_none());
        assert!(db.retry(&e.id, "youtube").is_err());
    }
    #[test]
    fn authentication_pauses_without_losing_checkpoint_or_consuming_retries() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().join("auth.sqlite")).unwrap();
        let e = Episode::new("main", Some(1), "UTC").unwrap();
        db.insert(&e).unwrap();
        db.queue(&e, "squarespace", "goal".into()).unwrap();
        let mut job = db.claim().unwrap().unwrap();
        job.result = Some(serde_json::json!({"duplicateId":"saved-copy"}));
        complete(&mut job, Err(Failure::authentication("Verify connection")));
        assert_eq!(job.state, "Authentication required");
        assert_eq!(job.attempts, 0);
        db.save_job(&job).unwrap();
        assert!(db.claim().unwrap().is_none());
        db.retry(&e.id, "squarespace").unwrap();
        let resumed = db.claim().unwrap().unwrap();
        assert_eq!(resumed.result.unwrap()["duplicateId"], "saved-copy");
    }
    #[test]
    fn bounded_retry() {
        let mut job = Job {
            id: "1".into(),
            episode_id: "e".into(),
            operation: "test".into(),
            fingerprint: "x".into(),
            state: "Running".into(),
            attempts: 0,
            next_attempt: 0,
            progress: 0.,
            message: String::new(),
            session: None,
            offset: 0,
            initiating: false,
            result: None,
            media_identity: None,
            youtube_channel_id: None,
            require_listed_object: false,
        };
        for _ in 0..4 {
            complete(&mut job, Err(Failure::transient("retry")));
        }
        assert_eq!(job.state, "Failed");
    }
}

#[cfg(test)]
mod regression_tests {
    use super::*;
    #[test]
    fn returning_to_previous_metadata_requeues_completed_snapshot() {
        let d = tempfile::tempdir().unwrap();
        let db = Database::open(&d.path().join("db")).unwrap();
        let mut e = Episode::new("qa", None, "UTC").unwrap();
        db.insert(&e).unwrap();
        db.queue(&e, "youtubeMetadata", "title-a".into()).unwrap();
        let mut first = db.claim().unwrap().unwrap();
        first.state = "Completed".into();
        db.save_job(&first).unwrap();
        e.operations.insert(
            "youtubeMetadata".into(),
            Operation {
                fingerprint: "title-b".into(),
                status: "Synchronized".into(),
                ..Default::default()
            },
        );
        db.queue(&e, "youtubeMetadata", "title-a".into()).unwrap();
        assert_eq!(db.claim().unwrap().unwrap().fingerprint, "title-a");
    }
    #[test]
    fn b2_upload_and_rename_cannot_run_concurrently() {
        let d = tempfile::tempdir().unwrap();
        let db = Database::open(&d.path().join("db")).unwrap();
        let e = Episode::new("qa", None, "UTC").unwrap();
        db.insert(&e).unwrap();
        db.queue(&e, "audio", "one".into()).unwrap();
        db.queue(&e, "audioRename", "two".into()).unwrap();
        db.queue(&e, "audioCleanup", "three".into()).unwrap();
        assert!(db.claim().unwrap().is_some());
        assert!(db.claim().unwrap().is_none());
    }
}

pub(crate) fn enqueue(
    c: &Connection,
    e: &Episode,
    operation: &str,
    fingerprint: String,
) -> Result<()> {
    if e.operations
        .get(operation)
        .is_some_and(|op| op.fingerprint == fingerprint)
    {
        return Ok(());
    }
    let job = Job {
        id: uuid::Uuid::new_v4().to_string(),
        episode_id: e.id.clone(),
        operation: operation.into(),
        fingerprint,
        state: "Pending".into(),
        attempts: 0,
        next_attempt: Utc::now().timestamp(),
        progress: 0.,
        message: String::new(),
        session: None,
        offset: 0,
        initiating: false,
        result: None,
        media_identity: None,
        youtube_channel_id: None,
        require_listed_object: false,
    };
    c.execute("INSERT INTO jobs(id,episode_id,operation,fingerprint,state,document) VALUES(?1,?2,?3,?4,?5,?6) ON CONFLICT(episode_id,operation,fingerprint) DO UPDATE SET id=excluded.id,state='Pending',attempts=0,next_attempt=0,document=excluded.document WHERE jobs.state IN ('Completed','Cancelled')",params![job.id,job.episode_id,job.operation,job.fingerprint,job.state,serde_json::to_string(&job).map_err(|_|"Invalid job")?]).map_err(|_|"Cannot queue operation")?;
    Ok(())
}
