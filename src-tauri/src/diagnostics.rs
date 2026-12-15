use crate::{domain::Result, jobs::Job, storage::Database};
use rusqlite::params;
use serde_json::{json, Value};

impl Database {
    /// Callers supply only selected status fields, never credentials, request URLs or raw bodies.
    /// Diagnostics must not interrupt an otherwise successful sync.
    pub fn record_sync(&self, job: &Job, event: &str, details: Value) {
        let Ok(c) = self.0.lock() else { return };
        let _ = c.execute(
            "INSERT INTO sync_diagnostics(recorded_at,episode_id,operation,event,details) VALUES(?1,?2,?3,?4,?5)",
            params![chrono::Utc::now().to_rfc3339(), job.episode_id, job.operation, event,
                json!({"jobId":job.id,"status":details}).to_string()],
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
        Ok(json!({"version":1,"exportedAt":chrono::Utc::now().to_rfc3339(),"events":events}))
    }
}
