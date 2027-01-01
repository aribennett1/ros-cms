use crate::{
    domain::Result,
    integrations::{google, torah_shorts},
    storage::Database,
    AppState,
};
use chrono::{DateTime, Duration, Utc};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::Arc;
use tauri::{Emitter, Manager, State};
use ts_rs::TS;

#[derive(Clone, Debug, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../src/types/")]
pub struct Short {
    pub id: String,
    pub title: String,
    pub published_at: String,
    pub width: u32,
    pub height: u32,
    pub status: String,
    pub local_path: Option<String>,
    pub downloaded_at: Option<String>,
    pub processed_at: Option<String>,
    pub last_error: Option<String>,
    #[serde(default)]
    pub ingestion: torah_shorts::ShortsIngestion,
}
#[derive(Clone, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../src/types/")]
pub struct ShortsView {
    pub items: Vec<Short>,
    pub last_checked: Option<String>,
    pub last_error: Option<String>,
    pub syncing: bool,
    pub progress: Option<String>,
}
impl Database {
    pub fn shorts(&self) -> Result<Vec<Short>> {
        let c = self.0.lock().map_err(|_| "Database lock failed")?;
        let mut q = c
            .prepare("SELECT document FROM shorts ORDER BY published_at DESC")
            .map_err(|_| "Cannot read Shorts")?;
        let rows = q
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|_| "Cannot read Shorts")?;
        rows.map(|r| {
            serde_json::from_str(&r.map_err(|_| "Cannot read Short")?)
                .map_err(|_| "Invalid Short record".into())
        })
        .collect()
    }
    pub fn save_short(&self, short: &Short, insert_only: bool) -> Result<()> {
        let c = self.0.lock().map_err(|_| "Database lock failed")?;
        let sql = if insert_only {
            "INSERT OR IGNORE INTO shorts(id,published_at,document) VALUES(?1,?2,?3)"
        } else {
            "UPDATE shorts SET published_at=?2,document=json_set(?3,'$.processedAt',coalesce(json_extract(document,'$.processedAt'),json_extract(?3,'$.processedAt'))) WHERE id=?1"
        };
        c.execute(
            sql,
            params![
                short.id,
                short.published_at,
                serde_json::to_string(short).map_err(|_| "Invalid Short")?
            ],
        )
        .map_err(|_| "Cannot save Short")?;
        Ok(())
    }
    // Discovery may refresh unresolved records, but must preserve a manual ignore.
    pub fn save_discovery_short(&self, short: &Short) -> Result<()> {
        self.0.lock().map_err(|_| "Database lock failed")?.execute(
            "INSERT INTO shorts(id,published_at,document) VALUES(?1,?2,?3) ON CONFLICT(id) DO UPDATE SET published_at=excluded.published_at,document=excluded.document WHERE json_extract(shorts.document,'$.status')='metadata_pending'",
            params![short.id, short.published_at, serde_json::to_string(short).map_err(|_| "Invalid Short")?],
        ).map_err(|_| "Cannot save discovered video")?;
        Ok(())
    }
    pub fn ignore_short(&self, id: &str) -> Result<()> {
        let count = self.0.lock().map_err(|_| "Database lock failed")?.execute(
            "UPDATE shorts SET document=json_set(document,'$.status','ignored','$.lastError',NULL) WHERE id=?1 AND json_extract(document,'$.status')='metadata_pending'", [id],
        ).map_err(|_| "Cannot ignore video")?;
        if count == 0 {
            return Err("Only a video waiting for metadata can be ignored".into());
        }
        Ok(())
    }
    pub fn remove_unresolved_short(&self, id: &str) -> Result<()> {
        self.0.lock().map_err(|_| "Database lock failed")?.execute(
            "DELETE FROM shorts WHERE id=?1 AND json_extract(document,'$.status')='metadata_pending'", [id],
        ).map_err(|_| "Cannot remove unresolved video")?;
        Ok(())
    }
    pub fn mark_short_processed(&self, id: &str) -> Result<()> {
        let c = self.0.lock().map_err(|_| "Database lock failed")?;
        let count = c.execute("UPDATE shorts SET document=json_set(document,'$.processedAt',?2) WHERE id=?1 AND json_extract(document,'$.status') IN ('downloaded','imported')", params![id, Utc::now().to_rfc3339()]).map_err(|_| "Cannot mark Short processed")?;
        if count == 0 {
            return Err("Only an imported Short can be marked processed".into());
        }
        Ok(())
    }
    pub fn shorts_meta(&self, key: &str) -> Result<Option<String>> {
        self.0
            .lock()
            .map_err(|_| "Database lock failed")?
            .query_row("SELECT value FROM shorts_state WHERE key=?1", [key], |r| {
                r.get(0)
            })
            .optional()
            .map_err(|_| "Cannot read Shorts state".into())
    }
    pub fn set_shorts_meta(&self, key: &str, value: &str) -> Result<()> {
        self.0.lock().map_err(|_| "Database lock failed")?.execute("INSERT INTO shorts_state VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value", params![key,value]).map_err(|_| "Cannot save Shorts state")?;
        Ok(())
    }
}
pub fn unread(items: &[Short]) -> i64 {
    items
        .iter()
        .filter(|s| {
            matches!(s.status.as_str(), "downloaded" | "imported") && s.processed_at.is_none()
        })
        .count() as i64
}
pub fn changed(state: &AppState) {
    if let Ok(items) = state.db.shorts() {
        let count = unread(&items);
        let updated = state
            .handle
            .get_webview_window("main")
            .is_some_and(|window| {
                window
                    .set_badge_count(if count == 0 { None } else { Some(count) })
                    .is_ok()
            });
        let previous = state
            .shorts_badge_count
            .swap(count, std::sync::atomic::Ordering::Relaxed);
        if previous != count || !updated {
            state.db.record_shorts(
                None,
                "notification_updated",
                json!({"unprocessedCount":count,"nativeBadgeUpdated":updated}),
            );
        }
    }
    let _ = state.handle.emit("shorts-changed", ());
}
#[tauri::command]
pub fn list_shorts(state: State<'_, Arc<AppState>>) -> Result<ShortsView> {
    shorts_view(
        &state.db,
        state
            .shorts_polling
            .load(std::sync::atomic::Ordering::Relaxed),
    )
}
fn shorts_view(db: &Database, syncing: bool) -> Result<ShortsView> {
    let items: Vec<_> = db
        .shorts()?
        .into_iter()
        .filter(|s| s.processed_at.is_none() && s.status != "ignored")
        .collect();
    let mut last_error = db.shorts_meta("error")?.filter(|s| !s.is_empty());
    let mut progress = db.shorts_meta("progress")?;
    // A saved poll warning may predate a manual ignore, including after restart.
    // Reconcile it with unresolved records without making any YouTube requests.
    if last_error
        .as_deref()
        .is_some_and(|error| error.contains("video(s) need metadata before discovery can finish."))
    {
        let pending: Vec<_> = items
            .iter()
            .filter(|s| s.status == "metadata_pending")
            .collect();
        last_error = pending
            .first()
            .map(|first| metadata_warning(pending.len(), first.last_error.as_deref()));
        if last_error.is_none()
            && progress
                .as_deref()
                .is_some_and(|p| p.starts_with("Sync needs attention."))
        {
            progress = None;
        }
    }
    Ok(ShortsView {
        items,
        last_checked: db.shorts_meta("last_checked")?,
        last_error,
        syncing,
        progress,
    })
}

