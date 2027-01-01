mod auth;
mod credential_slots;
mod diagnostics;
mod domain;
mod integrations;
mod jobs;
mod local_media;
mod review_resume;
mod shorts;
mod storage;
mod sync;
mod torah_topics;
mod vault;
use domain::*;
use serde_json::Value;
use std::{collections::HashSet, sync::Arc};
use storage::Database;
use tauri::{Emitter, Manager, State};
use tauri_plugin_dialog::DialogExt;
pub struct AppState {
    db: Database,
    http: reqwest::Client,
    handle: tauri::AppHandle,
    shorts_wake: tokio::sync::Notify,
    shorts_polling: std::sync::atomic::AtomicBool,
    shorts_badge_count: std::sync::atomic::AtomicI64,
    google_lock: tokio::sync::Mutex<()>,
    torah: integrations::torah_anytime::TorahAnytime,
    squarespace: integrations::squarespace::Squarespace,
    cancelled: tokio::sync::Mutex<HashSet<String>>,
}
#[tauri::command]
fn list_episodes(state: State<'_, Arc<AppState>>) -> Result<Vec<EpisodeView>> {
    let s = state.db.settings()?;
    Ok(state.db.list()?.into_iter().map(|e| view(e, &s)).collect())
}
#[tauri::command]
async fn episode_duration(state: State<'_, Arc<AppState>>, id: String) -> Result<Option<f64>> {
    let episode = state.db.get(&id)?;
    for kind in ["audio", "video"] {
        if let Some(media) = episode.media.get(kind) {
            if let Ok(seconds) =
                local_media::media_duration(std::path::Path::new(&media.path)).await
            {
                return Ok(Some(seconds));
            }
        }
    }
    Ok(None)
}
#[tauri::command]
async fn thumbnail_preview(state: State<'_, Arc<AppState>>, id: String) -> Result<String> {
    use base64::Engine;
    let episode = state.db.get(&id)?;
    let media = episode
        .media
        .get("thumbnail")
        .ok_or("No thumbnail selected")?;
    let mut file = tokio::fs::File::open(&media.path)
        .await
        .map_err(|_| "Cannot open thumbnail")?;
    // Bound the read even if the selected file has changed since it was saved.
    use tokio::io::AsyncReadExt;
    let mut bytes = Vec::new();
    (&mut file)
        .take(2 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(|_| "Cannot read thumbnail")?;
    if bytes.len() > 2 * 1024 * 1024 {
        return Err("Thumbnail exceeds 2 MB".into());
    }
    let mime = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        "image/jpeg"
    } else {
        return Err("Thumbnail must be a JPG or PNG image".into());
    };
    Ok(format!(
        "data:{mime};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    ))
}
#[tauri::command]
async fn check_remote_status(
    state: State<'_, Arc<AppState>>,
    id: String,
    operation: String,
) -> Result<String> {
    let e = state.db.get(&id)?;
    let job = state.db.latest_job(&id, &operation)?;
    if job.state == "Running" {
        return Err("Wait for the current operation to finish before checking.".into());
    }
    let result = match operation.as_str() {
        "youtubeMetadata" => integrations::google::check_metadata(&state, &e, &job).await,
        "squarespace" => {
            state
                .squarespace
                .check_saved_post(&e, &state.db.settings()?, &state.db, &job)
                .await
        }
        "torahSubmit" => {
            let message =
                integrations::torah_workflow::inspect_submission(&state.torah, &state.db, &job, &e)
                    .await
                    .map_err(|error| error.message)?;
            state.db.update(&id, |latest| {
                if latest.revision != e.revision {
                    return Err("Episode changed during the check. Check again.".into());
                }
                let op = latest.operations.entry(operation.clone()).or_default();
                // A saved lecture and schedule do not prove /publish was accepted.
                if latest.submitted.is_none() {
                    op.status = "Lecture saved".into();
                    op.message = message.clone();
                }
                Ok(())
            })?;
            let _ = state.handle.emit("episode-changed", &id);
            return Ok(message);
        }
        _ => return Err("This operation does not support a remote status check.".into()),
    };
    state.db.record_sync(&job, "remote_status_checked", serde_json::json!({"readOnly":true,"matched":result.is_ok(),"message":result.as_ref().err().map(|error|&error.message)}));
    result.map_err(|error| error.message)?;
    state.db.update(&id, |latest| {
        if latest.revision != e.revision {
            return Err("Episode changed during the check. Check again.".into());
        }
        let op = latest.operations.entry(operation.clone()).or_default();
        op.status = if e.publish_at.is_some() {
            "Scheduled"
        } else {
            "Synchronized"
        }
        .into();
        op.message = "Saved remote details confirmed by a read-only check.".into();
        op.confirmed_publication = e.publish_at.clone();
        op.last_success = Some(chrono::Utc::now().to_rfc3339());
        if operation == "squarespace" {
            if let Some(remote) = latest.remote.get_mut("squarespace") {
                remote.verified = true;
            }
        }
        Ok(())
    })?;
    let _ = state.handle.emit("episode-changed", &id);
    Ok("Saved remote details confirmed. This check made no remote changes.".into())
}
#[tauri::command]
async fn remove_episode_local(state: State<'_, Arc<AppState>>, id: String) -> Result<()> {
    let episode = state.db.begin_removal(&id)?;
    integrations::google::cleanup_for_removal(&state, &episode)
        .await
        .map_err(|error| error.message)?;
    tokio::task::spawn_blocking(move || local_media::trash_episode_media(&episode))
        .await
        .map_err(|_| "Local file cleanup was interrupted. Retry removal.".to_string())??;
    state.db.remove_local(&id)?;
    let _ = state.handle.emit("episode-changed", &id);
    Ok(())
}
#[tauri::command]
fn get_settings(state: State<'_, Arc<AppState>>) -> Result<Settings> {
    state.db.settings()
}
#[tauri::command]
fn save_settings(state: State<'_, Arc<AppState>>, settings: Settings) -> Result<()> {
    state.db.save_settings(&settings)
}
#[tauri::command]
fn create_episode(state: State<'_, Arc<AppState>>, series: String) -> Result<EpisodeView> {
    let s = state.db.settings()?;
    let number = if series == "main" {
        Some(
            state
                .db
                .list()?
                .iter()
                .filter(|e| e.series == "main")
                .filter_map(|e| e.number)
                .max()
                .unwrap_or(0)
                + 1,
        )
    } else {
        None
    };
    let e = Episode::new(&series, number, &s.timezone)?;
    state.db.insert(&e)?;
    Ok(view(e, &s))
}
#[tauri::command]
fn update_episode(
    state: State<'_, Arc<AppState>>,
    id: String,
    patch: Value,
) -> Result<EpisodeView> {
    let settings = state.db.settings()?;
    state.db.update(&id, |e| {
        let mut raw = serde_json::to_value(&*e).map_err(|_| "Invalid episode")?;
        let fields = patch.as_object().ok_or("Episode patch must be an object")?;
        for (key, value) in fields {
            if ![
                "title",
                "number",
                "parsha",
                "year",
                "date",
                "time",
                "timezone",
                "sponsorship",
                "showNotes",
                "torahCategory",
                "torahSubcategory",
                "descriptionOverride",
                "slugOverride",
            ]
            .contains(&key.as_str())
            {
                return Err("Unsupported editable field".into());
            }
            raw[key] = value.clone();
        }
        if fields.contains_key("torahCategory") && !fields.contains_key("torahSubcategory") {
            raw["torahSubcategory"] = Value::Null;
        }
        let mut updated: Episode =
            serde_json::from_value(raw).map_err(|_| "Invalid episode field value")?;
        if let Some(topic) = updated.torah_category {
            torah_topics::validate(topic, updated.torah_subcategory)?;
        } else if updated.torah_subcategory.is_some() {
            return Err("Choose a topic before selecting a subtopic.".into());
        }
        if updated.number == Some(0) {
            return Err("Episode numbers must be positive".into());
        }
        if updated.timezone.parse::<chrono_tz::Tz>().is_err() {
            return Err("Unknown timezone".into());
        }
        updated.publish_at =
            publication(&updated.date, &updated.time, &updated.timezone).unwrap_or(None);
        updated.recorded_date = updated.date.clone();
        updated.recorded_time = updated.time.clone();
        updated.updated_at = chrono::Utc::now().to_rfc3339();
        updated.revision += 1;
        *e = updated;
        Ok(view(e.clone(), &settings))
    })
}
#[tauri::command]
async fn select_media(
    state: State<'_, Arc<AppState>>,
    id: String,
    kind: String,
    path: Option<String>,
) -> Result<Option<EpisodeView>> {
    if !["audio", "video", "thumbnail"].contains(&kind.as_str()) {
        return Err("Unknown media kind".into());
    }
    let path = if let Some(path) = path {
        std::path::PathBuf::from(path)
    } else {
        let app = state.handle.clone();
        let chosen_kind = kind.clone();
        let path = tauri::async_runtime::spawn_blocking(move || {
            let picker = app.dialog().file();
            let picker = match chosen_kind.as_str() {
                "audio" => picker.add_filter("MP3 audio", &["mp3"]),
                "thumbnail" => picker.add_filter("Thumbnail", &["jpg", "jpeg", "png"]),
                _ => picker.add_filter("Video", &["mp4", "mov", "m4v", "mkv"]),
            };
            picker.blocking_pick_file()
        })
        .await
        .map_err(|_| "File picker failed")?;
        let Some(path) = path else { return Ok(None) };
        path.into_path().map_err(|_| "Select a local file")?
    };
    let path = tokio::fs::canonicalize(path)
        .await
        .map_err(|_| "Cannot resolve selected file")?;
    let extension = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let allowed = match kind.as_str() {
        "audio" => ["mp3"].contains(&extension.as_str()),
        "thumbnail" => ["jpg", "jpeg", "png"].contains(&extension.as_str()),
        _ => ["mp4", "mov", "m4v", "mkv"].contains(&extension.as_str()),
    };
    if !allowed {
        return Err(
            "Choose an MP3 for audio, JPG/PNG for thumbnails, or MP4/MOV/M4V/MKV for video".into(),
        );
    }
    let mut metadata = tokio::fs::metadata(&path)
        .await
        .map_err(|_| "Cannot read selected file")?;
    if !metadata.is_file() || metadata.len() == 0 {
        return Err("Select a non-empty media file".into());
    }
    let path = if kind == "thumbnail" && metadata.len() > 2 * 1024 * 1024 {
        let directory = state
            .handle
            .path()
            .app_data_dir()
            .map_err(|_| "Cannot locate thumbnail storage")?
            .join("thumbnails");
        let converted = local_media::convert_thumbnail(&path, &directory).await?;
        metadata = tokio::fs::metadata(&converted)
            .await
            .map_err(|_| "Cannot read converted thumbnail")?;
        converted
    } else {
        path
    };
    let modified = metadata
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or_default();
    let name = path
        .file_name()
        .ok_or("Invalid filename")?
        .to_string_lossy()
        .to_string();
    let identity = fingerprint(&(path.to_string_lossy(), metadata.len(), modified));
    let media = Media {
        name,
        size: metadata.len(),
        identity,
        modified,
        kind: kind.clone(),
        path: path.to_string_lossy().to_string(),
    };
    let settings = state.db.settings()?;
    state.db.select_media(&id, &kind, media)?;
    let result = view(state.db.get(&id)?, &settings);
    let _ = state.handle.emit("episode-changed", &id);
    Ok(Some(result))
}
#[tauri::command]
fn credential_storage_status() -> Result<auth::Status> {
    auth::status()
}
#[tauri::command]
async fn create_credential_vault(password: String) -> Result<()> {
    let password = zeroize::Zeroizing::new(password);
    tauri::async_runtime::spawn_blocking(move || auth::create_file(&password))
        .await
        .map_err(|_| "Vault creation failed")?
}
#[tauri::command]
async fn unlock_credential_vault(password: String) -> Result<()> {
    let password = zeroize::Zeroizing::new(password);
    tauri::async_runtime::spawn_blocking(move || auth::unlock(&password))
        .await
        .map_err(|_| "Vault unlock failed")?
}
#[tauri::command]
fn lock_credential_vault(state: State<'_, Arc<AppState>>) -> Result<()> {
    // Keep the queue mutex until locking completes so a job cannot start between checks.
    let c = state.db.0.lock().map_err(|_| "Database lock failed")?;
    let running: bool = c
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM jobs WHERE state='Running')",
            [],
            |r| r.get(0),
        )
        .map_err(|_| "Cannot check running work")?;
    if running {
        return Err("Wait for active background work to finish before locking credentials.".into());
    }
    auth::lock()
}
#[tauri::command]
fn credential_status() -> Vec<String> {
    auth::configured()
}
#[tauri::command]
async fn save_credential(
    state: State<'_, Arc<AppState>>,
    name: String,
    value: String,
) -> Result<()> {
    if name.starts_with("squarespace-") {
        state.squarespace.save_credential(&name, &value).await?;
        let mut settings = state.db.settings()?;
        settings.accounts.remove("squarespace");
        state.db.save_settings(&settings)?;
        return Ok(());
    }
    if name.starts_with("torah-") {
        return state.torah.save_credential(&name, &value).await;
    }
    tauri::async_runtime::spawn_blocking(move || auth::set(&name, &value))
        .await
        .map_err(|_| "Credential operation failed")?
}
#[tauri::command]
async fn connect_google(state: State<'_, Arc<AppState>>, account: String) -> Result<String> {
    let result = integrations::google::connect(&state, &account).await?;
    let name = integrations::google::test(&state, &account)
        .await
        .map_err(|e| e.message)?;
    let mut settings = state.db.settings()?;
    settings.accounts.insert(account, name.clone());
    state.db.save_settings(&settings)?;
    Ok(format!("{result}: {name}"))
}
#[tauri::command]
async fn test_connection(state: State<'_, Arc<AppState>>, platform: String) -> Result<String> {
    match platform.as_str() {
        "squarespace" => {
            let result = state.squarespace.test_connection().await;
            record_squarespace_status(&state, &result)?;
            result
        }
        "torah" => state.torah.test_connection().await,
        "youtube" | "drive" => integrations::google::test(&state, &platform)
            .await
            .map_err(|e| e.message),
        "backblaze" => {
            integrations::backblaze::test(&state, &state.db.settings()?.series["main"].bucket)
                .await
                .map_err(|e| e.message)?;
            Ok("Backblaze authorization verified".into())
        }
        _ => Err("Unknown publishing connection".into()),
    }
}
fn record_squarespace_status(state: &AppState, result: &Result<String>) -> Result<()> {
    let mut settings = state.db.settings()?;
    let message = if result.is_ok() {
        format!(
            "Last verified {} — simultaneous browser/API check passed.",
            chrono::Utc::now().to_rfc3339()
        )
    } else {
        format!(
            "Last connection check failed at {}. Test again or reconnect.",
            chrono::Utc::now().to_rfc3339()
        )
    };
    settings.accounts.insert("squarespace".into(), message);
    state.db.save_settings(&settings)
}
#[tauri::command]
async fn connect_squarespace(state: State<'_, Arc<AppState>>) -> Result<String> {
    let profile = state
        .handle
        .path()
        .app_data_dir()
        .map_err(|_| "Cannot locate the app's Squarespace profile")?
        .join("squarespace-chrome");
    let handle = state.handle.clone();
    let result = state
        .squarespace
        .connect(&profile, move |message| {
            let _ = handle.emit("squarespace-auth-progress", message);
        })
        .await;
    record_squarespace_status(&state, &result)?;
    result
}
#[tauri::command]
async fn ensure_squarespace_connection(state: State<'_, Arc<AppState>>) -> Result<String> {
    let profile = state
        .handle
        .path()
        .app_data_dir()
        .map_err(|_| "Cannot locate Squarespace browser data")?
        .join("squarespace-chrome");
    let handle = state.handle.clone();
    let result = state
        .squarespace
        .ensure_connection(&profile, move |message| {
            let _ = handle.emit("squarespace-auth-progress", message);
        })
        .await;
    record_squarespace_status(&state, &result)?;
    result
}
#[tauri::command]
async fn inspect_squarespace_template(
    state: State<'_, Arc<AppState>>,
    series: String,
) -> Result<String> {
    let settings = state.db.settings()?;
    let config = settings.series.get(&series).ok_or("Unknown series")?;
    let template = state
        .squarespace
        .inspect_template(&config.collection_id, &config.template_id)
        .await?;
    let item = template["itemId"].as_str().ok_or("Template ID missing")?;
    state
        .db
        .save_squarespace_template(&config.collection_id, item, &template["post"])?;
    Ok(format!("Read-only template inspection saved locally: {} ({item}). No post was duplicated, changed, or published. Field mapping still needs verification against this site's saved layout.",template["post"]["title"].as_str().unwrap_or("Untitled")))
}
#[tauri::command]
async fn inspect_squarespace_schedule(
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<String> {
    state
        .squarespace
        .inspect_schedule(&state.db.get(&id)?, &state.db.settings()?)
        .await
}
#[tauri::command]
fn cancel_squarespace(state: State<'_, Arc<AppState>>) {
    state.squarespace.cancel_connect();
}
#[tauri::command]
fn save_squarespace_draft(state: State<'_, Arc<AppState>>, id: String) -> Result<EpisodeView> {
    if !auth::ready() {
        return Err("Unlock your credential vault first.".into());
    }
    let settings = state.db.settings()?;
    state.squarespace.require_verified_session()?;
    state.db.authorize_squarespace_draft(&id, &settings)?;
    let _ = state.handle.emit("episode-changed", &id);
    Ok(view(state.db.get(&id)?, &settings))
}
#[tauri::command]
fn submit_torah(state: State<'_, Arc<AppState>>, id: String) -> Result<EpisodeView> {
    auth::get("torah-email")?;
    auth::get("torah-password")?;
    let settings = state.db.settings()?;
    state.db.authorize_torah(&id, &settings)?;
    let _ = state.handle.emit("episode-changed", &id);
    Ok(view(state.db.get(&id)?, &settings))
}
#[tauri::command]
async fn recheck_backblaze_audio(
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<EpisodeView> {
    let episode = state.db.get(&id)?;
    let remote = episode
        .remote
        .get("audio")
        .ok_or("This episode has no audio URL to verify.")?;
    let expected = episode
        .media
        .get("audio")
        .map(|m| m.size)
        .unwrap_or(remote.bytes);
    integrations::backblaze::verify_public_audio(&remote.url, expected)
        .await
        .map_err(|error| error.message)?;
    state.db.update(&id, |e| {
        let op = e.operations.entry("audio".into()).or_default();
        op.status = "Synchronized".into();
        op.message = "Valid".into();
        Ok(())
    })?;
    let settings = state.db.settings()?;
    Ok(view(state.db.get(&id)?, &settings))
}
#[tauri::command]
fn resume_review(
    state: State<'_, Arc<AppState>>,
    id: String,
    operation: String,
    reupload: bool,
) -> Result<()> {
    auth::ready()
        .then_some(())
        .ok_or("Unlock credentials first")?;
    let fingerprint = if operation == "squarespace" {
        state.squarespace.require_verified_session()?;
        let e = state.db.get(&id)?;
        let settings = state.db.settings()?;
        let plan =
            integrations::squarespace_plan::plan(&e, &settings, &domain::derive(&e, &settings));
        if !plan.blockers.is_empty() {
            return Err(plan.blockers.join(" "));
        }
        Some(integrations::squarespace_plan::draft_fingerprint(
            &e, &settings,
        ))
    } else {
        if review_resume::supports(&operation) {
            auth::get("b2-key-id")?;
            auth::get("b2-application-key")?;
        }
        None
    };
    review_resume::apply(
        &state.db,
        &id,
        &operation,
        if reupload {
            review_resume::ReviewResumeAction::RetryWrite
        } else {
            review_resume::ReviewResumeAction::Reconcile
        },
        fingerprint,
    )?;
    let _ = state.handle.emit("episode-changed", &id);
    Ok(())
}
#[tauri::command]
fn retry_operation(state: State<'_, Arc<AppState>>, id: String, operation: String) -> Result<()> {
    if operation == "squarespace" {
        auth::ready()
            .then_some(())
            .ok_or("Unlock credentials first")?;
        state.squarespace.require_verified_session()?;
        let e = state.db.get(&id)?;
        let settings = state.db.settings()?;
        let plan =
            integrations::squarespace_plan::plan(&e, &settings, &domain::derive(&e, &settings));
        if !plan.blockers.is_empty() {
            return Err(plan.blockers.join(" "));
        }
        state.db.retry_current(
            &id,
            &operation,
            Some(integrations::squarespace_plan::draft_fingerprint(
                &e, &settings,
            )),
        )
    } else {
        state.db.retry(&id, &operation)
    }
}
#[tauri::command]
async fn open_link(url: String) -> Result<()> {
    let parsed = url::Url::parse(&url).map_err(|_| "Invalid resource URL")?;
    let host = parsed.host_str().unwrap_or_default();
    if parsed.scheme() != "https"
        || ![
            "youtube.com",
            "www.youtube.com",
            "drive.google.com",
            "www.rabbiorlofsky.com",
            "rabbiorlofsky.squarespace.com",
            "torahanytime.com",
            "www.torahanytime.com",
            "media.blubrry.com",
        ]
        .contains(&host)
    {
        return Err("Only publishing resource links may be opened".into());
    }
    open::that(url).map_err(|_| "Cannot open the system browser".into())
}
#[tauri::command]
async fn export_workspace(state: State<'_, Arc<AppState>>) -> Result<()> {
    let data = serde_json::json!({"version":2,"episodes":state.db.list()?,"settings":state.db.settings()?});
    let handle = state.handle.clone();
    let path = tauri::async_runtime::spawn_blocking(move || {
        handle
            .dialog()
            .file()
            .set_file_name("orlofsky-workspace.json")
            .add_filter("JSON", &["json"])
            .blocking_save_file()
    })
    .await
    .map_err(|_| "Export dialog failed")?;
    if let Some(path) = path {
        tokio::fs::write(
            path.into_path().map_err(|_| "Choose a local file")?,
            serde_json::to_vec_pretty(&data).map_err(|_| "Cannot serialize workspace")?,
        )
        .await
        .map_err(|_| "Cannot save workspace backup")?;
    }
    Ok(())
}
#[tauri::command]
async fn export_diagnostics(state: State<'_, Arc<AppState>>) -> Result<()> {
    let data = state.db.sync_diagnostics()?;
    let handle = state.handle.clone();
    let path = tauri::async_runtime::spawn_blocking(move || {
        handle
            .dialog()
            .file()
            .set_file_name("orlofsky-sync-diagnostics.json")
            .add_filter("JSON", &["json"])
            .blocking_save_file()
    })
    .await
    .map_err(|_| "Export dialog failed")?;
    if let Some(path) = path {
        tokio::fs::write(
            path.into_path().map_err(|_| "Choose a local file")?,
            serde_json::to_vec_pretty(&data).map_err(|_| "Cannot serialize diagnostics")?,
        )
        .await
        .map_err(|_| "Cannot save diagnostics")?;
    }
    Ok(())
}
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.set_focus();
            }
        }))
        .setup(|app| {
            let directory = app.path().app_data_dir()?;
            std::fs::create_dir_all(&directory)?;
            auth::initialize(directory.join("credentials.vault.json"))
                .map_err(std::io::Error::other)?;
            let db = Database::open(&directory.join("publisher.sqlite"))
                .map_err(std::io::Error::other)?;
            db.recover().map_err(std::io::Error::other)?;
            let http = reqwest::Client::builder()
                .user_agent("OrlofskyPublisher/0.1")
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(std::time::Duration::from_secs(20))
                .build()?;
            let state = Arc::new(AppState {
                db,
                torah: integrations::torah_anytime::TorahAnytime::new(
                    http.clone(),
                    Arc::new(auth::VaultStore),
                ),
                squarespace: integrations::squarespace::Squarespace::new(
                    http.clone(),
                    Arc::new(auth::VaultStore),
                ),
                http,
                handle: app.handle().clone(),
                shorts_wake: tokio::sync::Notify::new(),
                shorts_polling: std::sync::atomic::AtomicBool::new(false),
                shorts_badge_count: std::sync::atomic::AtomicI64::new(-1),
                google_lock: tokio::sync::Mutex::new(()),
                cancelled: tokio::sync::Mutex::new(HashSet::new()),
            });
            app.manage(state.clone());
            tauri::async_runtime::spawn(sync::worker(state.clone()));
            tauri::async_runtime::spawn(shorts::worker(state));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            shorts::list_shorts,
            shorts::sync_shorts,
            shorts::update_short,
            list_episodes,
            remove_episode_local,
            get_settings,
            save_settings,
            create_episode,
            update_episode,
            select_media,
            thumbnail_preview,
            episode_duration,
            check_remote_status,
            credential_status,
            credential_storage_status,
            create_credential_vault,
            unlock_credential_vault,
            lock_credential_vault,
            save_credential,
            connect_google,
            connect_squarespace,
            ensure_squarespace_connection,
            cancel_squarespace,
            inspect_squarespace_template,
            inspect_squarespace_schedule,
            save_squarespace_draft,
            test_connection,
            recheck_backblaze_audio,
            resume_review,
            retry_operation,
            submit_torah,
            open_link,
            export_workspace,
            export_diagnostics
        ])
        .run(tauri::generate_context!())
        .expect("Cannot run publishing studio");
}
