use crate::domain::*;
use rusqlite::{params, Connection, OptionalExtension};
use std::{path::Path, sync::Mutex};
pub struct Database(pub Mutex<Connection>);
impl Database {
    pub fn open(path: &Path) -> Result<Self> {
        let connection = Connection::open(path).map_err(|_| "Cannot open the local database")?;
        connection
            .execute_batch(include_str!("../migrations/001_initial.sql"))
            .map_err(|_| "Cannot migrate the local database")?;
        Ok(Self(Mutex::new(connection)))
    }
    pub fn settings(&self) -> Result<Settings> {
        let c = self.0.lock().map_err(|_| "Database lock failed")?;
        let text: Option<String> = c
            .query_row("SELECT document FROM settings WHERE id=1", [], |r| r.get(0))
            .optional()
            .map_err(|_| "Cannot read settings")?;
        let mut settings: Settings = text
            .map(|s| serde_json::from_str(&s).map_err(|_| "Settings are corrupted".to_string()))
            .unwrap_or_else(|| Ok(Settings::default()))?;
        for (id, series) in &mut settings.series {
            if series.torah_config.trim().is_empty() {
                series.torah_config = serde_json::to_string(&default_torah_config(id))
                    .map_err(|_| "Cannot initialize Torah Anytime defaults")?;
            } else if let Ok(mut config) =
                serde_json::from_str::<serde_json::Value>(&series.torah_config)
            {
                if config.is_object() {
                    if config
                        .get("speaker")
                        .and_then(|v| v.as_i64())
                        .is_none_or(|id| id == 0)
                    {
                        config["speaker"] = serde_json::json!(256);
                    }
                    if id == "qa" && config.get("series").is_none() {
                        config["series"] = serde_json::json!(937);
                    }
                    series.torah_config = config.to_string();
                }
            }
            if series.collection_id.is_empty() {
                series.collection_id = default_collection_id(id).into();
            }
        }
        Ok(settings)
    }
    pub fn save_settings(&self, value: &Settings) -> Result<()> {
        for id in ["main", "parsha", "qa"] {
            if !value.series.contains_key(id) {
                return Err("All three series configurations are required".into());
            }
        }
        let c = self.0.lock().map_err(|_| "Database lock failed")?;
        c.execute("INSERT INTO settings VALUES(1,?1) ON CONFLICT(id) DO UPDATE SET document=excluded.document",[serde_json::to_string(value).map_err(|_|"Invalid settings")?]).map_err(|_|"Cannot save settings")?;
        Ok(())
    }
    pub fn list(&self) -> Result<Vec<Episode>> {
        let c = self.0.lock().map_err(|_| "Database lock failed")?;
        let mut query = c
            .prepare("SELECT document FROM episodes ORDER BY rowid DESC")
            .map_err(|_| "Cannot read episodes")?;
        let rows = query
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|_| "Cannot read episodes")?;
        rows.map(|r| {
            serde_json::from_str(&r.map_err(|_| "Cannot read episode")?)
                .map_err(|_| "Episode data is corrupted".into())
        })
        .collect()
    }
    pub fn get(&self, id: &str) -> Result<Episode> {
        let c = self.0.lock().map_err(|_| "Database lock failed")?;
        let text: String = c
            .query_row("SELECT document FROM episodes WHERE id=?1", [id], |r| {
                r.get(0)
            })
            .map_err(|_| "Episode not found")?;
        serde_json::from_str(&text).map_err(|_| "Episode data is corrupted".into())
    }
    pub fn save_squarespace_template(
        &self,
        collection: &str,
        item: &str,
        document: &serde_json::Value,
    ) -> Result<()> {
        let c = self.0.lock().map_err(|_| "Database lock failed")?;
        c.execute("INSERT INTO squarespace_templates VALUES(?1,?2,?3) ON CONFLICT(collection_id) DO UPDATE SET item_id=excluded.item_id,document=excluded.document",params![collection,item,serde_json::to_string(document).map_err(|_| "Invalid template")?]).map_err(|_| "Cannot save local template inspection")?;
        Ok(())
    }
    // Persist the removal intent before remote calls so queued uploads cannot race
    // cleanup, including after a restart or a partially successful deletion.
    pub fn begin_removal(&self, id: &str) -> Result<Episode> {
        let mut c = self.0.lock().map_err(|_| "Database lock failed")?;
        let tx = c.transaction().map_err(|_| "Cannot start removal")?;
        let running: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM jobs WHERE episode_id=?1 AND state='Running')",
                [id],
                |r| r.get(0),
            )
            .map_err(|_| "Cannot check active uploads")?;
        if running {
            return Err(
                "This episode has an operation running. Wait for it to finish, then remove it."
                    .into(),
            );
        }
        let raw: String = tx
            .query_row("SELECT document FROM episodes WHERE id=?1", [id], |r| {
                r.get(0)
            })
            .map_err(|_| "Episode not found")?;
        let episode = serde_json::from_str(&raw).map_err(|_| "Episode data is corrupted")?;
        tx.execute("INSERT OR IGNORE INTO episode_removals VALUES(?1)", [id])
            .map_err(|_| "Cannot pause episode for removal")?;
        tx.commit().map_err(|_| "Cannot start removal")?;
        Ok(episode)
    }
    pub fn remove_local(&self, id: &str) -> Result<()> {
        let mut c = self.0.lock().map_err(|_| "Database lock failed")?;
        let tx = c.transaction().map_err(|_| "Cannot start local removal")?;
        let running: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM jobs WHERE episode_id=?1 AND state='Running')",
                [id],
                |r| r.get(0),
            )
            .map_err(|_| "Cannot check active uploads")?;
        if running {
            return Err("This episode has an operation running. Wait for it to finish, then remove it locally.".into());
        }
        tx.execute("DELETE FROM jobs WHERE episode_id=?1", [id])
            .map_err(|_| "Cannot remove local jobs")?;
        if tx
            .execute("DELETE FROM episodes WHERE id=?1", [id])
            .map_err(|_| "Cannot remove local episode")?
            == 0
        {
            return Err("Episode not found".into());
        }
        tx.commit()
            .map_err(|_| "Cannot finish local removal".into())
    }
    pub fn insert(&self, e: &Episode) -> Result<()> {
        let c = self.0.lock().map_err(|_| "Database lock failed")?;
        c.execute(
            "INSERT INTO episodes VALUES(?1,?2,?3)",
            params![
                e.id,
                e.revision,
                serde_json::to_string(e).map_err(|_| "Invalid episode")?
            ],
        )
        .map_err(|_| "Cannot create episode")?;
        Ok(())
    }
    pub fn select_media(&self, id: &str, kind: &str, media: Media) -> Result<()> {
        let c = self.0.lock().map_err(|_| "Database lock failed")?;
        let busy: bool = c.query_row(
            "SELECT EXISTS(SELECT 1 FROM jobs WHERE episode_id=?1 AND state IN ('Running','Review required') AND (operation='youtubeCleanup' OR (?2='video' AND operation IN ('youtube','youtubeMetadata','youtubeThumbnail','squarespace','driveVideo'))))",
            params![id, kind], |r| r.get(0),
        ).map_err(|_| "Cannot check active operations")?;
        if busy {
            return Err("Wait for active operations to finish and resolve any remote review before replacing media.".into());
        }
        let raw: String = c
            .query_row("SELECT document FROM episodes WHERE id=?1", [id], |r| {
                r.get(0)
            })
            .map_err(|_| "Episode not found")?;
        let mut e: Episode = serde_json::from_str(&raw).map_err(|_| "Invalid saved episode")?;
        e.media.insert(kind.into(), media);
        e.updated_at = chrono::Utc::now().to_rfc3339();
        e.revision += 1;
        c.execute(
            "UPDATE episodes SET revision=?2,document=?3 WHERE id=?1",
            params![
                id,
                e.revision,
                serde_json::to_string(&e).map_err(|_| "Invalid episode")?
            ],
        )
        .map_err(|_| "Cannot save media")?;
        Ok(())
    }
    // Always reload within the same mutex: job completion can't overwrite newer metadata.
    pub fn update<F, T>(&self, id: &str, f: F) -> Result<T>
    where
        F: FnOnce(&mut Episode) -> Result<T>,
    {
        let c = self.0.lock().map_err(|_| "Database lock failed")?;
        let raw: String = c
            .query_row("SELECT document FROM episodes WHERE id=?1", [id], |r| {
                r.get(0)
            })
            .map_err(|_| "Episode not found")?;
        let mut e: Episode = serde_json::from_str(&raw).map_err(|_| "Invalid saved episode")?;
        let output = f(&mut e)?;
        c.execute(
            "UPDATE episodes SET revision=?2,document=?3 WHERE id=?1",
            params![
                id,
                e.revision,
                serde_json::to_string(&e).map_err(|_| "Invalid episode")?
            ],
        )
        .map_err(|_| "Cannot save episode")?;
        Ok(output)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn speaker_and_qa_series_defaults_fill_missing_settings_without_changing_other_ids() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().join("defaults.sqlite")).unwrap();
        let mut settings = Settings::default();
        settings.series.get_mut("main").unwrap().torah_config = String::new();
        settings.series.get_mut("qa").unwrap().torah_config =
            r#"{"category":102,"projects":[1,9]}"#.into();
        settings.series.get_mut("parsha").unwrap().torah_config =
            r#"{"speaker":321,"series":12,"category":102}"#.into();
        db.save_settings(&settings).unwrap();
        let saved = db.settings().unwrap();
        let main: TorahConfig = serde_json::from_str(&saved.series["main"].torah_config).unwrap();
        let qa: TorahConfig = serde_json::from_str(&saved.series["qa"].torah_config).unwrap();
        let parsha: TorahConfig =
            serde_json::from_str(&saved.series["parsha"].torah_config).unwrap();
        assert_eq!((main.speaker, main.series), (256, None));
        assert_eq!((qa.speaker, qa.series), (256, Some(937)));
        assert_eq!(qa.projects, vec![1, 9]);
        assert_eq!((parsha.speaker, parsha.series), (321, Some(12)));
    }
    #[test]
    fn local_removal_discards_pending_jobs_and_keeps_source_files_and_other_episodes() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("video.mp4");
        std::fs::write(&file, b"local-source").unwrap();
        let db = Database::open(&dir.path().join("test.sqlite")).unwrap();
        let mut e = Episode::new("main", Some(1), "UTC").unwrap();
        e.media.insert(
            "video".into(),
            Media {
                path: file.to_string_lossy().into(),
                ..Default::default()
            },
        );
        e.remote.insert(
            "youtube".into(),
            Resource {
                id: "retained-remote-id".into(),
                ..Default::default()
            },
        );
        let other = Episode::new("qa", None, "UTC").unwrap();
        db.insert(&e).unwrap();
        db.insert(&other).unwrap();
        db.queue(&e, "youtubeMetadata", "x".into()).unwrap();
        db.remove_local(&e.id).unwrap();
        assert!(db.get(&e.id).is_err());
        assert!(db.get(&other.id).is_ok());
        assert!(db.claim().unwrap().is_none());
        assert_eq!(std::fs::read(file).unwrap(), b"local-source");
    }
    #[test]
    fn local_removal_refuses_running_work_without_partial_changes() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().join("test.sqlite")).unwrap();
        let e = Episode::new("main", Some(1), "UTC").unwrap();
        db.insert(&e).unwrap();
        db.queue(&e, "youtube", "x".into()).unwrap();
        let mut job = db.claim().unwrap().unwrap();
        assert!(db.remove_local(&e.id).unwrap_err().contains("running"));
        assert!(db.begin_removal(&e.id).unwrap_err().contains("running"));
        assert!(db.get(&e.id).is_ok());
        job.state = "Failed".into();
        db.save_job(&job).unwrap();
        db.remove_local(&e.id).unwrap();
        assert!(db.get(&e.id).is_err());
    }
    #[test]
    fn drive_removal_pauses_jobs_across_restart_until_local_removal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.sqlite");
        let e = Episode::new("qa", None, "UTC").unwrap();
        {
            let db = Database::open(&path).unwrap();
            db.insert(&e).unwrap();
            db.queue(&e, "driveVideo", "video".into()).unwrap();
            db.begin_removal(&e.id).unwrap();
            assert!(db.claim().unwrap().is_none());
        }
        let db = Database::open(&path).unwrap();
        db.queue(&e, "driveThumbnail", "thumbnail".into()).unwrap();
        assert!(db.claim().unwrap().is_none());
        assert!(db.begin_removal(&e.id).is_ok());
        db.remove_local(&e.id).unwrap();
        assert!(db.get(&e.id).is_err());
        let remaining: i64 =
            db.0.lock()
                .unwrap()
                .query_row("SELECT COUNT(*) FROM episode_removals", [], |r| r.get(0))
                .unwrap();
        assert_eq!(remaining, 0);
    }
    #[test]
    fn reopen_and_update_latest() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.sqlite");
        let e = Episode::new("main", Some(1), "America/New_York").unwrap();
        {
            let db = Database::open(&path).unwrap();
            db.insert(&e).unwrap();
            db.update(&e.id, |e| {
                e.title = "Newest".into();
                Ok(())
            })
            .unwrap();
            db.update(&e.id, |e| {
                e.remote.insert(
                    "youtube".into(),
                    Resource {
                        id: "video".into(),
                        ..Default::default()
                    },
                );
                Ok(())
            })
            .unwrap();
        }
        let db = Database::open(&path).unwrap();
        let saved = db.get(&e.id).unwrap();
        assert_eq!(saved.title, "Newest");
        assert_eq!(saved.remote["youtube"].id, "video");
    }
}
