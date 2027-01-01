//! Shorts use the existing upload bucket only. This module has no lecture or
//! publish operations and does not create episode records or publishing jobs.
use super::{
    downloadall,
    torah_anytime::TorahAnytime,
    torah_workflow::{ingestion_payload, upload_completed},
};
use crate::{jobs::Failure, shorts::Short, storage::Database};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use ts_rs::TS;

#[derive(Clone, Debug, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../src/types/")]
pub struct ShortsIngestion {
    pub status: String,
    pub upload_id: Option<String>,
    pub requested_at: Option<String>,
    pub completed_at: Option<String>,
    pub error: Option<String>,
    #[ts(type = "number")]
    pub next_attempt: i64,
}
type Outcome<T> = std::result::Result<T, Failure>;
fn identifier(value: &Value) -> Option<String> {
    match value {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}
fn name(short: &Short) -> String {
    format!("{} [YouTube {}].mp4", short.title.trim(), short.id)
}
async fn read(adapter: &TorahAnytime, db: &Database, short: &Short, path: &str) -> Outcome<Value> {
    db.record_shorts(
        Some(&short.id),
        "torah_request_started",
        json!({"method":"GET","path":path}),
    );
    let started = tokio::time::Instant::now();
    let result = adapter.read_api_with_status(path).await;
    db.record_shorts(Some(&short.id), "torah_request_finished", json!({"method":"GET","path":path,"success":result.is_ok(),"httpStatus":result.as_ref().ok().map(|(_,status)| status),"durationMs":started.elapsed().as_millis() as u64,"error":result.as_ref().err().map(|e| &e.message)}));
    result.map(|(value, _)| value)
}
async fn reconcile(
    adapter: &TorahAnytime,
    db: &Database,
    short: &Short,
) -> Outcome<Option<String>> {
    let uploads = read(adapter, db, short, "/uploads").await?;
    let name = name(short);
    let matches: Vec<_> = uploads
        .as_array()
        .ok_or_else(|| Failure::permanent("Torah Anytime upload list was not an array"))?
        .iter()
        .filter(|u| u["name"].as_str() == Some(name.as_str()))
        .collect();
    if matches.len() > 1 {
        return Err(Failure::uncertain("Multiple Torah Anytime uploads match this Short. Review the upload bucket before continuing."));
    }
    matches
        .first()
        .map(|u| {
            identifier(&u["id"])
                .ok_or_else(|| Failure::uncertain("Torah Anytime upload has no identifier"))
        })
        .transpose()
}
/// `None` asks the caller to resolve a fresh source only when a new import is
/// actually needed. This keeps retries of accepted/ambiguous writes read-only.
async fn advance(
    adapter: &TorahAnytime,
    db: &Database,
    short: &mut Short,
    source: Option<&str>,
) -> Outcome<Option<bool>> {
    if short.ingestion.completed_at.is_some() {
        return Ok(Some(true));
    }
    if short.ingestion.upload_id.is_none() {
        short.ingestion.upload_id = reconcile(adapter, db, short).await?;
        db.save_short(short, false)?;
    }
    if short.ingestion.upload_id.is_none() {
        if short.ingestion.requested_at.is_some() {
            return Err(Failure::uncertain("An import was already requested for this Short but is not visible in the upload bucket. Retry checks remote status without creating another upload."));
        }
        let Some(source) = source else {
            return Ok(None);
        };
        let token = adapter.bearer(None).await?;
        // Checkpoint before the write. Crashes and lost responses must never
        // create a duplicate import on restart.
        short.ingestion.requested_at = Some(Utc::now().to_rfc3339());
        short.ingestion.status = "importing".into();
        db.save_short(short, false)?;
        db.record_shorts(
            Some(&short.id),
            "torah_request_started",
            json!({"method":"POST","path":"/uploads/url-fetch","checkpointSaved":true}),
        );
        let response = match adapter
            .post_api(
                "/uploads/url-fetch",
                &ingestion_payload(&name(short), source),
                &token,
            )
            .await
        {
            Ok(response) => {
                db.record_shorts(Some(&short.id), "torah_request_finished", json!({"method":"POST","path":"/uploads/url-fetch","httpStatus":response.status().as_u16(),"success":true}));
                response
            }
            Err(error) => {
                db.record_shorts(Some(&short.id), "torah_request_finished", json!({"method":"POST","path":"/uploads/url-fetch","success":false,"ambiguous":error.ambiguous,"error":error.message}));
                if !error.ambiguous {
                    short.ingestion.requested_at = None;
                    db.save_short(short, false)?;
                }
                return Err(error);
            }
        };
        // Even an unreadable accepted response retains the pre-write checkpoint.
        let body: Value = response.json().await.map_err(|_| Failure::uncertain("Torah Anytime accepted the import request but its response was unreadable. Retry to reconcile the upload."))?;
        if body["success"] == false {
            return Err(Failure::uncertain("Torah Anytime reported unsuccessful ingestion. Review the upload bucket before retrying."));
        }
        short.ingestion.upload_id = identifier(&body["upload"]["id"]);
        db.save_short(short, false)?;
        if short.ingestion.upload_id.is_none() {
            short.ingestion.upload_id = reconcile(adapter, db, short).await?;
            db.save_short(short, false)?;
        }
    }
    let Some(upload_id) = &short.ingestion.upload_id else {
        return Ok(Some(false));
    };
    let status = read(
        adapter,
        db,
        short,
        &format!("/uploads/{}", urlencoding::encode(upload_id)),
    )
    .await?;
    let ready = upload_completed(&status);
    if ready {
        short.ingestion.completed_at = Some(Utc::now().to_rfc3339());
    }
    db.save_short(short, false)?;
    Ok(Some(ready))
}
pub async fn ingest(adapter: &TorahAnytime, db: &Database, short: &mut Short) -> Outcome<bool> {
    if let Some(ready) = advance(adapter, db, short, None).await? {
        return Ok(ready);
    }
    let client = downloadall::client()?;
    let (source, _) = downloadall::resolve_logged(&client, db, &short.id).await?;
    // Use a fresh public DownloadAll tunnel with the existing URL-fetch ingestion
    // endpoint. The Mac only resolves the URL; it never downloads the video.
    advance(adapter, db, short, Some(&source))
        .await?
        .ok_or_else(|| Failure::permanent("Short ingestion did not start"))
}

#[cfg(test)]
mod tests {
    use super::super::torah_anytime::tests::{fixture, login, Reply};
    use super::*;
    fn get(path: &str, body: Value) -> Reply {
        Reply {
            method: "GET",
            path: path.into(),
            status: 200,
            body: body.to_string(),
            bearer: Some("fixture-token"),
            expected: None,
        }
    }
    fn setup() -> (tempfile::TempDir, Database, Short) {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().join("test.sqlite")).unwrap();
        let short = Short {
            id: "short-id".into(),
            title: "A Short".into(),
            status: "pending".into(),
            ..Default::default()
        };
        db.save_short(&short, true).unwrap();
        (dir, db, short)
    }
    #[tokio::test]
    async fn imports_once_polls_completion_and_never_submits() {
        let (_dir, db, mut short) = setup();
        let source = "https://www.downloadall.app/api/download/file?u=fixture";
        let (adapter, _, server) = fixture(vec![
            login(r#"{"token":"fixture-token"}"#),
            get("/uploads", serde_json::json!([])),
            Reply {
                method: "POST",
                path: "/uploads/url-fetch".into(),
                status: 200,
                body: r#"{"success":true,"upload":{"id":42}}"#.into(),
                bearer: Some("fixture-token"),
                expected: Some(ingestion_payload(&name(&short), source)),
            },
            get("/uploads/42", serde_json::json!({"upload_completed":0})),
            get("/uploads/42", serde_json::json!({"upload_completed":1})),
        ])
        .await;
        assert_eq!(
            advance(&adapter, &db, &mut short, Some(source))
                .await
                .unwrap(),
            Some(false)
        );
        // Reload the checkpoint to simulate a restart between status checks.
        let mut resumed = db.shorts().unwrap().remove(0);
        assert_eq!(
            advance(&adapter, &db, &mut resumed, None).await.unwrap(),
            Some(true)
        );
        assert!(resumed.ingestion.completed_at.is_some());
        assert!(resumed.local_path.is_none());
        assert!(resumed.downloaded_at.is_none());
        assert_eq!(
            advance(&adapter, &db, &mut resumed, None).await.unwrap(),
            Some(true)
        );
        assert!(db.list().unwrap().is_empty());
        server.await.unwrap();
    }
    #[tokio::test]
    async fn ambiguous_write_reconciles_without_duplicate_import() {
        let (_dir, db, mut short) = setup();
        short.ingestion.requested_at = Some(Utc::now().to_rfc3339());
        let (adapter, _, server) = fixture(vec![
            login(r#"{"token":"fixture-token"}"#),
            get("/uploads", serde_json::json!([])),
            get(
                "/uploads",
                serde_json::json!([{"id":"77","name":name(&short)}]),
            ),
            get("/uploads/77", serde_json::json!({"upload_completed":true})),
        ])
        .await;
        assert!(
            advance(&adapter, &db, &mut short, None)
                .await
                .unwrap_err()
                .ambiguous
        );
        assert_eq!(
            advance(&adapter, &db, &mut short, None).await.unwrap(),
            Some(true)
        );
        server.await.unwrap();
    }
    #[tokio::test]
    async fn lost_write_response_retains_checkpoint_and_recovers_by_name() {
        let (_dir, db, mut short) = setup();
        let (adapter, _, server) = fixture(vec![
            login(r#"{"token":"fixture-token"}"#),
            get("/uploads", serde_json::json!([])),
            Reply {
                method: "POST",
                path: "/uploads/url-fetch".into(),
                status: 502,
                body: "{}".into(),
                bearer: Some("fixture-token"),
                expected: None,
            },
            get(
                "/uploads",
                serde_json::json!([{"id":"77","name":name(&short)}]),
            ),
            get("/uploads/77", serde_json::json!({"upload_completed":1})),
        ])
        .await;
        assert!(
            advance(
                &adapter,
                &db,
                &mut short,
                Some("https://example.invalid/file")
            )
            .await
            .unwrap_err()
            .ambiguous
        );
        let mut resumed = db.shorts().unwrap().remove(0);
        assert!(resumed.ingestion.requested_at.is_some());
        assert_eq!(
            advance(&adapter, &db, &mut resumed, None).await.unwrap(),
            Some(true)
        );
        server.await.unwrap();
    }
}
