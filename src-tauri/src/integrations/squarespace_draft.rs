//! Explicit main-show draft workflow, matching the supplied HAR's endpoints.
use super::*;
use crate::{
    domain::{derive, Episode, Resource, Settings},
    integrations::{squarespace_content::main_draft, squarespace_plan},
    jobs::{Failure, Job},
    storage::Database,
};
type Outcome<T> = std::result::Result<T, Failure>;
impl Squarespace {
    pub(crate) async fn verify_video_link(&self, e: &Episode, settings: &Settings) -> Outcome<()> {
        let Some(post) = e.remote.get("squarespace") else {
            return Ok(());
        };
        let _guard = self.operation.lock().await;
        let mut session = self.saved().map_err(Failure::authentication)?;
        let actual = self
            .full_draft_post(
                &settings.series[&e.series].collection_id,
                &post.id,
                &mut session,
            )
            .await?;
        let plan = squarespace_plan::plan(e, settings, &derive(e, settings));
        let expected = main_draft(actual.clone(), &post.identity, &plan)?;
        if actual["body"]["layout"] != expected["body"]["layout"] {
            return Err(Failure::waiting("Website content does not yet match the replacement video. Original video retained."));
        }
        Ok(())
    }

    pub(crate) async fn verify_audio_link(&self, e: &Episode, settings: &Settings) -> Outcome<()> {
        let Some(post) = e.remote.get("squarespace") else {
            return Ok(());
        };
        let _guard = self.operation.lock().await;
        let mut session = self.saved().map_err(Failure::authentication)?;
        let actual = self
            .full_draft_post(
                &settings.series[&e.series].collection_id,
                &post.id,
                &mut session,
            )
            .await?;
        let url = e
            .remote
            .get("audio")
            .map(|r| r.url.as_str())
            .unwrap_or_default();
        verify_audio_url(&actual["body"]["layout"], url)
    }

