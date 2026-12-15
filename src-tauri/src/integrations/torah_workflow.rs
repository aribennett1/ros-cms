use super::torah_anytime::TorahAnytime;
use crate::{
    domain::*,
    jobs::{enqueue, Failure, Job},
    storage::Database,
};
use base64::Engine;
use chrono::Utc;
use md5::{Digest, Md5};
use rusqlite::params;
use serde_json::{json, Value};
type Outcome<T> = std::result::Result<T, Failure>;

impl Database {
    // The only entry point that authorizes the final two API writes. Never called by planning.
    pub fn authorize_torah(&self, id: &str, s: &Settings) -> Result<()> {
        let mut connection = self.0.lock().map_err(|_| "Database lock failed")?;
        let tx = connection
            .transaction()
            .map_err(|_| "Cannot authorize submission")?;
        let raw: String = tx
            .query_row("SELECT document FROM episodes WHERE id=?1", [id], |row| {
                row.get(0)
            })
            .map_err(|_| "Episode not found")?;
        let mut e: Episode = serde_json::from_str(&raw).map_err(|_| "Invalid episode")?;
        if e.torah_submission.is_some() || e.submitted.is_some() {
            return Err("This episode already has a submission. Resume or review the existing operation instead of submitting again.".into());
        }
        let snapshot = torah_snapshot(&e, s)?;
        let fp = fingerprint(&snapshot);
        e.torah_submission = Some(TorahSubmission {
            snapshot,
            stage: "Authorized".into(),
            lecture_id: None,
            requested_at: Utc::now().to_rfc3339(),
            submitted_at: None,
        });
        enqueue(&tx, &e, "torahSubmit", fp.clone())?;
        e.operations.insert(
            "torahSubmit".into(),
            Operation {
                status: "Changes pending".into(),
                message:
                    "Submission authorized. The reviewed metadata is frozen for this submission."
                        .into(),
                fingerprint: fp,
                ..Default::default()
            },
        );
        tx.execute(
            "UPDATE episodes SET document=?2 WHERE id=?1",
            params![
                id,
                serde_json::to_string(&e).map_err(|_| "Cannot serialize submission")?
            ],
        )
        .map_err(|_| "Cannot save submission authorization")?;
        tx.commit()
            .map_err(|_| "Cannot save submission authorization")?;
        Ok(())
    }
}