#[tauri::command]
pub fn sync_shorts(state: State<'_, Arc<AppState>>) -> Result<()> {
    let ready = crate::auth::ready();
    state
        .db
        .record_shorts(None, "sync_requested", json!({"vaultReady":ready}));
    if !ready {
        return Err("Unlock the credential vault in Settings to sync Shorts".into());
    }
    state
        .db
        .set_shorts_meta("last_requested", &Utc::now().to_rfc3339())?;
    state
        .db
        .set_shorts_meta("progress", "Sync requested. Waiting for the Shorts worker…")?;
    state.shorts_wake.notify_one();
    let _ = state.handle.emit("shorts-changed", ());
    Ok(())
}
#[tauri::command]
pub async fn update_short(
    state: State<'_, Arc<AppState>>,
    id: String,
    action: String,
) -> Result<()> {
    let mut short = state
        .db
        .shorts()?
        .into_iter()
        .find(|s| s.id == id)
        .ok_or("Short not found")?;
    match action.as_str() {
        "ignore" if short.status == "metadata_pending" => {
            state.db.ignore_short(&id)?;
            state
                .db
                .record_shorts(Some(&id), "manual_action", json!({"action":"ignore"}));
            changed(&state);
            return Ok(());
        }
        "processed" if matches!(short.status.as_str(), "downloaded" | "imported") => {
            state.db.mark_short_processed(&id)?;
            state
                .db
                .record_shorts(Some(&id), "manual_action", json!({"action":"processed"}));
            changed(&state);
            return Ok(());
        }
        "retry-ingestion"
            if matches!(short.ingestion.status.as_str(), "failed" | "review")
                && short.status != "metadata_pending"
                && short.status != "ignored" =>
        {
            short.ingestion.status = "pending".into();
            short.ingestion.error = None;
            short.ingestion.next_attempt = 0;
        }
        "reveal" if short.status == "downloaded" => {
            let path = short.local_path.ok_or("No downloaded file")?;
            if !std::path::Path::new(&path).is_file() {
                return Err("The downloaded file has moved or was deleted".into());
            }
            #[cfg(target_os = "macos")]
            std::process::Command::new("open")
                .args(["-R", &path])
                .spawn()
                .map_err(|_| "Cannot reveal file in Finder")?;
            #[cfg(not(target_os = "macos"))]
            open::that(
                std::path::Path::new(&path)
                    .parent()
                    .ok_or("Invalid file path")?,
            )
            .map_err(|_| "Cannot open download folder")?;
            return Ok(());
        }
        _ => return Err("This action is unavailable for this Short".into()),
    }
    state.db.save_short(&short, false)?;
    state
        .db
        .record_shorts(Some(&id), "manual_action", json!({"action":action}));
    changed(&state);
    Ok(())
}
fn parse_time(value: &str) -> Result<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value)
        .map(|d| d.with_timezone(&Utc))
        .map_err(|_| "Invalid Shorts poll timestamp".into())
}
// Persist the initial boundary before network requests so failed initialization
// cannot move the seven-day window forward and silently lose videos.
fn discovery_since(db: &Database, started: DateTime<Utc>) -> Result<DateTime<Utc>> {
    let initial = match db.shorts_meta("initial_since")? {
        Some(value) => value,
        None => {
            let value = (started - Duration::days(7)).to_rfc3339();
            db.set_shorts_meta("initial_since", &value)?;
            value
        }
    };
    parse_time(&db.shorts_meta("last_checked")?.unwrap_or(initial))
}
async fn poll(state: &AppState) -> Result<()> {
    let started = Utc::now();
    let since = discovery_since(&state.db, started)?;
    state.db.record_shorts(
        None,
        "discovery_window",
        json!({"since":since.to_rfc3339(),"until":started.to_rfc3339()}),
    );
    let report = google::discover_shorts(state, since, started).await?;
    finish_discovery(&state.db, started, &report)
}
fn metadata_warning(count: usize, first_error: Option<&str>) -> String {
    format!("{count} video(s) need metadata before discovery can finish. {} Other qualifying videos continue importing into Torah Anytime; the checkpoint is retained for retry.", first_error.unwrap_or("Check Shorts diagnostics for details."))
}
fn finish_discovery(
    db: &Database,
    started: DateTime<Utc>,
    report: &google::ShortsDiscovery,
) -> Result<()> {
    db.set_shorts_meta(
        "summary",
        &serde_json::to_string(report).map_err(|_| "Cannot save Shorts discovery summary")?,
    )?;
    db.record_shorts(
        None,
        "discovery_finished",
        serde_json::to_value(report).unwrap_or_default(),
    );
    if report.deferred > 0 {
        return Err(metadata_warning(
            report.deferred,
            report.first_error.as_deref(),
        ));
    }
    db.set_shorts_meta(
        "progress",
        &format!(
            "Checked {} uploads across {} page(s); found {} new vertical video(s).",
            report.uploads_seen, report.pages_scanned, report.vertical
        ),
    )?;
    db.set_shorts_meta("last_checked", &started.to_rfc3339())?;
    Ok(())
}

