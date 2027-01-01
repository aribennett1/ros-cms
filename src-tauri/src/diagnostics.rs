use crate::{domain::Result, jobs::Job, storage::Database};
use rusqlite::params;
use serde_json::{json, Value};

impl Database {
    /// Callers supply only selected status fields, never credentials, request URLs or raw bodies.
    /// Diagnostics must not interrupt an otherwise successful sync.
    pub fn record_sync(&self, job: &Job, event: &str, details: Value) {
        self.record_diagnostic(
            &job.episode_id,
            &job.operation,
            event,
            json!({"jobId":job.id,"status":details}),
        );
    }

    pub fn record_shorts(&self, short_id: Option<&str>, event: &str, details: Value) {
        self.record_diagnostic(
            "",
            "shorts",
            event,
            json!({"shortId":short_id,"status":details}),
        );
    }

    fn record_diagnostic(&self, episode_id: &str, operation: &str, event: &str, details: Value) {
        let Ok(c) = self.0.lock() else { return };
        let _ = c.execute(
            "INSERT INTO sync_diagnostics(recorded_at,episode_id,operation,event,details) VALUES(?1,?2,?3,?4,?5)",
            params![chrono::Utc::now().to_rfc3339(), episode_id, operation, event, details.to_string()],
        );
        let _ = c.execute(
            "DELETE FROM sync_diagnostics WHERE id <= (SELECT MAX(id)-2000 FROM sync_diagnostics)",
            [],
        );
    }

    pub fn sync_diagnostics(&self) -> Result<Value> {
        let c = self.0.lock().map_err(|_| "Database lock failed")?;
        let mut query = c.prepare("SELECT recorded_at,episode_id,operation,event,details FROM sync_diagnostics ORDER BY id")
            .map_err(|_| "Cannot read sync diagnostics")?;
        let rows = query.query_map([], |r| Ok(json!({
            "at":r.get::<_,String>(0)?, "episodeId":r.get::<_,String>(1)?,
            "operation":r.get::<_,String>(2)?, "event":r.get::<_,String>(3)?,
            "details":serde_json::from_str::<Value>(&r.get::<_,String>(4)?).unwrap_or(Value::Null)
        }))).map_err(|_| "Cannot read sync diagnostics")?;
        let events = rows
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|_| "Cannot read sync diagnostics")?;
        let mut episode_query = c
            .prepare("SELECT document FROM episodes ORDER BY rowid")
            .map_err(|_| "Cannot read diagnostic episode state")?;
        let episode_rows = episode_query
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|_| "Cannot read diagnostic episode state")?;
        let mut episodes = Vec::new();
        for row in episode_rows {
            let raw = row.map_err(|_| "Cannot read diagnostic episode state")?;
            let e: crate::domain::Episode =
                serde_json::from_str(&raw).map_err(|_| "Invalid episode state")?;
            let remote: serde_json::Map<String, Value> = e.remote.iter().map(|(kind,r)| (kind.clone(), json!({"id":r.id,"identity":r.identity,"verified":r.verified,"shared":r.shared,"published":r.published,"deletedAt":r.deleted_at}))).collect();
            episodes.push(json!({"id":e.id,"series":e.series,"title":e.title,"revision":e.revision,"updatedAt":e.updated_at,"publication":e.publish_at,"timezone":e.timezone,"operations":e.operations,"remote":remote,"torahSubmission":e.torah_submission.as_ref().map(|s| json!({"stage":s.stage,"lectureId":s.lecture_id,"uploadId":s.snapshot.upload_id,"driveVideoId":s.snapshot.drive_video_id,"requestedAt":s.requested_at,"submittedAt":s.submitted_at,"publication":s.snapshot.publication,"speaker":s.snapshot.config.speaker,"series":s.snapshot.config.series,"category":s.snapshot.config.category,"subcategory":s.snapshot.config.subcategory}))}));
        }
        let mut job_query = c
            .prepare("SELECT document FROM jobs ORDER BY rowid")
            .map_err(|_| "Cannot read diagnostic job state")?;
        let job_rows = job_query
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|_| "Cannot read diagnostic job state")?;
        let mut jobs = Vec::new();
        for row in job_rows {
            let raw = row.map_err(|_| "Cannot read diagnostic job state")?;
            let j: Job = serde_json::from_str(&raw).map_err(|_| "Invalid diagnostic job state")?;
            let checkpoint: serde_json::Map<String, Value> = [
                "stage",
                "name",
                "requested",
                "uploadId",
                "duplicateId",
                "sourceId",
                "publishAt",
                "thumbnailIdentity",
            ]
            .iter()
            .filter_map(|key| {
                j.result
                    .as_ref()
                    .and_then(|r| r.get(*key))
                    .map(|v| ((*key).into(), v.clone()))
            })
            .collect();
            jobs.push(json!({"id":j.id,"episodeId":j.episode_id,"operation":j.operation,"state":j.state,"attempts":j.attempts,"nextAttempt":j.next_attempt,"initiating":j.initiating,"progress":j.progress,"message":j.message,"fingerprint":j.fingerprint,"checkpoint":checkpoint}));
        }
        let mut short_query = c
            .prepare("SELECT document FROM shorts ORDER BY published_at DESC")
            .map_err(|_| "Cannot read diagnostic Shorts state")?;
        let short_rows = short_query
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|_| "Cannot read diagnostic Shorts state")?;
        let mut shorts = Vec::new();
        for row in short_rows {
            let raw = row.map_err(|_| "Cannot read diagnostic Shorts state")?;
            // A damaged Shorts record must not prevent exporting episode diagnostics.
            let short: crate::shorts::Short = match serde_json::from_str(&raw) {
                Ok(short) => short,
                Err(_) => {
                    shorts.push(json!({"error":"Invalid Short record"}));
                    continue;
                }
            };
            shorts.push(json!({"id":short.id,"title":short.title,"publishedAt":short.published_at,
                "width":short.width,"height":short.height,"status":short.status,
                "hasLocalFileReference":short.local_path.is_some(),"downloadedAt":short.downloaded_at,
                "processedAt":short.processed_at,"lastError":short.last_error,"ingestion":short.ingestion}));
        }
        let mut shorts_state = serde_json::Map::new();
        for key in [
            "initial_since",
            "last_checked",
            "last_requested",
            "last_poll_started",
            "last_poll_finished",
            "poll_status",
            "progress",
            "summary",
            "error",
        ] {
            use rusqlite::OptionalExtension;
            let value: Option<String> = c
                .query_row("SELECT value FROM shorts_state WHERE key=?1", [key], |r| {
                    r.get(0)
                })
                .optional()
                .map_err(|_| "Cannot read diagnostic Shorts polling state")?;
            shorts_state.insert(key.into(), value.map(Value::String).unwrap_or(Value::Null));
        }
        Ok(
            json!({"version":3,"shorts":{"state":shorts_state,"records":shorts},"appVersion":env!("CARGO_PKG_VERSION"),"buildRevision":option_env!("ROS_BUILD_REVISION").unwrap_or("local"),"exportedAt":chrono::Utc::now().to_rfc3339(),"events":events,"episodes":episodes,"jobs":jobs}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::*;
    #[test]
    fn export_contains_checkpoint_state_without_credentials_or_raw_payloads() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().join("diagnostics.sqlite")).unwrap();
        let mut e = Episode::new("qa", None, "UTC").unwrap();
        e.show_notes = "private-description-sentinel".into();
        db.insert(&e).unwrap();
        db.queue(&e, "torahIngest", "video".into()).unwrap();
        let mut job = db.claim().unwrap().unwrap();
        job.session = Some("private-session-sentinel".into());
        job.result = Some(
            json!({"uploadId":"saved-upload","token":"private-token-sentinel","raw":"private-body-sentinel"}),
        );
        db.save_job(&job).unwrap();
        let export = db.sync_diagnostics().unwrap();
        assert_eq!(export["version"], 3);
        assert_eq!(export["jobs"][0]["checkpoint"]["uploadId"], "saved-upload");
        assert_eq!(export["episodes"][0]["id"], e.id);
        let text = export.to_string();
        for secret in [
            "private-description-sentinel",
            "private-session-sentinel",
            "private-token-sentinel",
            "private-body-sentinel",
        ] {
            assert!(!text.contains(secret));
        }
    }
}