fn id(value: &Value) -> Option<String> {
    match value {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}
fn wire_id(value: &str) -> Value {
    value
        .parse::<u64>()
        .map(|n| json!(n))
        .unwrap_or_else(|_| json!(value))
}
fn path_id(value: &str) -> String {
    urlencoding::encode(value).into_owned()
}
fn ingest_name(e: &Episode, drive_id: &str) -> String {
    format!("ros-{}-{}.mp4", e.id, drive_id)
}
async fn write(
    adapter: &TorahAnytime,
    db: &Database,
    job: &mut Job,
    path: &str,
    payload: &Value,
) -> Outcome<reqwest::Response> {
    let token = adapter.bearer(None).await?; // Do not mark a request started until credentials exist.
    job.initiating = true;
    db.save_job(job)?;
    match adapter.post_api(path, payload, &token).await {
        Ok(response) => Ok(response),
        Err(error) => {
            if !error.ambiguous {
                job.initiating = false;
                db.save_job(job)?;
            }
            Err(error)
        }
    }
}
fn acknowledged(db: &Database, job: &mut Job) -> Outcome<()> {
    job.initiating = false;
    db.save_job(job)?;
    Ok(())
}
async fn matching_upload(adapter: &TorahAnytime, name: &str) -> Outcome<Option<Value>> {
    let list = adapter.read_api("/uploads").await?;
    let matches: Vec<_> = list
        .as_array()
        .ok_or_else(|| Failure::permanent("Torah Anytime upload list was not an array."))?
        .iter()
        .filter(|v| v["name"].as_str() == Some(name))
        .cloned()
        .collect();
    if matches.len() > 1 {
        return Err(Failure::uncertain("Multiple Torah Anytime uploads match this episode. Review the upload list before continuing."));
    }
    Ok(matches.into_iter().next())
}
pub async fn ingest(
    adapter: &TorahAnytime,
    db: &Database,
    job: &mut Job,
    e: &Episode,
) -> Outcome<()> {
    let video = e
        .remote
        .get("driveVideo")
        .filter(|r| r.verified && r.shared)
        .ok_or_else(|| {
            Failure::waiting("Waiting for the verified, shareable Google Drive video.")
        })?;
    let name = ingest_name(e, &video.id);
    let link = format!(
        "https://drive.google.com/uc?export=download&id={}",
        urlencoding::encode(&video.id)
    );
    let mut found = matching_upload(adapter, &name).await?;
    if job.result.is_none() && found.is_none() {
        if job.initiating {
            return Err(Failure::uncertain("An ingestion request may already exist. Review this episode's upload before restarting."));
        }
        let payload = json!({"name":name,"url":link,"uploader_version":"2.1.0","user_agent":"Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/141.0.0.0 Safari/537.36"});
        match write(adapter, db, job, "/uploads/url-fetch", &payload).await {
            Ok(_) => {
                job.result = Some(json!({"name":name,"requested":true}));
                acknowledged(db, job)?;
            }
            Err(error) => {
                if !error.ambiguous {
                    return Err(error);
                }
                found = matching_upload(adapter, &name).await?;
                if found.is_none() {
                    return Err(error);
                }
                job.result = Some(json!({"name":name,"requested":true}));
                acknowledged(db, job)?;
            }
        }
    }
    if found.is_none() {
        found = matching_upload(adapter, &name).await?;
    }
    let Some(upload) = found else {
        return Err(Failure::waiting(
            "Torah Anytime accepted ingestion; waiting for the upload to appear.",
        ));
    };
    let upload_id = id(&upload["id"]).ok_or_else(|| {
        Failure::uncertain("Torah Anytime upload has no identifier. Review the remote upload.")
    })?;
    job.result = Some(json!({"name":name,"uploadId":upload_id,"requested":true}));
    acknowledged(db, job)?;
    let status = adapter
        .read_api(&format!("/uploads/{}", path_id(&upload_id)))
        .await?;
    let ready = status["upload_completed"].as_bool() == Some(true);
    db.update(&e.id, |e| {
        e.remote.insert(
            "torahUpload".into(),
            Resource {
                id: upload_id,
                url: link,
                identity: video.id.clone(),
                episode_id: e.id.clone(),
                verified: ready,
                ..Default::default()
            },
        );
        Ok(())
    })?;
    if !ready {
        return Err(Failure::waiting(
            "Torah Anytime is importing the Drive video. Final submission waits for completion.",
        ));
    }
    Ok(())
}

pub fn submission_fingerprint(e: &Episode) -> Option<String> {
    e.torah_submission
        .as_ref()
        .map(|s| fingerprint(&s.snapshot))
}
async fn thumbnail_payload(media: &Media) -> Outcome<Value> {
    if media.size > 2 * 1024 * 1024 {
        return Err(Failure::permanent("The submission thumbnail exceeds 2 MB."));
    }
    let bytes=tokio::fs::read(&media.path).await.map_err(|_|Failure::permanent("The reviewed thumbnail is unavailable. Restore it to its original location before retrying."))?;
    if bytes.len() as u64 != media.size {
        return Err(Failure::permanent(
            "The reviewed thumbnail changed on disk. Restore the original file before retrying.",
        ));
    }
    let mime = if media.name.to_lowercase().ends_with(".png") {
        "image/png"
    } else {
        "image/jpeg"
    };
    let data = format!(
        "data:{mime};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    );
    Ok(
        json!({"id":format!("{:x}",Md5::digest(data.as_bytes())),"data":data,"URL":"","name":media.name}),
    )
}
fn lecture_payload(submission: &TorahSubmission, thumbnail: Value) -> Value {
    let s = &submission.snapshot;
    let c = &s.config;
    let mut payload = json!({"title":s.title,"desc":s.description,"title_rtl":false,"date_recorded":s.recorded_at.as_ref().unwrap_or(&submission.requested_at),"speaker":c.speaker,"language":c.language,"category":c.category,"projects":c.projects,"on_recent_list":true,"shouldSkipIntro":c.should_skip_intro,"shouldApplyWatermark":c.should_apply_watermark,"shouldBeHd":c.should_be_hd,"is_not_discoverable":false,"is_short":false,"FILE_photo":thumbnail,"isJAThumbnail":false,"isTAThumbnail":true});
    if let Some(series) = c.series {
        payload["series"] = json!(series);
    }
    if let Some(category) = c.subcategory {
        payload["subcategory"] = json!(category);
    }
    if let Some(when) = &s.publication {
        payload["schedule_publish"] = json!(when);
    }
    payload
}
pub async fn submit(
    adapter: &TorahAnytime,
    db: &Database,
    job: &mut Job,
    e: &Episode,
) -> Outcome<()> {
    let mut submission = e.torah_submission.clone().ok_or_else(|| {
        Failure::permanent("Click Submit to Torah Anytime to authorize final submission.")
    })?;
    if fingerprint(&submission.snapshot) != job.fingerprint {
        return Err(Failure::permanent(
            "Submission authorization does not match this job.",
        ));
    }
    if submission.stage == "Submitted" {
        return Ok(());
    }
    if job.initiating {
        return Err(Failure::uncertain("A final write may already have succeeded. Review the saved lecture/upload identifiers before retrying."));
    }
    let upload_id = &submission.snapshot.upload_id;
    let upload = adapter
        .read_api(&format!("/uploads/{}", path_id(upload_id)))
        .await?;
    if upload["upload_completed"].as_bool() != Some(true) {
        return Err(Failure::waiting(
            "The authorized upload is not yet complete.",
        ));
    }
    if submission.lecture_id.is_none() {
        let photo = thumbnail_payload(&submission.snapshot.thumbnail).await?;
        let payload = lecture_payload(&submission, photo);
        let response = write(adapter, db, job, "/admin/lectures", &payload).await?;
        let response: Value = response.json().await.map_err(|_| {
            Failure::uncertain(
                "Lecture creation response was unreadable. Review Torah Anytime before retrying.",
            )
        })?;
        let lecture_id = id(&response["id"]).ok_or_else(|| {
            Failure::uncertain(
                "Lecture creation returned no ID. Review Torah Anytime before retrying.",
            )
        })?;
        submission.lecture_id = Some(lecture_id);
        submission.stage = "Lecture created".into();
        db.update(&e.id, |e| {
            e.torah_submission = Some(submission.clone());
            Ok(())
        })?;
        acknowledged(db, job)?;
    }
    let lecture_id = submission
        .lecture_id
        .as_ref()
        .expect("persisted lecture id");
    if let Some(series) = submission.snapshot.config.series {
        let remote = adapter
            .read_api(&format!("/admin/lectures/{}", path_id(lecture_id)))
            .await?;
        let actual = remote
            .get("series_id")
            .or_else(|| remote.get("series"))
            .and_then(|v| v.as_i64().or_else(|| v["id"].as_i64()));
        if actual != Some(series) {
            return Err(Failure::permanent("Lecture created, but the requested Torah Anytime series could not be verified. /publish was not called. Review the saved lecture before retrying."));
        }
    }
    if let Some(when) = &submission.snapshot.publication {
        // Do not send /publish if the server silently ignored the requested native schedule.
        let remote = adapter
            .read_api(&format!("/admin/lectures/{}", path_id(lecture_id)))
            .await?;
        let actual = remote["schedule_publish"]
            .as_str()
            .and_then(|v| chrono::DateTime::parse_from_rfc3339(v).ok());
        let wanted = chrono::DateTime::parse_from_rfc3339(when).ok();
        if actual.is_none() || actual != wanted {
            return Err(Failure::permanent("Lecture created, but native publication time could not be verified. /publish was not called. Review the saved lecture in Torah Anytime."));
        }
    }
    let c = &submission.snapshot.config;
    let payload = json!({"lectureId":wire_id(lecture_id),"shouldApplyWatermark":c.should_apply_watermark,"shouldBeHd":c.should_be_hd,"shouldSkipIntro":c.should_skip_intro});
    submission.stage = "Publishing".into();
    db.update(&e.id, |e| {
        e.torah_submission = Some(submission.clone());
        Ok(())
    })?;
    write(
        adapter,
        db,
        job,
        &format!("/uploads/{}/publish", path_id(upload_id)),
        &payload,
    )
    .await?;
    submission.stage = "Submitted".into();
    submission.submitted_at = Some(Utc::now().to_rfc3339());
    db.update(&e.id,|e|{e.submitted=Some(json!({"snapshot":submission.snapshot,"lectureId":lecture_id,"submittedAt":submission.submitted_at}));e.torah_submission=Some(submission.clone());Ok(())})?;
    acknowledged(db, job)?;
    Ok(())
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
    fn post(path: &str, status: u16, body: Value, expected: Value) -> Reply {
        Reply {
            method: "POST",
            path: path.into(),
            status,
            body: body.to_string(),
            bearer: Some("fixture-token"),
            expected: Some(expected),
        }
    }
    fn prepared() -> (tempfile::TempDir, Database, Episode, Settings) {
        let directory = tempfile::tempdir().unwrap();
        let db = Database::open(&directory.path().join("db")).unwrap();
        let image=base64::engine::general_purpose::STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aJ1sAAAAASUVORK5CYII=").unwrap();
        let path = directory.path().join("thumbnail.png");
        std::fs::write(&path, &image).unwrap();
        let mut s = Settings::default();
        s.series.get_mut("main").unwrap().torah_config = r#"{"speaker":44,"category":102}"#.into();
        s.series.get_mut("main").unwrap().description_template = "First line\nSecond line".into();
        let mut e = Episode::new("main", Some(1), &s.timezone).unwrap();
        e.title = "Reviewed title".into();
        e.sponsorship = "Sponsor".into();
        e.recorded_date = "2026-12-14".into();
        e.recorded_time = "09:00".into();
        e.media.insert(
            "thumbnail".into(),
            Media {
                name: "thumbnail.png".into(),
                size: image.len() as u64,
                identity: "thumbnail-version".into(),
                path: path.to_string_lossy().into(),
                kind: "thumbnail".into(),
                ..Default::default()
            },
        );
        e.remote.insert(
            "driveVideo".into(),
            Resource {
                id: "drive-video".into(),
                verified: true,
                shared: true,
                identity: "video-version".into(),
                episode_id: e.id.clone(),
                ..Default::default()
            },
        );
        e.remote.insert(
            "driveThumbnail".into(),
            Resource {
                id: "drive-thumbnail".into(),
                verified: true,
                identity: "thumbnail-version".into(),
                ..Default::default()
            },
        );
        e.remote.insert(
            "torahUpload".into(),
            Resource {
                id: "7".into(),
                verified: true,
                identity: "drive-video".into(),
                ..Default::default()
            },
        );
        db.insert(&e).unwrap();
        (directory, db, e, s)
    }
    #[test]
    fn topic_override_is_validated_and_frozen_at_authorization() {
        let (_dir, db, e, s) = prepared();
        db.update(&e.id, |latest| {
            latest.torah_category = Some(8);
            latest.torah_subcategory = Some(27);
            Ok(())
        })
        .unwrap();
        db.authorize_torah(&e.id, &s).unwrap();
        let saved = db.get(&e.id).unwrap();
        let old = &saved.torah_submission.as_ref().unwrap().snapshot.config;
        assert_eq!(old.category, 8);
        assert_eq!(old.subcategory, Some(27));
        assert_eq!(old.speaker, 44);
        let mut changed = saved.clone();
        changed.torah_category = Some(23);
        changed.torah_subcategory = None;
        assert!(torah_preview(&changed, &s)
            .changed_fields
            .contains(&"configuration".into()));
        assert_eq!(
            changed
                .torah_submission
                .as_ref()
                .unwrap()
                .snapshot
                .config
                .category,
            8
        );
        changed.torah_subcategory = Some(27);
        assert!(effective_torah_config(&changed, &s).is_err());
        changed.torah_category = None;
        changed.torah_subcategory = None;
        assert_eq!(effective_torah_config(&changed, &s).unwrap().category, 102);
    }
    #[test]
    fn recording_time_follows_publication_and_ignores_legacy_override() {
        let (_dir, _db, mut e, s) = prepared();
        assert_eq!(e.time, "09:00");
        e.date = "2099-12-29".into();
        e.timezone = "America/New_York".into();
        e.publish_at = publication(&e.date, &e.time, &e.timezone).unwrap();
        let snapshot = torah_snapshot(&e, &s).unwrap();
        assert_eq!(snapshot.recorded_at, snapshot.publication);
        assert_eq!(
            snapshot.recorded_at.as_deref(),
            Some("2099-12-29T14:00:00Z")
        );
    }
    fn lecture_expected() -> Value {
        json!({"title":"Reviewed title (Ep. 1)","desc":"Sponsor\n\nFirst line\nSecond line","speaker":44,"category":102,"schedule_publish":null,"isTAThumbnail":true,"isJAThumbnail":false})
    }
    fn publish_expected() -> Value {
        json!({"lectureId":22,"shouldApplyWatermark":true,"shouldBeHd":false,"shouldSkipIntro":false})
    }
    fn authorize(db: &Database, e: &Episode, s: &Settings) -> Job {
        db.authorize_torah(&e.id, s).unwrap();
        db.claim().unwrap().unwrap()
    }

    #[tokio::test]
    async fn ingestion_is_automatic_but_both_final_writes_wait_for_submit() {
        let (_dir, db, mut e, s) = prepared();
        db.update(&e.id, |e| {
            e.remote.remove("torahUpload");
            Ok(())
        })
        .unwrap();
        e = db.get(&e.id).unwrap();
        let name = ingest_name(&e, "drive-video");
        let list = json!([{"id":7,"name":name}]);
        let (client,_,server)=fixture(vec![login(r#"{"token":"fixture-token"}"#),get("/uploads",json!([])),post("/uploads/url-fetch",200,json!({}),json!({"name":name,"url":"https://drive.google.com/uc?export=download&id=drive-video","uploader_version":"2.1.0"})),get("/uploads",list),get("/uploads/7",json!({"upload_completed":true})),get("/uploads/7",json!({"upload_completed":true})),post("/admin/lectures",200,json!({"id":22}),lecture_expected()),post("/uploads/7/publish",200,json!({}),publish_expected())]).await;
        let operations = crate::sync::automatic_operations(&e, &s);
        assert!(operations.contains(&"torahIngest"));
        assert!(!operations.contains(&"torahSubmit"));
        db.queue(&e, "torahIngest", "drive-video".into()).unwrap();
        let mut ingest_job = db.claim().unwrap().unwrap();
        ingest(&client, &db, &mut ingest_job, &e).await.unwrap();
        crate::jobs::complete(&mut ingest_job, Ok(()));
        db.save_job(&ingest_job).unwrap();
        let ready = db.get(&e.id).unwrap();
        assert!(ready.remote["torahUpload"].verified);
        assert!(ready.torah_submission.is_none());
        assert!(db.claim().unwrap().is_none());
        let mut submit_job = authorize(&db, &ready, &s);
        // Edits after the click must not alter the frozen submission or silently resubmit it.
        db.update(&e.id, |e| {
            e.title = "Edited after click".into();
            Ok(())
        })
        .unwrap();
        submit(&client, &db, &mut submit_job, &db.get(&e.id).unwrap())
            .await
            .unwrap();
        let saved = db.get(&e.id).unwrap();
        assert_eq!(
            saved
                .torah_submission
                .as_ref()
                .unwrap()
                .lecture_id
                .as_deref(),
            Some("22")
        );
        assert!(saved.submitted.is_some());
        assert!(crate::sync::automatic_operations(&saved, &s).contains(&"driveVideoCleanup"));
        assert!(torah_preview(&saved, &s)
            .changed_fields
            .contains(&"title".into()));
        assert!(!crate::sync::automatic_operations(&saved, &s).contains(&"torahSubmit"));
        server.await.unwrap();
    }
    #[tokio::test]
    async fn forged_final_job_without_click_cannot_make_any_request() {
        let (_dir, db, e, _s) = prepared();
        let (client, _, server) = fixture(vec![]).await;
        db.queue(&e, "torahSubmit", "unapproved".into()).unwrap();
        let mut job = db.claim().unwrap().unwrap();
        assert!(submit(&client, &db, &mut job, &e)
            .await
            .unwrap_err()
            .message
            .contains("Click Submit"));
        server.await.unwrap();
    }
    #[test]
    fn duplicate_click_does_not_queue_duplicate_submission() {
        let (_dir, db, e, s) = prepared();
        db.authorize_torah(&e.id, &s).unwrap();
        assert!(db.authorize_torah(&e.id, &s).is_err());
        assert!(db.claim().unwrap().is_some());
        assert!(db.claim().unwrap().is_none());
    }
    #[tokio::test]
    async fn retry_after_publish_rejection_reuses_saved_lecture_id() {
        let (_dir, db, e, s) = prepared();
        let (client, _, server) = fixture(vec![
            login(r#"{"token":"fixture-token"}"#),
            get("/uploads/7", json!({"upload_completed":true})),
            post("/admin/lectures", 200, json!({"id":22}), lecture_expected()),
            post("/uploads/7/publish", 400, json!({}), publish_expected()),
            get("/uploads/7", json!({"upload_completed":true})),
            post("/uploads/7/publish", 200, json!({}), publish_expected()),
        ])
        .await;
        let mut job = authorize(&db, &e, &s);
        let error = submit(&client, &db, &mut job, &db.get(&e.id).unwrap())
            .await
            .unwrap_err();
        assert!(!error.ambiguous);
        crate::jobs::complete(&mut job, Err(error));
        db.save_job(&job).unwrap();
        db.retry(&e.id, "torahSubmit").unwrap();
        let mut retry = db.claim().unwrap().unwrap();
        submit(&client, &db, &mut retry, &db.get(&e.id).unwrap())
            .await
            .unwrap();
        assert_eq!(
            db.get(&e.id).unwrap().torah_submission.unwrap().stage,
            "Submitted"
        );
        server.await.unwrap();
    }
    #[tokio::test]
    async fn ambiguous_creation_is_not_retried_or_followed_by_publish() {
        let (_dir, db, e, s) = prepared();
        let (client, _, server) = fixture(vec![
            login(r#"{"token":"fixture-token"}"#),
            get("/uploads/7", json!({"upload_completed":true})),
            post("/admin/lectures", 500, json!({}), lecture_expected()),
        ])
        .await;
        let mut job = authorize(&db, &e, &s);
        let error = submit(&client, &db, &mut job, &db.get(&e.id).unwrap())
            .await
            .unwrap_err();
        assert!(error.ambiguous);
        crate::jobs::complete(&mut job, Err(error));
        db.save_job(&job).unwrap();
        assert!(db.retry(&e.id, "torahSubmit").is_err());
        assert!(db.get(&e.id).unwrap().submitted.is_none());
        server.await.unwrap();
    }
    #[tokio::test]
    async fn unverified_schedule_prevents_final_publish_call() {
        let (_dir, db, mut e, s) = prepared();
        db.update(&e.id, |e| {
            e.date = "2030-01-01".into();
            e.publish_at = Some("2030-01-02T01:00:00Z".into());
            Ok(())
        })
        .unwrap();
        e = db.get(&e.id).unwrap();
        let mut expected = lecture_expected();
        expected["schedule_publish"] = json!(e.publish_at);
        let (client, _, server) = fixture(vec![
            login(r#"{"token":"fixture-token"}"#),
            get("/uploads/7", json!({"upload_completed":true})),
            post("/admin/lectures", 200, json!({"id":22}), expected),
            get("/admin/lectures/22", json!({"schedule_publish":null})),
        ])
        .await;
        let mut job = authorize(&db, &e, &s);
        assert!(submit(&client, &db, &mut job, &db.get(&e.id).unwrap())
            .await
            .unwrap_err()
            .message
            .contains("/publish was not called"));
        assert_eq!(
            db.get(&e.id)
                .unwrap()
                .torah_submission
                .unwrap()
                .lecture_id
                .as_deref(),
            Some("22")
        );
        server.await.unwrap();
    }
    #[tokio::test]
    async fn requested_series_is_sent_and_must_match_before_publish() {
        for actual in [json!(null), json!(936), json!(937)] {
            let (_dir, db, e, mut settings) = prepared();
            settings.series.get_mut("main").unwrap().torah_config =
                r#"{"speaker":256,"category":102,"series":937}"#.into();
            let mut expected = lecture_expected();
            expected["speaker"] = json!(256);
            expected["series"] = json!(937);
            let mut steps = vec![
                login(r#"{"token":"fixture-token"}"#),
                get("/uploads/7", json!({"upload_completed":true})),
                post("/admin/lectures", 200, json!({"id":22}), expected),
                get("/admin/lectures/22", json!({"series_id":actual})),
            ];
            if actual == 937 {
                steps.push(post(
                    "/uploads/7/publish",
                    200,
                    json!({"success":true}),
                    publish_expected(),
                ));
            }
            let (client, _, server) = fixture(steps).await;
            let mut job = authorize(&db, &e, &settings);
            let outcome = submit(&client, &db, &mut job, &db.get(&e.id).unwrap()).await;
            if actual == 937 {
                outcome.unwrap();
            } else {
                assert!(outcome
                    .unwrap_err()
                    .message
                    .contains("/publish was not called"));
            }
            let saved = db.get(&e.id).unwrap();
            assert_eq!(
                saved
                    .torah_submission
                    .as_ref()
                    .unwrap()
                    .snapshot
                    .config
                    .speaker,
                256
            );
            assert_eq!(
                saved
                    .torah_submission
                    .as_ref()
                    .unwrap()
                    .lecture_id
                    .as_deref(),
                Some("22")
            );
            assert_eq!(saved.submitted.is_some(), actual == 937);
            server.await.unwrap();
        }
    }
    #[tokio::test]
    async fn ingestion_poll_wait_does_not_resend_url_fetch_or_exhaust_retries() {
        let (_dir, db, mut e, _s) = prepared();
        db.update(&e.id, |e| {
            e.remote.remove("torahUpload");
            Ok(())
        })
        .unwrap();
        e = db.get(&e.id).unwrap();
        let name = ingest_name(&e, "drive-video");
        let list = json!([{"id":7,"name":name}]);
        let (client, _, server) = fixture(vec![
            login(r#"{"token":"fixture-token"}"#),
            get("/uploads", list.clone()),
            get("/uploads/7", json!({"upload_completed":false})),
            get("/uploads", list),
            get("/uploads/7", json!({"upload_completed":true})),
        ])
        .await;
        db.queue(&e, "torahIngest", "drive-video".into()).unwrap();
        let mut job = db.claim().unwrap().unwrap();
        let error = ingest(&client, &db, &mut job, &e).await.unwrap_err();
        assert!(error.waiting);
        crate::jobs::complete(&mut job, Err(error));
        assert_eq!(job.attempts, 0);
        ingest(&client, &db, &mut job, &db.get(&e.id).unwrap())
            .await
            .unwrap();
        server.await.unwrap();
    }
    #[test]
    fn restart_with_saved_lecture_resumes_but_in_flight_publish_requires_review() {
        let (_dir, db, e, s) = prepared();
        let mut job = authorize(&db, &e, &s);
        db.update(&e.id, |e| {
            let saved = e.torah_submission.as_mut().unwrap();
            saved.lecture_id = Some("22".into());
            saved.stage = "Lecture created".into();
            Ok(())
        })
        .unwrap();
        job.initiating = true;
        db.save_job(&job).unwrap();
        db.recover().unwrap();
        let mut recovered = db.claim().unwrap().unwrap();
        assert!(!recovered.initiating);
        db.update(&e.id, |e| {
            e.torah_submission.as_mut().unwrap().stage = "Publishing".into();
            Ok(())
        })
        .unwrap();
        recovered.initiating = true;
        db.save_job(&recovered).unwrap();
        db.recover().unwrap();
        assert!(db.claim().unwrap().is_none());
        assert!(db.retry(&e.id, "torahSubmit").is_err());
    }
}

#[cfg(test)]
mod readiness_tests {
    use crate::domain::*;
    #[test]
    fn absent_configuration_and_incomplete_media_block_submission() {
        let s = Settings::default();
        let mut e = Episode::new("main", Some(1), &s.timezone).unwrap();
        assert!(!torah_preview(&e, &s).ready);
        e.title = "Title".into();
        assert!(torah_snapshot(&e, &s).unwrap_err().contains("topic"));
    }
    #[test]
    fn old_browser_episode_records_load_without_submission_field() {
        let s = Settings::default();
        let e = Episode::new("qa", None, &s.timezone).unwrap();
        let mut value = serde_json::to_value(&e).unwrap();
        value.as_object_mut().unwrap().remove("torahSubmission");
        value.as_object_mut().unwrap().remove("torahCategory");
        value.as_object_mut().unwrap().remove("torahSubcategory");
        let decoded: Episode = serde_json::from_value(value).unwrap();
        assert!(decoded.torah_submission.is_none());
        assert!(decoded.torah_category.is_none());
        assert!(decoded.torah_subcategory.is_none());
    }
}
