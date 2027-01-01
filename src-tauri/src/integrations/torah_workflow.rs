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
        if !torah_preview(&e, s).ready {
            return Err(torah_preview(&e, s).reasons.join(" "));
        }
        let lecture_id = e
            .torah_submission
            .as_ref()
            .and_then(|s| s.lecture_id.clone());
        let snapshot = torah_snapshot(&e, s)?;
        let fp = fingerprint(&snapshot);
        e.torah_submission = Some(TorahSubmission {
            snapshot,
            stage: if lecture_id.is_some() {
                "Replacement authorized"
            } else {
                "Authorized"
            }
            .into(),
            lecture_id,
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
// The live API encodes completion as 0/1; fixtures and some responses use booleans.
pub(super) fn upload_completed(upload: &Value) -> bool {
    matches!(upload.get("upload_completed"), Some(Value::Bool(true)))
        || upload["upload_completed"].as_u64() == Some(1)
}
// Import once per submission cycle. Metadata edits reuse that prepared upload.
pub fn ingest_fingerprint(e: &Episode, _s: &Settings) -> Option<String> {
    let video = e.remote.get("driveVideo")?;
    if e.submitted.is_none() {
        return Some(video.id.clone());
    }
    Some(fingerprint(&(
        &video.id,
        e.submitted.as_ref().map(|v| &v["snapshot"]["uploadId"]),
    )))
}
fn ingest_name(e: &Episode) -> String {
    let title = e.title.trim();
    if !title.is_empty() {
        return mp4_name(title);
    }
    e.media
        .get("video")
        .map(|media| mp4_name(media.name.trim()))
        .unwrap_or_default()
}

fn mp4_name(name: &str) -> String {
    if name.is_empty() || name.to_ascii_lowercase().ends_with(".mp4") {
        name.to_owned()
    } else {
        format!("{name}.mp4")
    }
}

// Recognize uploads created before title-based naming so retries do not duplicate them.
fn previous_ingest_name(e: &Episode, drive_id: &str) -> String {
    let title: String = e
        .title
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || " -_".contains(c) {
                c
            } else {
                '_'
            }
        })
        .take(100)
        .collect();
    let title = if title.trim().is_empty() {
        "Episode"
    } else {
        title.trim()
    };
    let suffix = fingerprint(&(&e.id, drive_id));
    format!("{title}-{}.mp4", &suffix[..12])
}
async fn read(adapter: &TorahAnytime, db: &Database, job: &Job, path: &str) -> Outcome<Value> {
    let request_id = uuid::Uuid::new_v4().to_string();
    let started = std::time::Instant::now();
    db.record_sync(
        job,
        "api_request_started",
        json!({"requestId":request_id,"method":"GET","path":path}),
    );
    match adapter.read_api_with_status(path).await {
        Ok((value, status)) => {
            db.record_sync(job, "api_response", json!({"requestId":request_id,"method":"GET","path":path,"httpStatus":status,"durationMs":started.elapsed().as_millis() as u64,"responseFields":value.as_object().map(|o|o.keys().collect::<Vec<_>>()),"itemCount":value.as_array().map(Vec::len)}));
            Ok(value)
        }
        Err(error) => {
            db.record_sync(job, "api_request_failed", json!({"requestId":request_id,"method":"GET","path":path,"durationMs":started.elapsed().as_millis() as u64,"message":error.message,"ambiguous":error.ambiguous,"retryable":error.retryable}));
            Err(error)
        }
    }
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
    let request_id = uuid::Uuid::new_v4().to_string();
    let started = std::time::Instant::now();
    db.record_sync(job, "api_request_started", json!({"requestId":request_id,"method":"POST","path":path,"requestFields":payload.as_object().map(|o|o.keys().collect::<Vec<_>>()),"uploadId":if job.operation == "torahSubmit" { payload.get("uploadId") } else { None },"lectureId":payload.get("lectureId"),"series":payload.get("series"),"category":payload.get("category"),"schedulePublish":payload.get("publish_by_date")}));
    match adapter.post_api(path, payload, &token).await {
        Ok(response) => {
            db.record_sync(
                job,
                "api_response",
                json!({"requestId":request_id,"method":"POST","path":path,"httpStatus":response.status().as_u16(),"durationMs":started.elapsed().as_millis() as u64}),
            );
            Ok(response)
        }
        Err(error) => {
            db.record_sync(job, "api_request_failed", json!({"requestId":request_id,"method":"POST","path":path,"durationMs":started.elapsed().as_millis() as u64,"message":error.message,"ambiguous":error.ambiguous,"retryable":error.retryable}));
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
async fn matching_upload(
    adapter: &TorahAnytime,
    db: &Database,
    job: &Job,
    name: &str,
) -> Outcome<Option<Value>> {
    let list = read(adapter, db, job, "/uploads").await?;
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
pub(super) fn ingestion_payload(name: &str, link: &str) -> Value {
    json!({"name":name,"url":link,"uploader_version":"2.1.0","user_agent":"Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/141.0.0.0 Safari/537.36"})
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
    let replacement = e.submitted.is_some();
    let settings = db.settings()?;
    let ingest_fp = ingest_fingerprint(e, &settings)
        .ok_or_else(|| Failure::waiting("Waiting for Drive video."))?;
    // Retain checkpoints and recognize names generated by earlier versions.
    let legacy_name = format!("ros-{}-{}.mp4", e.id, video.id);
    let previous_name = previous_ingest_name(e, &video.id);
    // A short-lived version sent bare titles. Reuse any accepted upload from it.
    let bare_name = e.title.trim();
    let mut name = job
        .result
        .as_ref()
        .and_then(|r| r["name"].as_str())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            if replacement {
                format!("{}-{}.mp4", e.title.trim(), &ingest_fp[..16])
            } else {
                ingest_name(e)
            }
        });
    if name.is_empty() {
        return Err(Failure::permanent("Add an episode title or select a video with a filename before uploading to Torah Anytime."));
    }
    let link = format!(
        "https://drive.google.com/uc?export=download&id={}",
        urlencoding::encode(&video.id)
    );
    let saved_id = job
        .result
        .as_ref()
        .and_then(|r| r["uploadId"].as_str())
        .map(str::to_owned);
    let mut found = if let Some(id) = saved_id {
        Some(json!({"id":id,"name":name}))
    } else {
        // One list read checks both current and legacy identities before any creation.
        let list = read(adapter, db, job, "/uploads").await?;
        let uploads = list
            .as_array()
            .ok_or_else(|| Failure::permanent("Torah Anytime upload list was not an array."))?;
        let matches: Vec<_> = uploads
            .iter()
            .filter(|v| {
                v["name"].as_str().is_some_and(|n| {
                    n == name
                        || (!replacement
                            && (n == previous_name
                                || n == legacy_name
                                || (!bare_name.is_empty() && n == bare_name)))
                })
            })
            .collect();
        if matches.len() > 1 {
            return Err(Failure::uncertain("Multiple Torah Anytime uploads match this episode. Review the upload list before continuing."));
        }
        matches.first().map(|v| {
            name = v["name"].as_str().unwrap().to_owned();
            (*v).clone()
        })
    };
    if job.result.is_none() && found.is_none() {
        if job.initiating {
            return Err(Failure::uncertain("An ingestion request may already exist. Review this episode's upload before restarting."));
        }
        let payload = ingestion_payload(&name, &link);
        match write(adapter, db, job, "/uploads/url-fetch", &payload).await {
            Ok(response) => {
                let http_status = response.status().as_u16();
                job.result = Some(json!({"name":name,"requested":true}));
                acknowledged(db, job)?;
                // Persist the accepted request before inspecting its body, so an unreadable
                // response can never cause another import request on retry.
                let body = response.json::<Value>().await.ok();
                db.record_sync(job, "ingestion_requested", json!({
                    "httpStatus":http_status,"name":name,
                    "responseFields":body.as_ref().and_then(Value::as_object).map(|o| o.keys().collect::<Vec<_>>()),
                    "success":body.as_ref().and_then(|b| b["success"].as_bool()),
                }));
                if body.as_ref().is_some_and(|b| b["success"] == false) {
                    return Err(Failure::uncertain("Torah Anytime reported that ingestion was unsuccessful. Inspect the remote upload and export sync diagnostics before restarting."));
                }
                if let Some(upload) = body.as_ref().and_then(|b| b.get("upload")) {
                    if let Some(upload_id) = id(&upload["id"]) {
                        job.result.as_mut().unwrap()["uploadId"] = json!(upload_id);
                        db.save_job(job)?;
                        found = Some(upload.clone());
                    }
                }
            }
            Err(error) => {
                if !error.ambiguous {
                    return Err(error);
                }
                found = matching_upload(adapter, db, job, &name).await?;
                if found.is_none() {
                    return Err(error);
                }
                job.result = Some(json!({"name":name,"requested":true}));
                acknowledged(db, job)?;
            }
        }
    }
    if found.is_none() {
        found = matching_upload(adapter, db, job, &name).await?;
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
    let status = read(
        adapter,
        db,
        job,
        &format!("/uploads/{}", path_id(&upload_id)),
    )
    .await?;
    let ready = upload_completed(&status);
    db.record_sync(
        job,
        "ingestion_status",
        json!({
            "uploadId":upload_id,"name":name,"ready":ready,
            "completionValue":status["upload_completed"],
            "responseFields":status.as_object().map(|o| o.keys().collect::<Vec<_>>()),
        }),
    );
    db.update(&e.id, |e| {
        e.remote.insert(
            "torahUpload".into(),
            Resource {
                id: upload_id.clone(),
                url: link,
                identity: video.id.clone(),
                object_name: ingest_fp.clone(),
                episode_id: e.id.clone(),
                verified: ready,
                ..Default::default()
            },
        );
        Ok(())
    })?;
    if !ready {
        return Err(Failure::waiting(format!(
            "Torah Anytime upload {upload_id} ({name}) is still importing (upload_completed={}). Export sync diagnostics in Settings if this persists.",
            status["upload_completed"]
        )));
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
    let recorded = s.recorded_at.as_ref().unwrap_or(&submission.requested_at);
    let recorded_date = chrono::DateTime::parse_from_rfc3339(recorded)
        .ok()
        .and_then(|dt| {
            s.timezone
                .parse::<chrono_tz::Tz>()
                .ok()
                .map(|zone| dt.with_timezone(&zone).format("%Y-%m-%d").to_string())
        })
        .unwrap_or_else(|| recorded.chars().take(10).collect());
    let mut payload = json!({"title":s.title,"desc":s.description,"title_rtl":false,"date_recorded":recorded_date,"speaker":c.speaker,"language":c.language,"category":c.category,"projects":c.projects,"on_recent_list":true,"is_not_discoverable":false,"is_only_watchable_by_female":false,"shabbaton_year":null,"is_short":false,"event_speakers":[],"dedications":[],"FILE_photo":thumbnail,"isJAThumbnail":false,"isTAThumbnail":true});
    if let Some(series) = c.series {
        payload["series"] = json!(series);
    }
    if let Some(category) = c.subcategory {
        payload["subcategory"] = json!(category);
    }
    if let Some(when) = &s.publication {
        payload["publish_by_date"] = json!(when);
    }
    payload
}
fn lecture_record(remote: &Value) -> &Value {
    ["lecture", "data", "item"]
        .iter()
        .find_map(|key| remote.get(key).filter(|v| v.is_object()))
        .unwrap_or(remote)
}
fn lecture_series(remote: &Value) -> Option<i64> {
    let record = lecture_record(remote);
    ["series_id", "series"]
        .iter()
        .find_map(|key| record.get(key).and_then(super::readback::numeric_id))
}
fn lecture_readback(remote: &Value) -> Value {
    let record = lecture_record(remote);
    json!({"responseFields":remote.as_object().map(|o|o.keys().collect::<Vec<_>>()),
        "lectureFields":record.as_object().map(|o|o.keys().collect::<Vec<_>>()),
        "seriesId":lecture_series(remote), "seriesFieldPresent":record.get("series").is_some(),
        "seriesIdFieldPresent":record.get("series_id").is_some(),
        "seriesValueType":match &record["series"] { Value::Null=>"null",Value::Array(_)=>"array",Value::Object(_)=>"object",Value::String(_)=>"string",Value::Number(_)=>"number",_=>"boolean" },
        "seriesObjectFields":record["series"].as_object().map(|o|o.keys().collect::<Vec<_>>()),
        "seriesArrayIds":record["series"].as_array().map(|a|a.iter().filter_map(super::readback::numeric_id).collect::<Vec<_>>()),
        "schedulePublish":record["publish_by_date"].as_str()})
}
fn verify_lecture(submission: &TorahSubmission, remote: &Value) -> Outcome<()> {
    if let Some(received) = id(&lecture_record(remote)["id"]) {
        if submission
            .lecture_id
            .as_ref()
            .is_some_and(|wanted| wanted != &received)
        {
            return Err(Failure::permanent(
                "Torah Anytime returned a different lecture ID. /publish was not called.",
            ));
        }
    }
    if let Some(wanted) = submission.snapshot.config.series {
        // The dashboard's lecture endpoint omits series entirely. An explicit
        // different ID is a mismatch; an absent field is not evidence of failure.
        if lecture_series(remote).is_some_and(|actual| actual != wanted) {
            return Err(Failure::permanent(format!("Lecture {} created, but series verification is incomplete: requested {wanted}, returned {}. This app’s /publish was not called during this attempt. Check remote status, then retry the existing lecture.", submission.lecture_id.as_deref().unwrap_or(""), lecture_series(remote).map(|id|id.to_string()).unwrap_or_else(||"no recognized series ID".into()))));
        }
    }
    if let Some(wanted) = &submission.snapshot.publication {
        if !lecture_record(remote)["publish_by_date"]
            .as_str()
            .is_some_and(|actual| super::readback::same_instant(wanted, actual))
        {
            return Err(Failure::permanent("Lecture created, but native publication time could not be verified. /publish was not called. Review the saved lecture in Torah Anytime."));
        }
    }
    Ok(())
}
pub async fn inspect_submission(
    adapter: &TorahAnytime,
    db: &Database,
    job: &Job,
    e: &Episode,
) -> Outcome<String> {
    let submission = e
        .torah_submission
        .as_ref()
        .ok_or_else(|| Failure::permanent("No authorized Torah Anytime submission."))?;
    let lecture = submission
        .lecture_id
        .as_ref()
        .ok_or_else(|| Failure::permanent("No saved lecture ID."))?;
    let remote = read(
        adapter,
        db,
        job,
        &format!("/admin/lectures/{}", path_id(lecture)),
    )
    .await?;
    db.record_sync(job, "lecture_readback", json!({"method":"GET","path":format!("/admin/lectures/{lecture}"),"lectureId":lecture,"requestedSeries":submission.snapshot.config.series,"requestedPublication":submission.snapshot.publication,"response":lecture_readback(&remote)}));
    // Listing is read-only. The submitted upload may have disappeared after processing;
    // record matching remaining entries without treating absence as failed publication.
    if let Ok(uploads) = read(adapter, db, job, "/uploads").await {
        let name = mp4_name(&submission.snapshot.title);
        let matches: Vec<Value> = uploads.as_array().into_iter().flatten()
            .filter(|u| id(&u["id"]).as_deref() == Some(submission.snapshot.upload_id.as_str()) || u["name"].as_str() == Some(name.as_str()))
            .map(|u| json!({"uploadId":id(&u["id"]),"uploadCompleted":u["upload_completed"],"lectureId":super::readback::numeric_id(&u["lecture_id"]).or_else(|| super::readback::numeric_id(&u["lectureId"])),"responseFields":u.as_object().map(|o|o.keys().collect::<Vec<_>>())})).collect();
        db.record_sync(job, "upload_bucket_readback", json!({"requestedUploadId":submission.snapshot.upload_id,"matchingCount":matches.len(),"matches":matches}));
    }
    verify_lecture(submission, &remote)?;
    let series_status = if submission.snapshot.config.series.is_none() {
        "No series requested"
    } else if lecture_series(&remote).is_some() {
        "Series confirmed"
    } else {
        "Series was requested; this endpoint does not expose its saved assignment"
    };
    let publication_status = if submission.snapshot.publication.is_some() {
        "saved publication time confirmed"
    } else {
        "saved lecture confirmed; no publication time requested"
    };
    Ok(format!("Lecture {lecture}: {publication_status}. {series_status}. This read-only check does not establish whether video processing has completed."))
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
    let upload = read(
        adapter,
        db,
        job,
        &format!("/uploads/{}", path_id(upload_id)),
    )
    .await?;
    if !upload_completed(&upload) {
        return Err(Failure::waiting(
            "The authorized upload is not yet complete.",
        ));
    }
    if submission.lecture_id.is_none() || submission.stage == "Replacement authorized" {
        let photo = thumbnail_payload(&submission.snapshot.thumbnail).await?;
        let mut payload = lecture_payload(&submission, photo);
        if let Some(lecture_id) = &submission.lecture_id {
            payload["id"] = wire_id(lecture_id);
        }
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
        if submission
            .lecture_id
            .as_ref()
            .is_some_and(|expected| expected != &lecture_id)
        {
            return Err(Failure::uncertain("Torah Anytime returned a different lecture ID for the replacement. Inspect the existing lecture before retrying."));
        }
        db.record_sync(job, "lecture_created", json!({"method":"POST","path":"/admin/lectures","lectureId":lecture_id,"requestedSeries":submission.snapshot.config.series,"requestedPublication":submission.snapshot.publication,"response":lecture_readback(&response)}));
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
    if submission.snapshot.config.series.is_some() || submission.snapshot.publication.is_some() {
        let remote = read(
            adapter,
            db,
            job,
            &format!("/admin/lectures/{}", path_id(lecture_id)),
        )
        .await?;
        let summary = lecture_readback(&remote);
        db.record_sync(job, "lecture_readback", json!({"method":"GET","path":format!("/admin/lectures/{lecture_id}"),"lectureId":lecture_id,"requestedSeries":submission.snapshot.config.series,"requestedPublication":submission.snapshot.publication,"response":summary}));
        verify_lecture(&submission, &remote)?;
    }
    let c = &submission.snapshot.config;
    let payload = json!({"lectureId":wire_id(lecture_id),"shouldApplyWatermark":c.should_apply_watermark,"shouldBeHd":c.should_be_hd,"shouldSkipIntro":c.should_skip_intro});
    submission.stage = "Publishing".into();
    db.update(&e.id, |e| {
        e.torah_submission = Some(submission.clone());
        Ok(())
    })?;
    let response = write(
        adapter,
        db,
        job,
        &format!("/uploads/{}/publish", path_id(upload_id)),
        &payload,
    )
    .await?;
    let http_status = response.status().as_u16();
    let body = response.json::<Value>().await.ok();
    db.record_sync(job, "processing_requested", json!({"uploadId":upload_id,"lectureId":lecture_id,"httpStatus":http_status,"responseFields":body.as_ref().and_then(Value::as_object).map(|o|o.keys().collect::<Vec<_>>()),"success":body.as_ref().and_then(|v|v["success"].as_bool())}));
    if body.as_ref().is_some_and(|v| v["success"] == false) {
        acknowledged(db, job)?;
        return Err(Failure::permanent("Torah Anytime rejected video processing despite a successful HTTP response. The lecture and upload IDs were retained; check remote status before retrying."));
    }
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
    fn mark_submitted(db: &Database, e: &Episode, s: &Settings) -> Episode {
        let mut job = authorize(db, e, s);
        db.update(&e.id, |e| {
            let sub = e.torah_submission.as_mut().unwrap();
            sub.stage = "Submitted".into();
            sub.lecture_id = Some("22".into());
            e.submitted = Some(json!({"snapshot":sub.snapshot,"lectureId":"22"}));
            Ok(())
        })
        .unwrap();
        crate::jobs::complete(&mut job, Ok(()));
        db.save_job(&job).unwrap();
        db.get(&e.id).unwrap()
    }

    #[tokio::test]
    async fn edit_reimports_drive_video_and_only_submit_replaces_existing_lecture() {
        for edit in ["title", "video", "thumbnail"] {
            let (_dir, db, e, s) = prepared();
            db.save_settings(&s).unwrap();
            let mut e = mark_submitted(&db, &e, &s);
            assert!(torah_changed_fields(&e, &s).is_empty());
            assert!(!torah_preview(&e, &s).ready);
            assert!(!crate::sync::automatic_operations(&e, &s).contains(&"torahIngest"));
            db.update(&e.id, |e| {
                if edit == "video" {
                    e.remote.get_mut("driveVideo").unwrap().id = "replacement-drive".into();
                } else if edit == "thumbnail" {
                    e.media.get_mut("thumbnail").unwrap().identity = "replacement-thumbnail".into();
                    e.remote.get_mut("driveThumbnail").unwrap().identity =
                        "replacement-thumbnail".into();
                } else {
                    e.title = "Edited title".into();
                }
                Ok(())
            })
            .unwrap();
            e = db.get(&e.id).unwrap();
            assert!(!torah_preview(&e, &s).ready);
            assert!(db.authorize_torah(&e.id, &s).is_err());
            let ops = crate::sync::automatic_operations(&e, &s);
            assert!(ops.contains(&"torahIngest"));
            assert!(!ops.contains(&"torahSubmit"));
            let fp = ingest_fingerprint(&e, &s).unwrap();
            let name = format!("{}-{}.mp4", e.title, &fp[..16]);
            let drive_id = &e.remote["driveVideo"].id;
            let (client, _, server) = fixture(vec![
                login(r#"{"token":"fixture-token"}"#),
                // The old same-title upload must never be reused for a replacement.
                get("/uploads", json!([{"id":"7","name":ingest_name(&e),"upload_completed":1}])),
                post("/uploads/url-fetch", 200, json!({"success":true,"upload":{"id":"8"}}),
                    json!({"name":name,"url":format!("https://drive.google.com/uc?export=download&id={drive_id}")})),
                get("/uploads/8", json!({"upload_completed":1})),
            ]).await;
            db.queue(&e, "torahIngest", fp).unwrap();
            let mut job = db.claim().unwrap().unwrap();
            ingest(&client, &db, &mut job, &e).await.unwrap();
            crate::jobs::complete(&mut job, Ok(()));
            db.save_job(&job).unwrap();
            server.await.unwrap();
            e = db.get(&e.id).unwrap();
            assert_eq!(e.torah_submission.as_ref().unwrap().stage, "Submitted");
            assert!(torah_preview(&e, &s).ready);
            assert!(!crate::sync::automatic_operations(&e, &s).contains(&"torahSubmit"));
            let imported_fp = ingest_fingerprint(&e, &s);
            db.update(&e.id, |e| {
                e.title = "Final reviewed title".into();
                e.description_override = Some("Final description".into());
                let thumbnail = e.media.get_mut("thumbnail").unwrap();
                thumbnail.identity = "new-thumbnail-version".into();
                e.remote.get_mut("driveThumbnail").unwrap().identity = thumbnail.identity.clone();
                Ok(())
            })
            .unwrap();
            e = db.get(&e.id).unwrap();
            assert_eq!(ingest_fingerprint(&e, &s), imported_fp);
            assert!(torah_preview(&e, &s).ready);
            assert!(!crate::sync::automatic_operations(&e, &s).contains(&"torahIngest"));
            let mut job = authorize(&db, &e, &s);
            assert!(db.authorize_torah(&e.id, &s).is_err());
            let mut expected = lecture_expected();
            expected["title"] = json!(e.title);
            expected["desc"] = json!("Final description");
            expected["id"] = json!(22);
            let (client, _, server) = fixture(vec![
                login(r#"{"token":"fixture-token"}"#),
                get("/uploads/8", json!({"upload_completed":1})),
                post("/admin/lectures", 200, json!({"id":22}), expected),
                post(
                    "/uploads/8/publish",
                    200,
                    json!({"success":true}),
                    publish_expected(),
                ),
            ])
            .await;
            submit(&client, &db, &mut job, &db.get(&e.id).unwrap())
                .await
                .unwrap();
            server.await.unwrap();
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
            assert_eq!(saved.torah_submission.as_ref().unwrap().stage, "Submitted");
            assert!(torah_changed_fields(&saved, &s).is_empty());
            assert!(!crate::sync::automatic_operations(&saved, &s).contains(&"torahIngest"));
            assert!(!torah_preview(&saved, &s).ready);
        }
    }

    #[tokio::test]
    async fn replacement_with_past_date_is_immediate_and_keeps_recorded_date() {
        let (_dir, db, e, s) = prepared();
        let e = mark_submitted(&db, &e, &s);
        db.update(&e.id, |e| {
            e.date = "2020-01-01".into();
            e.time = "09:00".into();
            e.timezone = "America/New_York".into();
            e.publish_at = publication(&e.date, &e.time, &e.timezone)?;
            e.title = "Replacement".into();
            let fp = ingest_fingerprint(e, &s).unwrap();
            let upload = e.remote.get_mut("torahUpload").unwrap();
            upload.id = "8".into();
            upload.object_name = fp;
            Ok(())
        })
        .unwrap();
        let e = db.get(&e.id).unwrap();
        assert!(torah_preview(&e, &s).ready);
        assert!(torah_preview(&e, &s).publication.is_none());
        // Future schedules still apply to replacements.
        let mut future = e.clone();
        future.publish_at = Some("2099-01-01T14:00:00Z".into());
        assert_eq!(
            torah_snapshot(&future, &s).unwrap().publication,
            future.publish_at
        );
        let mut job = authorize(&db, &e, &s);
        let saved = db.get(&e.id).unwrap();
        let sub = saved.torah_submission.as_ref().unwrap();
        assert!(sub.snapshot.publication.is_none());
        let payload = lecture_payload(sub, json!({}));
        assert!(payload.get("publish_by_date").is_none());
        assert_eq!(payload["date_recorded"], "2020-01-01");
        let (client, _, server) = fixture(vec![
            login(r#"{"token":"fixture-token"}"#),
            get("/uploads/8", json!({"upload_completed":1})),
            post(
                "/admin/lectures",
                200,
                json!({"id":22}),
                json!({"id":22,"title":"Replacement","date_recorded":"2020-01-01"}),
            ),
            post(
                "/uploads/8/publish",
                200,
                json!({"success":true}),
                publish_expected(),
            ),
        ])
        .await;
        submit(&client, &db, &mut job, &saved).await.unwrap();
        server.await.unwrap();
        let saved = db.get(&e.id).unwrap();
        assert!(torah_changed_fields(&saved, &s).is_empty());
        assert!(!crate::sync::automatic_operations(&saved, &s).contains(&"torahIngest"));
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
    fn completion_accepts_only_boolean_true_or_numeric_one() {
        for value in [json!(true), json!(1)] {
            assert!(upload_completed(&json!({"upload_completed":value})));
        }
        for value in [
            json!(false),
            json!(0),
            json!(2),
            json!(-1),
            json!("1"),
            json!(null),
        ] {
            assert!(!upload_completed(&json!({"upload_completed":value})));
        }
        assert!(!upload_completed(&json!({})));
    }

    #[test]
    fn torah_title_omits_episode_suffix_while_other_platforms_keep_it() {
        let (_dir, _db, e, s) = prepared();
        assert_eq!(derive(&e, &s).title, "Reviewed title (Ep. 1)");
        assert_eq!(derive(&e, &s).filename, "Reviewed title (Ep. 1).mp3");
        assert!(derive(&e, &s)
            .suggested_audio_url
            .ends_with("Reviewed+title+%28Ep.+1%29.mp3"));
        assert_eq!(
            super::super::squarespace_plan::plan(&e, &s, &derive(&e, &s)).title,
            "Reviewed title (Ep. 1)"
        );
        assert_eq!(torah_snapshot(&e, &s).unwrap().title, "Reviewed title");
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
        json!({"title":"Reviewed title","desc":"Sponsor\n\nFirst line\nSecond line","speaker":44,"category":102,"publish_by_date":null,"isTAThumbnail":true,"isJAThumbnail":false})
    }
    fn publish_expected() -> Value {
        json!({"lectureId":22,"shouldApplyWatermark":true,"shouldBeHd":false,"shouldSkipIntro":false})
    }
    fn authorize(db: &Database, e: &Episode, s: &Settings) -> Job {
        db.authorize_torah(&e.id, s).unwrap();
        db.claim().unwrap().unwrap()
    }

    #[tokio::test]
    async fn accepted_ingestion_checkpoints_returned_upload_id_before_a_failed_status_read() {
        let (_dir, db, e, _) = prepared();
        let (client, _, server) = fixture(vec![
            login(r#"{"token":"fixture-token"}"#),
            get("/uploads", json!([])),
            post(
                "/uploads/url-fetch",
                200,
                json!({"success":true,"upload":{"id":"saved-id"}}),
                json!({"name":ingest_name(&e)}),
            ),
            Reply {
                method: "GET",
                path: "/uploads/saved-id".into(),
                status: 404,
                body: "{}".into(),
                bearer: Some("fixture-token"),
                expected: None,
            },
            get("/uploads/saved-id", json!({"upload_completed":1})),
        ])
        .await;
        db.queue(&e, "torahIngest", "drive-video".into()).unwrap();
        let mut job = db.claim().unwrap().unwrap();
        let error = ingest(&client, &db, &mut job, &e).await.unwrap_err();
        assert!(error
            .message
            .contains("GET /uploads/saved-id failed (HTTP 404)"));
        assert_eq!(job.result.as_ref().unwrap()["uploadId"], "saved-id");
        assert!(db.claim().unwrap().is_none());
        ingest(&client, &db, &mut job, &e).await.unwrap();
        assert!(db.get(&e.id).unwrap().remote["torahUpload"].verified);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn ingestion_reports_provider_rejection_even_with_http_success() {
        let (_dir, db, e, _) = prepared();
        let name = ingest_name(&e);
        let (client, _, server) = fixture(vec![
            login(r#"{"token":"fixture-token"}"#),
            get("/uploads", json!([])),
            post("/uploads/url-fetch", 200, json!({"success":false,"error":"private-provider-detail"}),
                json!({"name":name,"url":"https://drive.google.com/uc?export=download&id=drive-video"})),
        ]).await;
        db.queue(&e, "torahIngest", "drive-video".into()).unwrap();
        let mut job = db.claim().unwrap().unwrap();
        let error = ingest(&client, &db, &mut job, &e).await.unwrap_err();
        assert!(error.ambiguous);
        assert!(!job.initiating);
        assert_eq!(job.result.unwrap()["requested"], true);
        let diagnostics = db.sync_diagnostics().unwrap().to_string();
        assert!(diagnostics.contains("ingestion_requested"));
        assert!(!diagnostics.contains("private-provider-detail"));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn legacy_ingestion_is_reused_and_diagnostics_capture_missing_completion() {
        let (_dir, db, e, _) = prepared();
        let legacy = format!("ros-{}-drive-video.mp4", e.id);
        let (client, _, server) = fixture(vec![
            login(r#"{"token":"fixture-token"}"#),
            get("/uploads", json!([{"id":7,"name":legacy}])),
            get(
                "/uploads/7",
                json!({"status":"pending","token":"private-response-secret"}),
            ),
            get("/uploads/7", json!({"upload_completed":true})),
        ])
        .await;
        db.queue(&e, "torahIngest", "drive-video".into()).unwrap();
        let mut job = db.claim().unwrap().unwrap();
        let error = ingest(&client, &db, &mut job, &e).await.unwrap_err();
        assert!(error.waiting);
        assert!(error.message.contains("upload_completed=null"));
        assert_eq!(job.result.as_ref().unwrap()["name"], legacy);
        let diagnostics = db.sync_diagnostics().unwrap().to_string();
        assert!(diagnostics.contains("ingestion_status"));
        assert!(!diagnostics.contains("private-response-secret"));
        assert!(!diagnostics.contains("fixture-token"));
        ingest(&client, &db, &mut job, &e).await.unwrap();
        server.await.unwrap();
    }

    #[test]
    fn ingestion_name_uses_title_then_original_video_filename() {
        let (_dir, _db, mut e, _) = prepared();
        e.media.insert(
            "video".into(),
            Media {
                name: "Original video.mov".into(),
                ..Default::default()
            },
        );
        e.title = "  Test / Blah: שאלות?  ".into();
        assert_eq!(ingest_name(&e), "Test / Blah: שאלות?.mp4");
        e.title = "Test.MP4".into();
        assert_eq!(ingest_name(&e), "Test.MP4");
        e.title = "Test 3:49".into();
        assert_eq!(ingest_name(&e), "Test 3:49.mp4");
        e.title.clear();
        assert_eq!(ingest_name(&e), "Original video.mov.mp4");
        e.title = " \t ".into();
        assert_eq!(ingest_name(&e), "Original video.mov.mp4");
        e.media.remove("video");
        assert!(ingest_name(&e).is_empty());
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
        let name = ingest_name(&e);
        let list = json!([{"id":7,"name":name}]);
        let (client,_,server)=fixture(vec![login(r#"{"token":"fixture-token"}"#),get("/uploads",json!([])),post("/uploads/url-fetch",200,json!({}),json!({"name":name,"url":"https://drive.google.com/uc?export=download&id=drive-video","uploader_version":"2.1.0"})),get("/uploads",list),get("/uploads/7",json!({"upload_completed":1})),get("/uploads/7",json!({"upload_completed":1})),post("/admin/lectures",200,json!({"id":22}),lecture_expected()),post("/uploads/7/publish",200,json!({}),publish_expected())]).await;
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
        assert!(!crate::sync::automatic_operations(&saved, &s).contains(&"driveVideoCleanup"));
        assert!(saved.remote["driveVideo"].deleted_at.is_none());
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
    // Captured browser submission; only the thumbnail bytes/ID are replaced.
    #[tokio::test]
    async fn submission_matches_browser_har_payloads() {
        let captured: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/torah-submission.json"))
                .unwrap();
        let (_dir, db, e, settings) = prepared();
        let mut job = authorize(&db, &e, &settings);
        let mut saved = db.get(&e.id).unwrap();
        let submission = saved.torah_submission.as_mut().unwrap();
        let expected = &captured["lecture"];
        submission.snapshot.title = expected["title"].as_str().unwrap().into();
        submission.snapshot.description = expected["desc"].as_str().unwrap().into();
        submission.snapshot.publication =
            Some(expected["publish_by_date"].as_str().unwrap().into());
        submission.snapshot.recorded_at = submission.snapshot.publication.clone();
        submission.snapshot.timezone = "America/New_York".into();
        submission.snapshot.config = TorahConfig {
            category: 102,
            ..Default::default()
        };
        assert_eq!(
            lecture_payload(submission, expected["FILE_photo"].clone()),
            *expected
        );

        // Resume the created lecture and verify the captured processing request.
        submission.lecture_id = Some("500347".into());
        submission.stage = "Lecture created".into();
        submission.snapshot.upload_id = "1dff10d4-d0b9-4191-9a37-5ff02d2cfc88".into();
        job.fingerprint = fingerprint(&submission.snapshot);
        let (client, _, server) = fixture(vec![
            login(r#"{"token":"fixture-token"}"#),
            get(
                "/uploads/1dff10d4-d0b9-4191-9a37-5ff02d2cfc88",
                json!({"upload_completed":1}),
            ),
            get(
                "/admin/lectures/500347",
                json!({"id":500347,"publish_by_date":expected["publish_by_date"]}),
            ),
            post(
                "/uploads/1dff10d4-d0b9-4191-9a37-5ff02d2cfc88/publish",
                200,
                json!({"success":true}),
                captured["publish"].clone(),
            ),
        ])
        .await;
        submit(&client, &db, &mut job, &saved).await.unwrap();
        server.await.unwrap();
    }

    #[tokio::test]
    async fn new_scheduled_lecture_uses_publish_by_date_without_requiring_series_readback() {
        let (_dir, db, mut e, mut settings) = prepared();
        e.publish_at = Some("2099-12-22T14:00:00Z".into());
        e.date = "2099-12-22".into();
        e.time = "09:00".into();
        e.timezone = "America/New_York".into();
        db.update(&e.id, |saved| {
            *saved = e.clone();
            Ok(())
        })
        .unwrap();
        settings.series.get_mut("main").unwrap().torah_config =
            r#"{"speaker":256,"category":102,"series":937}"#.into();
        let mut job = authorize(&db, &e, &settings);
        let saved = db.get(&e.id).unwrap();
        let payload = lecture_payload(saved.torah_submission.as_ref().unwrap(), json!({}));
        assert!(payload.get("schedule_publish").is_none());
        assert_eq!(payload["date_recorded"], "2099-12-22");
        let (client, _, server) = fixture(vec![
            login(r#"{"token":"fixture-token"}"#),
            get("/uploads/7", json!({"upload_completed":true})),
            post(
                "/admin/lectures",
                200,
                json!({"id":22}),
                json!({"series":937,"publish_by_date":"2099-12-22T14:00:00Z"}),
            ),
            get(
                "/admin/lectures/22",
                json!({"id":22,"publish_by_date":"2099-12-22T14:00:00.000Z"}),
            ),
            post(
                "/uploads/7/publish",
                200,
                json!({"success":true}),
                publish_expected(),
            ),
        ])
        .await;
        submit(&client, &db, &mut job, &saved).await.unwrap();
        assert!(db.get(&e.id).unwrap().submitted.is_some());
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
        expected["publish_by_date"] = json!(e.publish_at);
        let (client, _, server) = fixture(vec![
            login(r#"{"token":"fixture-token"}"#),
            get("/uploads/7", json!({"upload_completed":true})),
            post("/admin/lectures", 200, json!({"id":22}), expected),
            get("/admin/lectures/22", json!({"publish_by_date":null})),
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
    async fn inspection_only_reads_existing_lecture_and_logs_matching_bucket_entries() {
        let (_dir, db, e, mut settings) = prepared();
        settings.series.get_mut("main").unwrap().torah_config =
            r#"{"speaker":256,"category":102,"series":937}"#.into();
        let job = authorize(&db, &e, &settings);
        db.update(&e.id, |e| {
            let sub = e.torah_submission.as_mut().unwrap();
            sub.lecture_id = Some("22".into());
            sub.stage = "Lecture created".into();
            Ok(())
        })
        .unwrap();
        let name = mp4_name(&e.title);
        let (client,_,server) = fixture(vec![
            login(r#"{"token":"fixture-token"}"#),
            get("/admin/lectures/22", json!({"data":{"id":22,"series_id":null,"series":{"id":"937"},"unrelatedSecret":"response-secret-sentinel"}})),
            get("/uploads", json!([{"id":"7","name":name,"upload_completed":1},{"id":"8","name":name,"upload_completed":1},{"id":"9","name":"Other episode.mp4"}])),
        ]).await;
        let result = inspect_submission(&client, &db, &job, &db.get(&e.id).unwrap())
            .await
            .unwrap();
        assert!(result.contains("saved lecture confirmed"));
        let saved = db.get(&e.id).unwrap();
        assert!(saved.submitted.is_none());
        assert_eq!(saved.torah_submission.unwrap().stage, "Lecture created");
        let log = db.sync_diagnostics().unwrap();
        let text = log.to_string();
        assert!(text.contains("api_request_started"));
        assert!(text.contains("httpStatus"));
        assert!(!text.contains("response-secret-sentinel"));
        let bucket = log["events"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["event"] == "upload_bucket_readback")
            .unwrap();
        assert_eq!(bucket["details"]["status"]["matchingCount"], 2);
        server.await.unwrap();
    }
    #[tokio::test]
    async fn requested_series_is_sent_and_must_match_before_publish() {
        for actual in [
            json!(null),
            json!(936),
            json!(937),
            json!("937"),
            json!({"id":"937"}),
        ] {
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
            if actual.is_null() || super::super::readback::numeric_id(&actual) == Some(937) {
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
            if actual.is_null() || super::super::readback::numeric_id(&actual) == Some(937) {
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
            assert_eq!(
                saved.submitted.is_some(),
                actual.is_null() || super::super::readback::numeric_id(&actual) == Some(937)
            );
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
        let name = ingest_name(&e);
        let list = json!([{"id":7,"name":name}]);
        let (client, _, server) = fixture(vec![
            login(r#"{"token":"fixture-token"}"#),
            get("/uploads", list.clone()),
            get("/uploads/7", json!({"upload_completed":false})),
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
    fn default_topic_does_not_bypass_required_media() {
        let s = Settings::default();
        let mut e = Episode::new("main", Some(1), &s.timezone).unwrap();
        assert!(!torah_preview(&e, &s).ready);
        e.title = "Title".into();
        assert!(torah_snapshot(&e, &s).unwrap_err().contains("Drive video"));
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