#[cfg(test)]
mod shorts_tests {
    use super::*;
    use crate::shorts::Short;
    #[test]
    fn exports_shorts_activity_and_polling_checkpoints_without_local_paths_or_source_links() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().join("test.sqlite")).unwrap();
        let short = Short {
            id: "video-id".into(),
            status: "downloaded".into(),
            local_path: Some("/private-home-sentinel/short.mp4".into()),
            ..Default::default()
        };
        db.save_short(&short, true).unwrap();
        db.set_shorts_meta("initial_since", "2026-12-25T00:00:00Z")
            .unwrap();
        db.set_shorts_meta("error", "Video metadata unavailable")
            .unwrap();
        db.set_shorts_meta("downloadUrl", "signed-download-url-sentinel")
            .unwrap();
        db.record_shorts(None, "sync_requested", json!({"vaultReady":true}));
        db.record_shorts(
            Some(&short.id),
            "video_classified",
            json!({"width":720,"height":1280,"rotation":null,"effectiveRotation":"none"}),
        );
        let export = db.sync_diagnostics().unwrap();
        assert_eq!(export["version"], 3);
        assert_eq!(
            export["shorts"]["state"]["error"],
            "Video metadata unavailable"
        );
        assert_eq!(export["shorts"]["records"][0]["id"], short.id);
        assert_eq!(export["events"][1]["operation"], "shorts");
        assert_eq!(export["events"][1]["details"]["shortId"], short.id);
        assert_eq!(export["events"][1]["details"]["status"]["height"], 1280);
        for secret in ["private-home-sentinel", "signed-download-url-sentinel"] {
            assert!(!export.to_string().contains(secret));
        }
    }
    #[test]
    fn damaged_short_does_not_block_diagnostic_export() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().join("test.sqlite")).unwrap();
        db.0.lock()
            .unwrap()
            .execute("INSERT INTO shorts VALUES('broken','','broken-json')", [])
            .unwrap();
        let export = db.sync_diagnostics().unwrap();
        assert_eq!(
            export["shorts"]["records"][0]["error"],
            "Invalid Short record"
        );
    }
}
