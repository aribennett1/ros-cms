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
        text.map(|s| serde_json::from_str(&s).map_err(|_| "Settings are corrupted".into()))
            .unwrap_or_else(|| Ok(Settings::default()))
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
