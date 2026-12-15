mod auth;
mod domain;
mod integrations;
mod jobs;
mod storage;
mod sync;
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
                "recordedDate",
                "recordedTime",
                "sponsorship",
                "descriptionOverride",
                "slugOverride",
            ]
            .contains(&key.as_str())
            {
                return Err("Unsupported editable field".into());
            }
            raw[key] = value.clone();
        }
        let mut updated: Episode =
            serde_json::from_value(raw).map_err(|_| "Invalid episode field value")?;
        if updated.number == Some(0) {
            return Err("Episode numbers must be positive".into());
        }
        if updated.timezone.parse::<chrono_tz::Tz>().is_err() {
            return Err("Unknown timezone".into());
        }
        updated.publish_at =
            publication(&updated.date, &updated.time, &updated.timezone).unwrap_or(None);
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
) -> Result<Option<EpisodeView>> {
    if !["audio", "video", "thumbnail"].contains(&kind.as_str()) {
        return Err("Unknown media kind".into());
    }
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
    let path = path.into_path().map_err(|_| "Select a local file")?;
    let path = tokio::fs::canonicalize(path)
        .await
        .map_err(|_| "Cannot resolve selected file")?;
    let metadata = tokio::fs::metadata(&path)
        .await
        .map_err(|_| "Cannot read selected file")?;
    if !metadata.is_file() || metadata.len() == 0 {
        return Err("Select a non-empty media file".into());
    }
    if kind == "thumbnail" && metadata.len() > 2 * 1024 * 1024 {
        return Err("YouTube thumbnails must be no larger than 2 MB".into());
    }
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
    let result=state.db.update(&id,|e|{if kind=="video"&&e.remote.contains_key("youtube")&&e.media.get("video").is_some_and(|old|old.identity!=media.identity){return Err("YouTube video replacement requires a separate reviewed workflow; the existing video is retained".into())}e.media.insert(kind,media);e.updated_at=chrono::Utc::now().to_rfc3339();e.revision+=1;Ok(view(e.clone(),&settings))})?;
    let _ = state.handle.emit("episode-changed", &id);
    Ok(Some(result))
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
fn cancel_squarespace(state: State<'_, Arc<AppState>>) {
    state.squarespace.cancel_connect();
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
fn retry_operation(state: State<'_, Arc<AppState>>, id: String, operation: String) -> Result<()> {
    state.db.retry(&id, &operation)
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
                    Arc::new(auth::Keychain),
                ),
                squarespace: integrations::squarespace::Squarespace::new(
                    http.clone(),
                    Arc::new(auth::Keychain),
                ),
                http,
                handle: app.handle().clone(),
                google_lock: tokio::sync::Mutex::new(()),
                cancelled: tokio::sync::Mutex::new(HashSet::new()),
            });
            app.manage(state.clone());
            tauri::async_runtime::spawn(sync::worker(state));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            list_episodes,
            get_settings,
            save_settings,
            create_episode,
            update_episode,
            select_media,
            credential_status,
            save_credential,
            connect_google,
            connect_squarespace,
            cancel_squarespace,
            test_connection,
            retry_operation,
            submit_torah,
            open_link,
            export_workspace
        ])
        .run(tauri::generate_context!())
        .expect("Cannot run publishing studio");
}