fn ready_to_ingest(short: &Short, now: i64) -> bool {
    short.processed_at.is_none()
        && matches!(
            short.status.as_str(),
            "pending" | "downloading" | "failed" | "downloaded" | "imported"
        )
        && matches!(
            short.ingestion.status.as_str(),
            "" | "pending" | "importing"
        )
        && short.ingestion.next_attempt <= now
}
async fn ingestions(state: &AppState) -> Result<bool> {
    let mut worked = false;
    for mut short in state.db.shorts()? {
        if !crate::auth::ready() {
            break;
        }
        if !ready_to_ingest(&short, Utc::now().timestamp()) {
            continue;
        }
        worked = true;
        short.last_error = None;
        if matches!(short.status.as_str(), "downloading" | "failed") {
            short.status = "pending".into();
        }
        state.db.record_shorts(Some(&short.id), "ingestion_started", json!({"status":short.ingestion.status,"uploadId":short.ingestion.upload_id,"previousRequest":short.ingestion.requested_at.is_some()}));
        let result = torah_shorts::ingest(&state.torah, &state.db, &mut short).await;
        match result {
            Ok(true) => {
                if short.status != "downloaded" {
                    short.status = "imported".into();
                }
                short.ingestion.status = "ingested".into();
                short.ingestion.error = None;
            }
            Ok(false) => {
                short.ingestion.status = "importing".into();
                short.ingestion.error = None;
            }
            Err(error) => {
                short.ingestion.status = if error.ambiguous { "review" } else { "failed" }.into();
                short.ingestion.error = Some(error.message);
            }
        }
        short.ingestion.next_attempt = Utc::now().timestamp() + 15;
        state.db.save_short(&short, false)?;
        state.db.record_shorts(Some(&short.id), "ingestion_finished", json!({"status":short.ingestion.status,"uploadId":short.ingestion.upload_id,"error":short.ingestion.error,"nextAttempt":short.ingestion.next_attempt}));
        changed(state);
    }
    Ok(worked)
}
pub async fn worker(state: Arc<AppState>) {
    state.db.record_shorts(None, "worker_started", json!({"vaultReady":crate::auth::ready(),"savedRecords":state.db.shorts().ok().map(|items| items.len()),"pollIntervalSeconds":900}));
    changed(&state);
    // Discovery stays on schedule while Torah Anytime imports videos directly.
    tokio::join!(polling(state.clone()), imports(state));
}
async fn polling(state: Arc<AppState>) {
    let mut next_poll = tokio::time::Instant::now();
    let mut trigger = "startup";
    let mut last_ready = None;
    loop {
        let ready = crate::auth::ready();
        if last_ready != Some(ready) {
            state.db.record_shorts(
                None,
                if ready {
                    "worker_resumed"
                } else {
                    "worker_paused"
                },
                json!({"vaultReady":ready}),
            );
            last_ready = Some(ready);
        }
        if ready && tokio::time::Instant::now() >= next_poll {
            let started = tokio::time::Instant::now();
            let _ = state
                .db
                .set_shorts_meta("last_poll_started", &Utc::now().to_rfc3339());
            let _ = state.db.set_shorts_meta("poll_status", "running");
            let _ = state
                .db
                .set_shorts_meta("progress", "Checking the connected YouTube channel…");
            let _ = state.db.set_shorts_meta("error", "");
            state
                .db
                .record_shorts(None, "poll_started", json!({"trigger":trigger}));
            state
                .shorts_polling
                .store(true, std::sync::atomic::Ordering::Relaxed);
            changed(&state);
            let result = poll(&state).await;
            let _ = state.db.set_shorts_meta(
                "error",
                result.as_ref().err().map(String::as_str).unwrap_or(""),
            );
            let _ = state
                .db
                .set_shorts_meta("last_poll_finished", &Utc::now().to_rfc3339());
            let _ = state.db.set_shorts_meta(
                "poll_status",
                if result.is_ok() {
                    "completed"
                } else {
                    "failed"
                },
            );
            if result.is_err() {
                let _ = state.db.set_shorts_meta("progress", "Sync needs attention. See the error below; qualifying videos already found will still import into Torah Anytime.");
            }
            state.db.record_shorts(None, "poll_finished", json!({"success":result.is_ok(),"error":result.as_ref().err(),"durationMs":started.elapsed().as_millis() as u64,"savedRecords":state.db.shorts().ok().map(|items| items.len())}));
            trigger = "scheduled";
            state
                .shorts_polling
                .store(false, std::sync::atomic::Ordering::Relaxed);
            next_poll = tokio::time::Instant::now() + std::time::Duration::from_secs(15 * 60);
            changed(&state);
        }
        tokio::select! {
            _ = state.shorts_wake.notified() => { trigger = "manual"; next_poll = tokio::time::Instant::now(); },
            _ = tokio::time::sleep(std::time::Duration::from_secs(2)) => {},
        }
    }
}
async fn imports(state: Arc<AppState>) {
    loop {
        if crate::auth::ready() {
            let worked = match ingestions(&state).await {
                Ok(changed) => changed,
                Err(error) => {
                    let _ = state.db.set_shorts_meta("error", &error);
                    state
                        .db
                        .record_shorts(None, "import_worker_failed", json!({"error":error}));
                    true
                }
            };
            if worked {
                changed(&state);
            }
        }
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ignore_hides_records_and_stale_warnings_without_requesting_discovery() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.sqlite");
        let db = Database::open(&path).unwrap();
        for id in ["first", "second"] {
            db.save_discovery_short(&Short {
                id: id.into(),
                title: id.into(),
                status: "metadata_pending".into(),
                last_error: Some(format!("{id}: dimensions unavailable")),
                ..Default::default()
            })
            .unwrap();
        }
        db.set_shorts_meta(
            "error",
            &metadata_warning(2, Some("first: dimensions unavailable")),
        )
        .unwrap();
        db.set_shorts_meta("progress", "Sync needs attention. See the error below.")
            .unwrap();
        db.ignore_short("first").unwrap();
        let view = shorts_view(&db, false).unwrap();
        assert_eq!(view.items.len(), 1);
        assert!(!view.last_error.as_ref().unwrap().contains("first:"));
        assert!(view.last_error.unwrap().contains("second:"));
        db.ignore_short("second").unwrap();
        drop(db);
        let db = Database::open(&path).unwrap();
        let view = shorts_view(&db, false).unwrap();
        assert!(view.items.is_empty());
        assert!(view.last_error.is_none());
        assert!(view.progress.is_none());
        assert_eq!(db.shorts().unwrap().len(), 2);
        assert!(db.shorts_meta("last_requested").unwrap().is_none());
        assert!(db.shorts_meta("last_checked").unwrap().is_none());
        // Unrelated failures must remain visible.
        db.set_shorts_meta("error", "Network request failed")
            .unwrap();
        assert_eq!(
            shorts_view(&db, false).unwrap().last_error.as_deref(),
            Some("Network request failed")
        );
    }
    #[test]
    fn direct_import_needs_no_local_copy_and_processed_records_remain_known() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.sqlite");
        let db = Database::open(&path).unwrap();
        let mut short = Short {
            id: "direct".into(),
            status: "pending".into(),
            ..Default::default()
        };
        assert!(ready_to_ingest(&short, 0));
        assert!(short.local_path.is_none());
        for legacy in ["downloading", "failed", "downloaded"] {
            short.status = legacy.into();
            assert!(ready_to_ingest(&short, 0));
        }
        for excluded in ["metadata_pending", "ignored"] {
            short.status = excluded.into();
            assert!(!ready_to_ingest(&short, 0));
        }
        short.status = "imported".into();
        short.ingestion.status = "ingested".into();
        short.ingestion.upload_id = Some("42".into());
        db.save_short(&short, true).unwrap();
        assert_eq!(unread(&db.shorts().unwrap()), 1);
        db.mark_short_processed(&short.id).unwrap();
        // A stale worker write and later discovery must retain the acknowledgment.
        db.save_short(&short, false).unwrap();
        drop(db);
        let db = Database::open(&path).unwrap();
        db.save_discovery_short(&Short {
            id: "direct".into(),
            status: "pending".into(),
            ..Default::default()
        })
        .unwrap();
        let saved = &db.shorts().unwrap()[0];
        assert!(saved.processed_at.is_some());
        assert!(!ready_to_ingest(saved, i64::MAX));
        assert_eq!(saved.ingestion.upload_id.as_deref(), Some("42"));
        assert_eq!(unread(std::slice::from_ref(saved)), 0);
        assert!(saved.local_path.is_none());
    }
    #[test]
    fn initial_window_is_seven_days_and_survives_failures_and_long_downtime() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.sqlite");
        let now = Utc::now();
        let db = Database::open(&path).unwrap();
        let since = discovery_since(&db, now).unwrap();
        assert_eq!(since, now - Duration::days(7));
        drop(db);
        let db = Database::open(&path).unwrap();
        assert_eq!(
            discovery_since(&db, now + Duration::days(30)).unwrap(),
            since
        );
        db.set_shorts_meta("last_checked", &now.to_rfc3339())
            .unwrap();
        assert_eq!(discovery_since(&db, now + Duration::days(30)).unwrap(), now);
    }
    #[test]
    fn duplicate_discovery_preserves_download_acknowledgment_and_ingestion_across_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.sqlite");
        let db = Database::open(&path).unwrap();
        let pending = Short {
            id: "one".into(),
            title: "Original title".into(),
            status: "pending".into(),
            ..Default::default()
        };
        db.save_short(&pending, true).unwrap();
        let mut downloaded = pending.clone();
        downloaded.status = "downloaded".into();
        downloaded.local_path = Some("/download.mp4".into());
        db.save_short(&downloaded, false).unwrap();
        assert_eq!(unread(&db.shorts().unwrap()), 1);
        db.mark_short_processed(&downloaded.id).unwrap();
        // A stale background ingestion update cannot undo a manual acknowledgment.
        let mut stale = downloaded.clone();
        stale.processed_at = None;
        stale.ingestion.upload_id = Some("42".into());
        db.save_short(&stale, false).unwrap();
        drop(db);
        let db = Database::open(&path).unwrap();
        db.save_short(&pending, true).unwrap();
        let items = db.shorts().unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].status, "downloaded");
        assert_eq!(items[0].ingestion.upload_id.as_deref(), Some("42"));
        assert_eq!(unread(&items), 0);
        assert!(db.list().unwrap().is_empty());
    }
    #[test]
    fn partial_discovery_retains_the_checkpoint_until_unresolved_metadata_recovers() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().join("test.sqlite")).unwrap();
        let now = Utc::now();
        let previous = now - Duration::days(2);
        db.set_shorts_meta("last_checked", &previous.to_rfc3339())
            .unwrap();
        let mut report = google::ShortsDiscovery {
            vertical: 1,
            deferred: 1,
            first_error: Some("Video bad: width missing".into()),
            ..Default::default()
        };
        assert!(finish_discovery(&db, now, &report)
            .unwrap_err()
            .contains("Video bad"));
        assert_eq!(
            db.shorts_meta("last_checked").unwrap().unwrap(),
            previous.to_rfc3339()
        );
        report.deferred = 0;
        report.first_error = None;
        finish_discovery(&db, now, &report).unwrap();
        assert_eq!(
            db.shorts_meta("last_checked").unwrap().unwrap(),
            now.to_rfc3339()
        );
    }
    #[test]
    fn only_downloaded_unprocessed_records_contribute_to_notifications() {
        let items = ["pending", "downloading", "failed", "downloaded"].map(|status| Short {
            status: status.into(),
            ..Default::default()
        });
        assert_eq!(unread(&items), 1);
        let mut acknowledged = items[3].clone();
        acknowledged.processed_at = Some("now".into());
        assert_eq!(unread(&[acknowledged]), 0);
    }
}