    pub async fn check_saved_post(
        &self,
        e: &Episode,
        settings: &Settings,
        db: &Database,
        job: &Job,
    ) -> Outcome<()> {
        let _guard = self.operation.lock().await;
        let saved = e
            .remote
            .get("squarespace")
            .ok_or_else(|| Failure::permanent("No saved Squarespace post."))?;
        let mut session = self.saved().map_err(Failure::authentication)?;
        let actual = self
            .full_draft_post(
                &settings.series[&e.series].collection_id,
                &saved.id,
                &mut session,
            )
            .await?;
        let plan = squarespace_plan::plan(e, settings, &derive(e, settings));
        let expected = main_draft(actual.clone(), &saved.identity, &plan)?;
        db.record_sync(job, "saved_post_readback", json!({"method":"GET","path":format!("/api/content/blogs/{}/text-posts/{}",plan.collection_id,saved.id),"duplicateId":saved.id,"workflowState":actual["workflowState"],"requestedPublishOn":expected["publishOn"],"savedPublishOn":actual["publishOn"],"firstLayoutDifference":crate::integrations::readback::first_difference(&expected["body"]["layout"], &actual["body"]["layout"], "body.layout")}));
        let image = e
            .media
            .get("thumbnail")
            .ok_or_else(|| Failure::permanent("No selected thumbnail to verify."))?;
        let checkpoint = job.result.as_ref().ok_or_else(|| {
            Failure::permanent("No saved image checkpoint; inspect the existing post.")
        })?;
        if checkpoint["thumbnailIdentity"].as_str() != Some(image.identity.as_str())
            || !thumbnail_ready(
                &actual,
                checkpoint["previousCoverUrl"].as_str().unwrap_or(""),
            )
        {
            return Err(Failure::permanent("The current Squarespace thumbnail could not be confirmed from its saved upload checkpoint."));
        }
        verify_draft_readback(&expected, &actual)
    }
    pub async fn inspect_schedule(&self, e: &Episode, settings: &Settings) -> Result<String> {
        let _guard = self.operation.lock().await;
        let mut session = self.saved()?;
        let resource = e
            .remote
            .get("squarespace")
            .ok_or("This episode has no saved Squarespace post.")?;
        let post = self
            .full_draft_post(
                &settings.series[&e.series].collection_id,
                &resource.id,
                &mut session,
            )
            .await
            .map_err(|f| f.message)?;
        let requested = e
            .publish_at
            .as_deref()
            .and_then(|v| chrono::DateTime::parse_from_rfc3339(v).ok())
            .ok_or("Choose a publication time first.")?
            .timestamp_millis();
        let actual = timestamp_millis(&post["publishOn"]);
        let zone: chrono_tz::Tz = e
            .timezone
            .parse()
            .map_err(|_| "Unknown publication timezone")?;
        let local = |millis| {
            chrono::DateTime::from_timestamp_millis(millis)
                .map(|dt| {
                    dt.with_timezone(&zone)
                        .format("%Y-%m-%d %I:%M:%S %p %Z")
                        .to_string()
                })
                .unwrap_or_else(|| "invalid timestamp".into())
        };
        Ok(format!("Requested: {}. Squarespace saved: {}. Difference: {} seconds. Saved publishOn: {}. This check did not change the post.",
            local(requested), actual.map(local).unwrap_or_else(|| "missing/invalid".into()),
            actual.map(|v| ((v-requested) as f64 / 1000.).to_string()).unwrap_or_else(|| "unknown".into()), post["publishOn"]))
    }
    async fn draft_read(&self, path: &str, session: &mut Session) -> Outcome<Value> {
        let route = path.split('?').next().unwrap_or(path);
        let response = self.get(path, session).await.map_err(Failure::transient)?;
        apply_cookies(session, &response);
        self.persist(session)?;
        let status = response.status();
        let login_redirect = response.url().path().contains("/login");
        let value = response.json::<Value>().await;
        if status == reqwest::StatusCode::UNAUTHORIZED
            || status == reqwest::StatusCode::FORBIDDEN
            || login_redirect
            || value.as_ref().is_ok_and(authentication_rejected)
        {
            return Err(Failure::authentication(format!(
                "Squarespace GET {route} requires authentication (HTTP {}). Verify the connection and retry this saved operation.", status.as_u16()
            )));
        }
        if status == reqwest::StatusCode::TOO_MANY_REQUESTS || status.is_server_error() {
            return Err(Failure::transient(format!(
                "Squarespace GET {route} temporarily failed (HTTP {}). The read can be retried without creating another post.", status.as_u16()
            )));
        }
        if !status.is_success() {
            let hint = if status == reqwest::StatusCode::NOT_FOUND {
                "Check the configured collection/template and whether the saved duplicate still exists."
            } else {
                "Check the collection/template settings and report this status and endpoint if it persists."
            };
            return Err(Failure::permanent(format!(
                "Squarespace GET {route} failed (HTTP {}). {hint} Existing duplicate checkpoints are retained.", status.as_u16()
            )));
        }
        let value = value.map_err(|_| Failure::permanent(format!(
            "Squarespace GET {route} returned HTTP {} without the expected JSON. Verify the connection before retrying.", status.as_u16()
        )))?;
        if provider_rejected(&value) {
            return Err(Failure::permanent(format!(
                "Squarespace GET {route} rejected the request (HTTP {}). Existing duplicate checkpoints are retained.", status.as_u16()
            )));
        }
        Ok(value)
    }
    async fn draft_write(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&Value>,
        session: &mut Session,
    ) -> Outcome<Value> {
        let mut request = self
            .http
            .request(method, format!("{}{path}", self.api))
            .timeout(Duration::from_secs(60))
            .header("Cookie", session.header(path)?)
            .header("Origin", SITE)
            .header("Referer", format!("{SITE}/config/pages"))
            .header("User-Agent", &session.user_agent)
            .header(
                "x-csrf-token",
                session
                    .crumb()
                    .ok_or_else(|| "Squarespace CSRF token missing".to_string())?,
            );
        if let Some(body) = body {
            request = request.json(body);
        }
        let response=request.send().await.map_err(|_|Failure::uncertain("Squarespace draft write was interrupted. Inspect the remote draft before retrying; creation will not be repeated automatically."))?;
        checked_write_status(response.status())?;
        apply_cookies(session, &response);
        self.persist(session).map_err(|_| Failure::uncertain("Squarespace accepted a write but its rotated session could not be saved. Inspect the remote draft before retrying."))?;
        let value: Value = response.json().await.map_err(|_|Failure::uncertain("Squarespace accepted a draft write but its response could not be read. Inspect the remote draft before retrying."))?;
        if provider_rejected(&value) {
            return Err(Failure::uncertain("Squarespace returned an unexpected draft-write result. Inspect the draft and test the connection before retrying."));
        }
        Ok(value)
    }
    async fn full_draft_post(
        &self,
        collection: &str,
        id: &str,
        session: &mut Session,
    ) -> Outcome<Value> {
        if !valid_item_id(collection) || !valid_item_id(id) {
            return Err(Failure::permanent("Invalid Squarespace post identity"));
        }
        let value = self
            .draft_read(
                &format!("/api/content/blogs/{collection}/text-posts/{id}"),
                session,
            )
            .await?;
        let post = value.get("item").unwrap_or(&value).clone();
        if post["id"] != id || post["collectionId"] != collection || post.get("body").is_none() {
            return Err(Failure::permanent("Squarespace returned an unexpected post identity or layout. No post will be overwritten."));
        }
        Ok(post)
    }
    pub(super) async fn source_post(
        &self,
        collection: &str,
        configured: &str,
        session: &mut Session,
    ) -> Outcome<Value> {
        let id = if configured.is_empty() {
            let list = self
                .draft_read(&source_list_path(collection), session)
                .await?;
            let items = list
                .as_array()
                .or_else(|| list["items"].as_array())
                .or_else(|| list["results"].as_array())
                .ok_or_else(|| Failure::permanent("Squarespace returned no template list"))?;
            items.iter().filter(|v|v["workflowState"]==1 && valid_item_id(v["id"].as_str().unwrap_or("")))
                .max_by_key(|v|v["publishOn"].as_i64().or_else(||v["addedOn"].as_i64()).unwrap_or(0))
                .and_then(|v|v["id"].as_str()).ok_or_else(||Failure::permanent("No published source post was found among the latest 20 records. Configure a template ID."))?.to_string()
        } else {
            configured.into()
        };
        self.full_draft_post(collection, &id, session).await
    }
    pub async fn save_main_draft(
        &self,
        db: &Database,
        job: &mut Job,
        e: &Episode,
        settings: &Settings,
    ) -> Outcome<()> {
        let p = squarespace_plan::plan(e, settings, &derive(e, settings));
        if !p.blockers.is_empty() {
            return Err(Failure::permanent(p.blockers.join(" ")));
        }
        if !valid_item_id(&p.collection_id) {
            return Err(Failure::permanent(
                "Configure a valid Squarespace collection ID",
            ));
        }
        let _guard = self.operation.try_lock().map_err(|_| {
            Failure::waiting("Wait for the current Squarespace operation to finish.")
        })?;
        let mut session = self.saved().map_err(Failure::authentication)?;
        if !session.simultaneous_verified {
            return Err(Failure::authentication(
                "Connect Squarespace to verify browser/app access, then continue this operation.",
            ));
        }
        self.verify(&mut session)
            .await
            .map_err(Failure::authentication)?;
        self.persist(&session)?;
        let existing = e.remote.get("squarespace");
        if job.initiating && job.result.is_none() && existing.is_none() {
            return Err(Failure::uncertain("A duplicate request may already have succeeded. Inspect Squarespace before starting another draft."));
        }
        let (source, id) = if let Some(saved) = existing {
            if saved.episode_id != e.id
                || !valid_item_id(&saved.id)
                || !valid_item_id(&saved.identity)
                || saved.id == saved.identity
            {
                return Err(Failure::permanent("The saved draft does not have verified local ownership. Inspect it before updating."));
            }
            (saved.identity.clone(), saved.id.clone())
        } else if let Some(result) = job
            .result
            .as_ref()
            .filter(|r| r["duplicateId"].as_str().is_some())
        {
            (
                result["sourceId"]
                    .as_str()
                    .ok_or_else(|| "Saved source identity missing".to_string())?
                    .into(),
                result["duplicateId"]
                    .as_str()
                    .ok_or_else(|| "Saved duplicate identity missing".to_string())?
                    .into(),
            )
        } else {
            let source = self
                .source_post(&p.collection_id, &p.template_id, &mut session)
                .await?;
            let source_id = source["id"]
                .as_str()
                .ok_or_else(|| "Source ID missing".to_string())?
                .to_string();
            // Validate the source layout before making even a draft duplicate.
            let mut probe = source.clone();
            probe["workflowState"] = json!(4);
            probe["id"] = json!("000000000000000000000000");
            probe["body"]["layout"]["contentItemId"] = json!("000000000000000000000000");
            main_draft(probe, &source_id, &p)?;
            job.initiating = true;
            db.save_job(job)?;
            let copied = match self
                .draft_write(
                    reqwest::Method::POST,
                    &format!("/api/content/copy/item?sourceId={source_id}&copyWorkflowState=4"),
                    Some(&json!({})),
                    &mut session,
                )
                .await
            {
                Ok(value) => value,
                Err(error) => {
                    if !error.ambiguous {
                        job.initiating = false;
                        db.save_job(job)?;
                    }
                    return Err(error);
                }
            };
            let duplicate=copied.get("item").unwrap_or(&copied)["id"].as_str().filter(|id|valid_item_id(id) && *id!=source_id)
                .ok_or_else(||Failure::uncertain("The copy response did not identify a new draft. Inspect Squarespace; do not repeat creation."))?.to_string();
            job.result =
                Some(json!({"sourceId":source_id,"duplicateId":duplicate,"stage":"Duplicated"}));
            job.initiating = false;
            db.save_job(job)?;
            (source_id, duplicate)
        };
        if source == id || !valid_item_id(&source) || !valid_item_id(&id) {
            return Err(Failure::permanent(
                "Source and duplicate identities are invalid",
            ));
        }
        // Persist the returned duplicate immediately, including before image or save failures.
        db.update(&e.id, |latest| {
            if latest.remote.contains_key("squarespace") {
                return Ok(());
            }
            latest.remote.insert(
                "squarespace".into(),
                Resource {
                    id: id.clone(),
                    identity: source.clone(),
                    episode_id: e.id.clone(),
                    url: format!("{SITE}/config/pages/{}", p.collection_id),
                    object_name: p.slug.clone(),
                    ..Default::default()
                },
            );
            Ok(())
        })?;
        let mut post = self
            .full_draft_post(&p.collection_id, &id, &mut session)
            .await?;
        if !editable_destination(&post) {
            return Err(Failure::permanent("The destination is not a draft, future scheduled post, or published post. No content was changed."));
        }
        main_draft(post.clone(), &source, &p)?;
        if job.result.is_none() {
            job.result = Some(json!({"sourceId":source,"duplicateId":id}));
        }
        let image = e
            .media
            .get("thumbnail")
            .ok_or_else(|| "Select a thumbnail".to_string())?;
        let uploaded = job
            .result
            .as_ref()
            .is_some_and(|r| r["thumbnailIdentity"].as_str() == Some(&image.identity));
        if !uploaded {
            let bytes = tokio::fs::read(&image.path)
                .await
                .map_err(|_| Failure::permanent("Thumbnail file is unavailable"))?;
            if bytes.len() as u64 != image.size || bytes.is_empty() || bytes.len() > 2 * 1024 * 1024
            {
                return Err(Failure::permanent(
                    "Thumbnail changed or exceeds 2 MB. Select it again.",
                ));
            }
            let previous = post["coverImageUrl"].as_str().unwrap_or("").to_string();
            job.result.as_mut().unwrap()["previousCoverUrl"] = json!(previous);
            db.save_job(job)?;
            let crumb = session
                .crumb()
                .ok_or_else(|| "Squarespace CSRF token missing".to_string())?;
            let path = format!(
                "/api/content/blogs/{}/text-posts/{id}/main-image",
                p.collection_id
            );
            // This removes only the duplicate's old image association, not a media-library asset.
            let response=self.http.delete(format!("{}{path}",self.api)).query(&[("crumb",crumb.as_str()),("itemId",id.as_str())])
                .timeout(Duration::from_secs(30)).header("Cookie",session.header(&path)?).header("Origin",SITE).header("Referer",format!("{SITE}/config/pages"))
                .header("User-Agent",&session.user_agent).send().await.map_err(|_|Failure::uncertain("The draft image replacement was interrupted. Inspect the saved draft before retrying."))?;
            let image_missing = response.status() == reqwest::StatusCode::NOT_FOUND;
            if !image_missing {
                checked_write_status(response.status())?;
            }
            apply_cookies(&mut session, &response);
            self.persist(&session)?;
            if !image_missing && response.status() != reqwest::StatusCode::NO_CONTENT {
                let result:Value=response.json().await.map_err(|_|Failure::uncertain("The old-image removal response was unreadable. Inspect the duplicate before retrying."))?;
                if provider_rejected(&result) {
                    return Err(Failure::permanent("Squarespace rejected removal of the draft image association. Test the connection before retrying."));
                }
            }
            let mime = if image.name.to_ascii_lowercase().ends_with(".png") {
                "image/png"
            } else {
                "image/jpeg"
            };
            let form = reqwest::multipart::Form::new()
                .text("process", "true")
                .text("contentType", "image")
                .text("isWordpressXmlFile", "false")
                .text("recordType", "1")
                .text("collectionId", p.collection_id.clone())
                .text("replaceItemId", id.clone())
                .text("imageDestination", "content-item-main-image")
                .text("fileName", image.name.clone())
                .text("fileSize", image.size.to_string())
                .part(
                    "Filedata",
                    reqwest::multipart::Part::bytes(bytes)
                        .file_name(image.name.clone())
                        .mime_str(mime)
                        .map_err(|_| "Invalid thumbnail MIME type".to_string())?,
                );
            let response = self
                .http
                .post(format!("{}{path}", self.api))
                .query(&[(
                    "crumb",
                    session
                        .crumb()
                        .ok_or_else(|| "Squarespace CSRF token missing".to_string())?,
                )])
                .timeout(Duration::from_secs(60))
                .header("Cookie", session.header(&path)?)
                .header("Origin", SITE)
                .header("Referer", format!("{SITE}/config/pages"))
                .header("User-Agent", &session.user_agent)
                .multipart(form)
                .send()
                .await
                .map_err(|_| {
                    Failure::uncertain(
                        "Thumbnail upload may have succeeded. Inspect the draft before retrying.",
                    )
                })?;
            checked_write_status(response.status())?;
            apply_cookies(&mut session, &response);
            self.persist(&session)?;
            let result: Value = response.json().await.map_err(|_| {
                Failure::uncertain(
                    "The thumbnail response was unreadable. Inspect the duplicate before retrying.",
                )
            })?;
            if provider_rejected(&result) {
                return Err(Failure::permanent("Squarespace rejected the thumbnail upload. Test the connection and review the duplicate before retrying."));
            }
            job.result.as_mut().unwrap()["thumbnailIdentity"] = json!(image.identity);
            job.result.as_mut().unwrap()["stage"] = json!("Image uploaded");
            db.save_job(job)?;
        }
        let previous = job
            .result
            .as_ref()
            .and_then(|r| r["previousCoverUrl"].as_str())
            .unwrap_or("");
        let mut ready = false;
        for _ in 0..10 {
            post = self
                .full_draft_post(&p.collection_id, &id, &mut session)
                .await?;
            if thumbnail_ready(&post, previous) {
                ready = true;
                break;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        let cover = post["coverImageUrl"].as_str().unwrap_or("");
        let cover_host = url::Url::parse(cover)
            .ok()
            .and_then(|u| u.host_str().map(str::to_owned));
        db.record_sync(
            job,
            "thumbnail_readback",
            json!({
                "duplicateId":id,"ready":ready,"coverHost":cover_host,
                "coverChanged":cover != previous,"coverPresent":!cover.is_empty(),
                "mainImageIdPresent":post["mainImageId"].as_str().is_some_and(|v| !v.is_empty()),
                "responseFields":post.as_object().map(|o| o.keys().collect::<Vec<_>>()),
            }),
        );
        if !ready {
            return Err(Failure::waiting(format!("Squarespace draft {id}: thumbnail pending (host={}, changed={}, image ID present={}, optional). The existing duplicate will be reused. Export sync diagnostics in Settings if this persists.",
                cover_host.as_deref().unwrap_or("missing"), cover != previous,
                post["mainImageId"].as_str().is_some_and(|v| !v.is_empty()))));
        }
        if !editable_destination(&post) {
            return Err(Failure::permanent(
                "The destination is no longer editable. No save was attempted.",
            ));
        }
        let payload = main_draft(post, &source, &p)?;
        job.result.as_mut().unwrap()["stage"] = json!("Saving");
        db.save_job(job)?;
        self.draft_write(
            reqwest::Method::PUT,
            &format!("/api/content/blogs/{}/text-posts/{id}", p.collection_id),
            Some(&payload),
            &mut session,
        )
        .await?;
        let checked = self
            .full_draft_post(&p.collection_id, &id, &mut session)
            .await?;
        db.record_sync(job, "schedule_readback", json!({
            "duplicateId":id,"requestedPublishOn":payload["publishOn"],
            "savedPublishOn":checked["publishOn"],"requestedPublication":p.publish_at,
            "publicationTimezone":e.timezone,
            "workflowState":checked["workflowState"],
            "firstLayoutDifference":crate::integrations::readback::first_difference(&payload["body"]["layout"], &checked["body"]["layout"], "body.layout"),
            "differenceMillis":timestamp_millis(&checked["publishOn"]).zip(timestamp_millis(&payload["publishOn"])).map(|(a,b)|a-b),
        }));
        verify_draft_readback(&payload, &checked)?;
        db.update(&e.id, |latest| {
            let saved = latest
                .remote
                .get_mut("squarespace")
                .ok_or_else(|| "Saved draft reference missing".to_string())?;
            saved.verified = true;
            saved.published = checked["workflowState"] == 1;
            saved.object_name = p.slug.clone();
            Ok(())
        })?;
        let published = checked["workflowState"] == 1;
        job.result.as_mut().unwrap()["stage"] =
            json!(if published { "Updated" } else { "Scheduled" });
        job.result.as_mut().unwrap()["publishAt"] = if published {
            Value::Null
        } else {
            json!(p.publish_at)
        };
        db.save_job(job)?;
        Ok(())
    }
}
// Read the saved audio block itself; a successful PUT is not verification.
fn verify_audio_url(layout: &Value, expected: &str) -> Outcome<()> {
    fn links<'a>(value: &'a Value, found: &mut Vec<Option<&'a str>>) {
        match value {
            Value::Object(fields) => {
                if value["definitionName"] == "website.components.audio" {
                    found.push(value["value"]["audioAssetExternalUrl"].as_str());
                }
                for child in fields.values() {
                    links(child, found);
                }
            }
            Value::Array(items) => {
                for child in items {
                    links(child, found);
                }
            }
            _ => {}
        }
    }
    let mut found = vec![];
    links(layout, &mut found);
    if expected.is_empty() || found != vec![Some(expected)] {
        return Err(Failure::waiting("Squarespace has not confirmed the new audio URL. The original Backblaze audio is retained."));
    }
    Ok(())
}

// Match the successful browser recording, including its complete list projection.
fn source_list_path(collection: &str) -> String {
    format!("/api/content/blogs/{collection}/posts?limit=20&fields=addedOn,publishOn,body,author,title,urlId,fullUrl,likeCount,collectionId,id,coverImageUrl,recordType,contentType,commentCount,workflowState,recordTypeLabel,updatedOn")
}
fn authentication_rejected(value: &Value) -> bool {
    value["crumbFail"] == true || value["loginRequired"] == true || value["loginRequired"] == "true"
}
fn editable_destination(post: &Value) -> bool {
    post["workflowState"] == 1
        || post["workflowState"] == 4
        || (post["workflowState"] == 2
            && post["publishOn"]
                .as_i64()
                .is_some_and(|v| v > chrono::Utc::now().timestamp_millis()))
}
fn provider_rejected(value: &Value) -> bool {
    value["crumbFail"] == true
        || value["success"] == false
        || value
            .get("error")
            .is_some_and(|v| !v.is_null() && v != false)
}
fn checked_write_status(status: reqwest::StatusCode) -> Outcome<()> {
    if status.is_success() {
        return Ok(());
    }
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        return Err(Failure::authentication("Squarespace needs a fresh connection. Verify the connection and retry this saved operation."));
    }
    if status.is_server_error() {
        return Err(Failure::uncertain("Squarespace returned an uncertain draft-write response. Inspect the saved draft before retrying."));
    }
    Err(Failure::permanent(format!("Squarespace rejected the draft operation (HTTP {}). Test the connection and inspect the saved draft before retrying.",status.as_u16())))
}
fn thumbnail_ready(post: &Value, previous: &str) -> bool {
    let cover = post["coverImageUrl"].as_str().unwrap_or("");
    let trusted = ["squarespace-cdn.com", "static1.squarespace.com"]
        .iter()
        .any(|host| crate::integrations::trusted_url(cover, host).is_ok());
    // Live 7.0 text-post responses omit mainImageId even after image processing.
    // The persisted upload checkpoint plus a new trusted cover URL establishes readiness.
    trusted && !cover.is_empty() && cover != previous
}

fn timestamp_millis(value: &Value) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_str().and_then(|v| v.parse().ok()))
        .or_else(|| {
            value
                .as_f64()
                .filter(|v| v.is_finite() && v.fract() == 0. && v.abs() < 9_007_199_254_740_992.)
                .map(|v| v as i64)
        })
}
fn same_schedule(expected: &Value, actual: &Value) -> bool {
    timestamp_millis(expected)
        .zip(timestamp_millis(actual))
        .is_some_and(|(a, b)| a.div_euclid(1000) == b.div_euclid(1000))
}

fn verify_draft_readback(expected: &Value, actual: &Value) -> Outcome<()> {
    for field in [
        "id",
        "collectionId",
        "title",
        "urlId",
        "excerpt",
        "authorId",
        "coverImageUrl",
        "mainImageId",
    ] {
        if expected[field] != actual[field] {
            return Err(Failure::permanent(format!("Saved draft readback did not match {field}. Inspect the existing duplicate; it will not be created again.")));
        }
    }
    if !same_schedule(&expected["publishOn"], &actual["publishOn"]) {
        return Err(Failure::permanent(format!("Squarespace schedule mismatch: requested publishOn={}, saved publishOn={}. Use Check saved schedule to compare both times in the episode timezone. The existing duplicate is retained.",expected["publishOn"],actual["publishOn"])));
    }
    let expected_state = crate::integrations::readback::numeric_id(&expected["workflowState"]);
    if !matches!(expected_state, Some(1 | 2))
        || crate::integrations::readback::numeric_id(&actual["workflowState"]) != expected_state
    {
        return Err(Failure::permanent(format!("Squarespace post saved; publication state unconfirmed (expected {}, received {}). The existing post is retained.", expected["workflowState"], actual["workflowState"])));
    }
    let mut expected_layout = expected["body"]["layout"].clone();
    let mut actual_layout = actual["body"]["layout"].clone();
    // These two server-owned template references do not identify the saved post.
    // All top-level ownership fields and every content/layout field still match.
    for layout in [&mut expected_layout, &mut actual_layout] {
        if let Some(object) = layout.as_object_mut() {
            object.remove("collectionId");
            object.remove("contentItemId");
        }
    }
    if let Some(path) = crate::integrations::readback::first_difference(
        &expected_layout,
        &actual_layout,
        "body.layout",
    ) {
        return Err(Failure::permanent(format!("Squarespace post and schedule saved; content verification differs at {path}. Check remote status before retrying. The existing post is retained.")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn template_layout_references_are_not_post_ownership_but_content_still_matches() {
        let mut expected = fixture(true);
        expected["workflowState"] = json!(2);
        let mut actual = expected.clone();
        actual["body"]["layout"]["collectionId"] = json!("template-collection");
        actual["body"]["layout"]["contentItemId"] = json!("template-item");
        assert!(verify_draft_readback(&expected, &actual).is_ok());
        actual["collectionId"] = json!("wrong-collection");
        assert!(verify_draft_readback(&expected, &actual).is_err());
        actual["collectionId"] = expected["collectionId"].clone();
        actual["body"]["layout"]["rows"][0]["columns"][0]["blocks"][0]["value"]["html"] =
            json!("wrong embed");
        assert!(verify_draft_readback(&expected, &actual).is_err());
    }
    #[test]
    fn schedule_readback_normalizes_json_numbers_and_ignores_only_subsecond_differences() {
        let wanted = json!(1798812000000i64);
        for actual in [
            json!(1798812000000.0),
            json!("1798812000000"),
            json!(1798812000901i64),
        ] {
            assert!(same_schedule(&wanted, &actual));
        }
        for actual in [
            json!(1798812001000i64),
            json!(1798837200000i64),
            json!(null),
            json!("invalid"),
        ] {
            assert!(!same_schedule(&wanted, &actual));
        }
    }

    #[tokio::test]
    async fn cleanup_reads_live_saved_audio_link() {
        let (_dir, _db, mut e, settings, _job, mut adapter) = setup();
        e.remote.insert(
            "squarespace".into(),
            Resource {
                id: DUPLICATE.into(),
                ..Default::default()
            },
        );
        let mut post = fixture(false);
        post["body"]["layout"] = json!({"rows":[{"definitionName":"website.components.audio","value":{"audioAssetExternalUrl":e.remote["audio"].url}}]});
        let (url, server) = server(vec![
            step("GET", POST, post.clone()),
            step("GET", POST, post),
        ])
        .await;
        adapter.api = url;
        adapter.verify_audio_link(&e, &settings).await.unwrap();
        e.remote
            .get_mut("audio")
            .unwrap()
            .url
            .push_str("?renamed-again");
        assert!(adapter.verify_audio_link(&e, &settings).await.is_err());
        assert_eq!(server.await.unwrap().len(), 2);
    }

    #[test]
    fn cleanup_requires_exactly_one_saved_audio_link_matching_replacement() {
        let block = json!({"definitionName":"website.components.audio","value":{"audioAssetExternalUrl":"https://new/audio.mp3"}});
        assert!(verify_audio_url(&json!([block.clone()]), "https://new/audio.mp3").is_ok());
        assert!(verify_audio_url(&block, "https://old/audio.mp3").is_err());
        assert!(verify_audio_url(&Value::Null, "https://new/audio.mp3").is_err());
        assert!(verify_audio_url(&json!([block.clone(), block]), "https://new/audio.mp3").is_err());
    }

    #[tokio::test]
    async fn schedule_inspection_reads_existing_post_and_displays_selected_timezone_without_writes()
    {
        let (_dir, _db, mut e, settings, _job, mut adapter) = setup();
        e.timezone = "America/New_York".into();
        e.publish_at = Some("2027-01-01T14:00:00Z".into());
        e.remote.insert(
            "squarespace".into(),
            Resource {
                id: DUPLICATE.into(),
                ..Default::default()
            },
        );
        let mut saved = fixture(true);
        saved["publishOn"] = json!(1798812000901i64);
        let (api, server) = server(vec![step(
            "GET",
            &format!("/api/content/blogs/{COLLECTION}/text-posts/{DUPLICATE}"),
            saved,
        )])
        .await;
        adapter.api = api;
        let message = adapter.inspect_schedule(&e, &settings).await.unwrap();
        assert!(message.contains("2027-01-01 09:00:00 AM EST"));
        assert!(message.contains("Difference: 0.901 seconds"));
        let requests = server.await.unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].0, "GET");
    }

    #[test]
    fn thumbnail_check_accepts_both_image_hosts_but_requires_a_new_image() {
        for host in ["images.squarespace-cdn.com", "static1.squarespace.com"] {
            let cover = format!("https://{host}/content/new.jpg");
            let post = json!({"coverImageUrl":cover,"mainImageId":"image-id"});
            assert!(thumbnail_ready(
                &post,
                "https://images.squarespace-cdn.com/old.jpg"
            ));
            assert!(!thumbnail_ready(&post, &cover));
        }
        assert!(!thumbnail_ready(
            &json!({"coverImageUrl":"https://static1.squarespace.com.evil.test/new.jpg","mainImageId":"image-id"}),
            "old"
        ));
        assert!(thumbnail_ready(
            &json!({"coverImageUrl":"https://static1.squarespace.com/new.jpg"}),
            "old"
        ));
    }
    use crate::{
        auth::CredentialStore,
        domain::{Episode, Media},
        jobs::Job,
    };
    use std::{collections::BTreeMap, sync::Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    const COLLECTION: &str = "111111111111111111111111";
    const SOURCE: &str = "222222222222222222222222";
    const DUPLICATE: &str = "333333333333333333333333";
    const POST: &str =
        "/api/content/blogs/111111111111111111111111/text-posts/333333333333333333333333";
    #[derive(Default)]
    struct MemoryStore(Mutex<BTreeMap<String, String>>);
    impl CredentialStore for MemoryStore {
        fn read(&self, n: &str) -> Result<Option<String>> {
            Ok(self.0.lock().unwrap().get(n).cloned())
        }
        fn write(&self, n: &str, v: &str) -> Result<()> {
            self.0.lock().unwrap().insert(n.into(), v.into());
            Ok(())
        }
    }
    fn fixture(new_image: bool) -> Value {
        let mut v: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/squarespace-main-draft.json"
        ))
        .unwrap();
        if new_image {
            v.as_object_mut().unwrap().remove("mainImageId");
            v["coverImageUrl"] =
                json!("https://images.squarespace-cdn.com/content/fixture/new.png");
        }
        v
    }
    fn setup() -> (
        tempfile::TempDir,
        Database,
        Episode,
        Settings,
        Job,
        Squarespace,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().join("fixture.sqlite")).unwrap();
        let mut settings = Settings::default();
        let config = settings.series.get_mut("main").unwrap();
        config.collection_id = COLLECTION.into();
        config.template_id = SOURCE.into();
        let mut e = Episode::new("main", Some(360), "UTC").unwrap();
        e.title = "New fixture".into();
        e.publish_at = Some("2099-12-29T14:00:00Z".into());
        e.sponsorship = "Sponsor fixture".into();
        e.media.insert(
            "audio".into(),
            Media {
                identity: "audio-current".into(),
                ..Default::default()
            },
        );
        let image = dir.path().join("fixture.png");
        std::fs::write(&image, b"fixture-image-bytes").unwrap();
        e.media.insert(
            "thumbnail".into(),
            Media {
                path: image.to_string_lossy().into(),
                name: "fixture.png".into(),
                size: 19,
                identity: "image-current".into(),
                ..Default::default()
            },
        );
        e.remote.insert(
            "audio".into(),
            Resource {
                object_name: derive(&e, &settings).object_name,
                url: "https://media.example.invalid/new.mp3".into(),
                identity: "audio-current".into(),
                bytes: 1234567,
                verified: true,
                ..Default::default()
            },
        );
        e.remote.insert(
            "youtube".into(),
            Resource {
                id: "bbbbbbbbbbb".into(),
                verified: true,
                ..Default::default()
            },
        );
        db.insert(&e).unwrap();
        db.authorize_squarespace_draft(&e.id, &settings).unwrap();
        let job = db.claim().unwrap().unwrap();
        let adapter = Squarespace::new(
            Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap(),
            Arc::new(MemoryStore::default()),
        );
        adapter
            .persist(&Session {
                site: SITE.into(),
                cookies: vec![
                    SiteCookie {
                        name: "member-session".into(),
                        value: "fixture-member".into(),
                        domain: HOST.into(),
                        path: "/".into(),
                        secure: true,
                        http_only: true,
                        expires: -1.,
                        partition_key: None,
                    },
                    SiteCookie {
                        name: "crumb".into(),
                        value: "fixture-crumb".into(),
                        domain: HOST.into(),
                        path: "/".into(),
                        secure: true,
                        http_only: false,
                        expires: -1.,
                        partition_key: None,
                    },
                ],
                user_agent: "FixtureChrome".into(),
                captured_at: Utc::now().to_rfc3339(),
                simultaneous_verified: true,
            })
            .unwrap();
        (dir, db, e, settings, job, adapter)
    }
    struct Step {
        method: &'static str,
        path: String,
        status: u16,
        body: Value,
    }
    fn step(method: &'static str, path: &str, body: Value) -> Step {
        Step {
            method,
            path: path.into(),
            status: 200,
            body,
        }
    }
    fn collection() -> Step {
        step(
            "GET",
            COLLECTIONS,
            json!({"collections":[{"id":COLLECTION}]}),
        )
    }
    fn initial(save_status: u16) -> Vec<Step> {
        let mut source = fixture(false);
        source["id"] = json!(SOURCE);
        source["body"]["layout"]["contentItemId"] = json!(SOURCE);
        source["workflowState"] = json!(1);
        let mut save = step("PUT", POST, Value::Null);
        save.status = save_status;
        vec![
            collection(),
            step(
                "GET",
                &format!("/api/content/blogs/{COLLECTION}/text-posts/{SOURCE}"),
                source,
            ),
            step(
                "POST",
                &format!("/api/content/copy/item?sourceId={SOURCE}&copyWorkflowState=4"),
                json!({"id":DUPLICATE}),
            ),
            step("GET", POST, fixture(false)),
            step(
                "DELETE",
                &format!("{POST}/main-image?crumb=fixture-crumb&itemId={DUPLICATE}"),
                json!({"status":"ok"}),
            ),
            step(
                "POST",
                &format!("{POST}/main-image?crumb=fixture-crumb"),
                json!({"status":"ok"}),
            ),
            step("GET", POST, fixture(true)),
            save,
        ]
    }
    async fn server(steps: Vec<Step>) -> (String, tokio::task::JoinHandle<Vec<(String, String)>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api = format!("http://{}", listener.local_addr().unwrap());
        let handle = tokio::spawn(async move {
            let mut requests = vec![];
            let mut saved = Value::Null;
            for step in steps {
                let (mut socket, _) =
                    tokio::time::timeout(Duration::from_secs(5), listener.accept())
                        .await
                        .unwrap()
                        .unwrap();
                let mut bytes = vec![];
                let mut buffer = [0; 8192];
                let end = loop {
                    let n = socket.read(&mut buffer).await.unwrap();
                    assert!(n > 0);
                    bytes.extend_from_slice(&buffer[..n]);
                    if let Some(end) = bytes.windows(4).position(|v| v == b"\r\n\r\n") {
                        break end + 4;
                    }
                };
                let header = String::from_utf8_lossy(&bytes[..end]).to_string();
                assert!(header.starts_with(&format!("{} {} HTTP/1.1", step.method, step.path)));
                let length = header
                    .lines()
                    .find_map(|line| {
                        line.to_lowercase()
                            .strip_prefix("content-length:")
                            .map(str::trim)
                            .and_then(|s| s.parse::<usize>().ok())
                    })
                    .unwrap_or(0);
                while bytes.len() < end + length {
                    let n = socket.read(&mut buffer).await.unwrap();
                    assert!(n > 0);
                    bytes.extend_from_slice(&buffer[..n]);
                }
                let body = String::from_utf8_lossy(&bytes[end..]).to_string();
                if step.method == "PUT" {
                    saved = serde_json::from_str(&body).unwrap();
                    assert_eq!(
                        saved["workflowState"],
                        if step.body["workflowState"] == 1 {
                            1
                        } else {
                            2
                        }
                    );
                    if step.body["workflowState"] == 1 {
                        assert_eq!(saved["publishOn"], step.body["publishOn"]);
                        assert_eq!(saved["title"], "Updated title (Ep. 360)");
                        assert!(saved.to_string().contains("renamed.mp3"));
                        assert!(saved.to_string().contains("Updated sponsor"));
                    }
                    assert_eq!(saved["coverImageUrl"], fixture(true)["coverImageUrl"]);
                }
                if step.method == "POST" && step.path.contains("main-image") {
                    assert!(body.contains("name=\"Filedata\""));
                    assert!(body.contains("fixture-image-bytes"));
                }
                let response = if step.body.is_null() && step.status == 200 {
                    saved.clone()
                } else {
                    step.body
                };
                let text = response.to_string();
                socket.write_all(format!("HTTP/1.1 {} Test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",step.status,text.len()).as_bytes()).await.unwrap();
                requests.push((step.method.into(), step.path));
            }
            requests
        });
        (api, handle)
    }
    #[tokio::test]
    async fn source_discovery_uses_recorded_projection_and_reads_only_latest_published_post() {
        let (_dir, _db, _e, _settings, _job, mut adapter) = setup();
        let mut source = fixture(false);
        source["id"] = json!(SOURCE);
        source["body"]["layout"]["contentItemId"] = json!(SOURCE);
        source["workflowState"] = json!(1);
        let path = source_list_path(COLLECTION);
        assert!(path.ends_with("workflowState,recordTypeLabel,updatedOn"));
        let (api, server) = server(vec![
            step(
                "GET",
                &path,
                json!({"items":[
                    {"id":DUPLICATE,"workflowState":4,"publishOn":9999},
                    {"id":SOURCE,"workflowState":1,"publishOn":1000}
                ]}),
            ),
            step(
                "GET",
                &format!("/api/content/blogs/{COLLECTION}/text-posts/{SOURCE}"),
                source,
            ),
        ])
        .await;
        adapter.api = api;
        let mut session = adapter.saved().unwrap();
        let found = adapter
            .source_post(COLLECTION, "", &mut session)
            .await
            .unwrap();
        assert_eq!(found["id"], SOURCE);
        let requests = server.await.unwrap();
        assert_eq!(requests.len(), 2);
        assert!(requests.iter().all(|(header, _)| header == "GET"));
    }
    #[tokio::test]
    async fn read_failures_report_status_and_route_without_secrets_and_classify_retries() {
        for (status, body, authentication, retryable) in [
            (400, json!({"error":"secret-provider-body"}), false, false),
            (404, json!({}), false, false),
            (429, json!({}), false, true),
            (503, json!({}), false, true),
            (401, json!({}), true, false),
            (403, json!({}), true, false),
            (200, json!({"loginRequired":"true"}), true, false),
            (200, json!({"crumbFail":true}), true, false),
        ] {
            let (_dir, _db, _e, _settings, _job, mut adapter) = setup();
            let path = "/api/content/missing?crumb=secret-query";
            let mut reply = step("GET", path, body);
            reply.status = status;
            let (api, server) = server(vec![reply]).await;
            adapter.api = api;
            let error = adapter
                .draft_read(path, &mut adapter.saved().unwrap())
                .await
                .unwrap_err();
            assert_eq!(error.authentication, authentication);
            assert_eq!(error.retryable, retryable);
            assert!(error.message.contains(&format!("HTTP {status}")));
            assert!(error.message.contains("/api/content/missing"));
            assert!(!error.message.contains("secret-query"));
            assert!(!error.message.contains("secret-provider-body"));
            assert!(!error.message.contains("fixture-crumb"));
            server.await.unwrap();
        }
    }
    #[tokio::test]
    async fn published_post_updates_in_place_without_rescheduling_or_copying() {
        let (_dir, db, mut e, settings, mut job, mut adapter) = setup();
        e.title = "Updated title".into();
        e.sponsorship = "Updated sponsor".into();
        e.publish_at = Some("2020-01-01T00:00:00Z".into());
        let object_name = derive(&e, &settings).object_name;
        let audio = e.remote.get_mut("audio").unwrap();
        audio.object_name = object_name;
        audio.url = "https://media.example.invalid/renamed.mp3".into();
        e.remote.insert(
            "squarespace".into(),
            Resource {
                id: DUPLICATE.into(),
                identity: SOURCE.into(),
                episode_id: e.id.clone(),
                verified: true,
                ..Default::default()
            },
        );
        db.update(&e.id, |latest| {
            *latest = e.clone();
            Ok(())
        })
        .unwrap();
        let mut before = fixture(false);
        before["workflowState"] = json!(1);
        before["publishOn"] = json!(1577836800000i64);
        let mut with_image = fixture(true);
        with_image["workflowState"] = before["workflowState"].clone();
        with_image["publishOn"] = before["publishOn"].clone();
        let mut steps = initial(200);
        steps.drain(1..3);
        steps[1].body = before;
        steps[4].body = with_image.clone();
        steps[5].body = with_image;
        steps.push(step("GET", POST, Value::Null));
        let (url, server) = server(steps).await;
        adapter.api = url;
        adapter
            .save_main_draft(&db, &mut job, &e, &settings)
            .await
            .unwrap();
        assert!(db.get(&e.id).unwrap().remote["squarespace"].published);
        assert_eq!(job.result.as_ref().unwrap()["stage"], "Updated");
        assert!(job.result.as_ref().unwrap()["publishAt"].is_null());
        assert!(!server
            .await
            .unwrap()
            .iter()
            .any(|(_, path)| path.contains("copy/item")));
    }
    #[tokio::test]
    async fn duplicates_once_replaces_image_and_verifies_saved_draft() {
        let (_dir, db, e, s, mut job, mut a) = setup();
        let mut steps = initial(200);
        steps.push(step("GET", POST, Value::Null));
        let (url, server) = server(steps).await;
        a.api = url;
        a.save_main_draft(&db, &mut job, &e, &s).await.unwrap();
        let saved = db.get(&e.id).unwrap();
        assert_eq!(saved.remote["squarespace"].id, DUPLICATE);
        assert!(saved.remote["squarespace"].verified);

        assert!(!saved.remote["squarespace"].published);
        assert_eq!(job.result.as_ref().unwrap()["stage"], "Scheduled");
        let requests = server.await.unwrap();
        assert_eq!(
            requests
                .iter()
                .filter(|(_, p)| p.contains("copy/item"))
                .count(),
            1
        );
        assert!(!requests.iter().any(|(_, p)| p.contains("publish")));
    }
    #[tokio::test]
    async fn failed_save_reuses_duplicate_and_uploaded_image() {
        let (_dir, db, e, s, mut job, mut a) = setup();
        let mut steps = initial(400);
        steps.extend([
            collection(),
            step("GET", POST, fixture(true)),
            step("GET", POST, fixture(true)),
            step("PUT", POST, Value::Null),
            step("GET", POST, Value::Null),
        ]);
        let (url, server) = server(steps).await;
        a.api = url;
        assert!(a.save_main_draft(&db, &mut job, &e, &s).await.is_err());
        let latest = db.get(&e.id).unwrap();
        a.save_main_draft(&db, &mut job, &latest, &s).await.unwrap();
        let requests = server.await.unwrap();
        assert_eq!(
            requests
                .iter()
                .filter(|(_, p)| p.contains("copy/item"))
                .count(),
            1
        );
        assert_eq!(
            requests
                .iter()
                .filter(|(m, p)| m == "POST" && p.contains("main-image"))
                .count(),
            1
        );
    }
    #[tokio::test]
    async fn ambiguous_duplicate_cannot_be_repeated_and_double_click_is_rejected() {
        let (_dir, db, e, s, mut job, mut a) = setup();
        assert!(db.authorize_squarespace_draft(&e.id, &s).is_err());
        let mut steps = initial(200);
        steps.truncate(3);
        steps[2].body = json!({"unexpected":"response"});
        steps.push(collection());
        let (url, server) = server(steps).await;
        a.api = url;
        assert!(
            a.save_main_draft(&db, &mut job, &e, &s)
                .await
                .unwrap_err()
                .ambiguous
        );
        assert!(job.initiating);
        assert!(
            a.save_main_draft(&db, &mut job, &e, &s)
                .await
                .unwrap_err()
                .ambiguous
        );
        assert_eq!(
            server
                .await
                .unwrap()
                .iter()
                .filter(|(_, p)| p.contains("copy/item"))
                .count(),
            1
        );
        db.recover().unwrap();
        assert!(db.claim().unwrap().is_none());
    }
    #[tokio::test]
    async fn already_removed_image_can_be_replaced_and_json_upload_errors_are_rejected() {
        let (_dir, db, e, s, mut job, mut a) = setup();
        let mut steps = initial(200);
        steps[4].status = 404;
        steps.push(step("GET", POST, Value::Null));
        let (url, server) = server(steps).await;
        a.api = url;
        a.save_main_draft(&db, &mut job, &e, &s).await.unwrap();
        server.await.unwrap();
        let (_dir, db, e, s, mut job, mut a) = setup();
        let mut steps = initial(200);
        steps.truncate(6);
        steps[5].body = json!({"crumbFail":true});
        let (url, server) = self::server(steps).await;
        a.api = url;
        let error = a.save_main_draft(&db, &mut job, &e, &s).await.unwrap_err();
        assert!(error.message.contains("thumbnail upload"));
        assert_eq!(db.get(&e.id).unwrap().remote["squarespace"].id, DUPLICATE);
        server.await.unwrap();
    }
    #[test]
    fn drafts_future_scheduled_and_published_destinations_are_editable() {
        assert!(editable_destination(&json!({"workflowState":4})));
        assert!(editable_destination(
            &json!({"workflowState":2,"publishOn":4102444800000i64})
        ));
        assert!(!editable_destination(
            &json!({"workflowState":2,"publishOn":1})
        ));
        assert!(editable_destination(&json!({"workflowState":1})));
    }
    #[test]
    fn readback_rejects_wrong_thumbnail_or_published_state() {
        let wanted = fixture(true);
        let mut actual = wanted.clone();
        actual["workflowState"] = json!(1);
        assert!(verify_draft_readback(&wanted, &actual).is_err());
        let mut actual = wanted.clone();
        actual["publishOn"] = json!(1);
        assert!(verify_draft_readback(&wanted, &actual).is_err());
        let mut actual = wanted.clone();
        actual["coverImageUrl"] = json!("old");
        assert!(verify_draft_readback(&wanted, &actual).is_err());
    }
}
