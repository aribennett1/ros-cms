use crate::{domain::Result, shorts::Short, AppState};
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

fn resolution(value: &Value) -> Result<(String, String)> {
    if value["ok"] == false || value["success"] == false || value["status"] == "error" {
        return Err("DownloadAll could not resolve this video; retry later".into());
    }
    let data = value.get("data").unwrap_or(value);
    let url = data
        .get("downloadUrl")
        .or_else(|| data.get("url"))
        .and_then(Value::as_str)
        .ok_or("DownloadAll did not return a direct download URL")?;
    let parsed = if url.starts_with("/api/download/") {
        url::Url::parse("https://www.downloadall.app").and_then(|base| base.join(url))
    } else {
        url::Url::parse(url)
    }
    .map_err(|_| "Invalid DownloadAll media URL")?;
    if parsed.scheme() != "https" || !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("DownloadAll media URL must use HTTPS".into());
    }
    let name = data
        .get("filename")
        .or_else(|| data.get("fileName"))
        .and_then(Value::as_str)
        .unwrap_or("");
    Ok((parsed.into(), name.into()))
}
fn filename(name: &str, title: &str, id: &str) -> String {
    let source = if name.trim().is_empty() { title } else { name };
    let clean: String = source
        .chars()
        .map(|c| {
            if c.is_control() || "/\\:<>\"|?*".contains(c) {
                '_'
            } else {
                c
            }
        })
        .scan(0usize, |bytes, c| {
            *bytes += c.len_utf8();
            (*bytes <= 200).then_some(c)
        })
        .collect();
    let clean = clean.trim_matches([' ', '.']);
    let stem = clean.strip_suffix(".mp4").unwrap_or(clean);
    // Stable ID suffix avoids title collisions and makes crash recovery deterministic.
    format!(
        "{} [{id}].mp4",
        if stem.is_empty() { "Short" } else { stem }
    )
}
async fn verify(path: &Path) -> Result<()> {
    let mut file = tokio::fs::File::open(path)
        .await
        .map_err(|_| "Cannot verify downloaded MP4")?;
    let length = file
        .metadata()
        .await
        .map_err(|_| "Cannot inspect downloaded MP4")?
        .len();
    let mut offset = 0u64;
    let (mut ftyp, mut moov, mut mdat) = (false, false, false);
    // Check complete ISO BMFF top-level boxes, including a movie header and media
    // data. Seek over payloads so verification uses constant memory for large files.
    while offset < length {
        if length - offset < 8 {
            return Err("Downloaded MP4 has an incomplete box header".into());
        }
        file.seek(std::io::SeekFrom::Start(offset))
            .await
            .map_err(|_| "Cannot inspect MP4")?;
        let mut header = [0u8; 8];
        file.read_exact(&mut header)
            .await
            .map_err(|_| "Downloaded MP4 is incomplete")?;
        let mut size = u32::from_be_bytes(header[..4].try_into().unwrap()) as u64;
        let mut header_size = 8;
        if size == 1 {
            let mut extended = [0u8; 8];
            file.read_exact(&mut extended)
                .await
                .map_err(|_| "Downloaded MP4 is incomplete")?;
            size = u64::from_be_bytes(extended);
            header_size = 16;
        } else if size == 0 {
            size = length - offset;
        }
        if size < header_size || size > length - offset {
            return Err("Downloaded MP4 contains a truncated box".into());
        }
        match &header[4..8] {
            b"ftyp" => ftyp = size >= header_size + 8,
            b"moov" => moov = size > header_size,
            b"mdat" => mdat = size > header_size,
            _ => {}
        }
        offset += size;
    }
    if !(ftyp && moov && mdat) {
        return Err("Download is not a complete MP4 movie".into());
    }
    Ok(())
}
pub(crate) fn client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .user_agent("OrlofskyPublisher/0.1")
        .connect_timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::limited(5))
        .https_only(true)
        .build()
        .map_err(|_| "Cannot initialize Shorts download client".into())
}
pub(crate) async fn resolve(client: &reqwest::Client, id: &str) -> Result<(String, String)> {
    let value: Value = super::response(client.post("https://www.downloadall.app/api/analyze")
        .json(&json!({"url":format!("https://www.youtube.com/shorts/{}",id),"videoQuality":"720","downloadMode":"auto","audioFormat":"mp3"}))
        .timeout(Duration::from_secs(90)).send().await).await.map_err(|e| e.message)?
        .json().await.map_err(|_| "Invalid DownloadAll resolution response")?;
    resolution(&value)
}
pub(crate) async fn resolve_logged(
    client: &reqwest::Client,
    db: &crate::storage::Database,
    id: &str,
) -> Result<(String, String)> {
    db.record_shorts(
        Some(id),
        "download_resolution_started",
        json!({"provider":"DownloadAll","quality":"720"}),
    );
    let started = tokio::time::Instant::now();
    let result = resolve(client, id).await;
    // Signed media links and raw resolver responses must never be persisted.
    let host = result
        .as_ref()
        .ok()
        .and_then(|(url, _)| url::Url::parse(url).ok())
        .and_then(|u| u.host_str().map(str::to_owned));
    db.record_shorts(Some(id), "download_resolution_finished", json!({"success":result.is_ok(),"mediaHost":host,"hasFilename":result.as_ref().ok().map(|(_,name)| !name.is_empty()),"durationMs":started.elapsed().as_millis() as u64,"error":result.as_ref().err()}));
    result
}
async fn recover_existing(
    dir: &Path,
    id: &str,
    saved_path: Option<&str>,
) -> Result<Option<PathBuf>> {
    if let Some(path) = saved_path {
        let path = PathBuf::from(path);
        if path.parent() == Some(dir) && path.is_file() {
            verify(&path).await?;
            let _ = tokio::fs::remove_file(dir.join(format!(".{}.part", id))).await;
            return Ok(Some(path));
        }
    }
    Ok(None)
}
pub async fn download(state: &AppState, short: &mut Short) -> Result<PathBuf> {
    let dir = crate::shorts::directory(state)?;
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|_| "Cannot create ROS Shorts download folder")?;
    // Path is committed before transfer. A restart after atomic publication can finish
    // the database checkpoint without downloading a second copy.
    if let Some(path) = recover_existing(&dir, &short.id, short.local_path.as_deref()).await? {
        state.db.record_shorts(
            Some(&short.id),
            "download_recovered",
            json!({"verified":true}),
        );
        return Ok(path);
    }
    let client = client()?;
    let (url, name) = resolve_logged(&client, &state.db, &short.id).await?;
    let path = dir.join(filename(&name, &short.title, &short.id));
    if path.exists() {
        return Err(
            "A file already exists at the download destination; move it before retrying".into(),
        );
    }
    short.local_path = Some(path.to_string_lossy().into_owned());
    state.db.save_short(short, false)?;
    let partial = dir.join(format!(".{}.part", short.id));
    state.db.record_shorts(
        Some(&short.id),
        "download_transfer_started",
        json!({"temporaryFile":true}),
    );
    transfer(&client, &url, &partial, &path).await
}
async fn transfer(
    client: &reqwest::Client,
    url: &str,
    partial: &Path,
    path: &Path,
) -> Result<PathBuf> {
    let outcome = async {
        let response = super::response(
            client
                .get(url)
                .timeout(Duration::from_secs(30 * 60))
                .send()
                .await,
        )
        .await
        .map_err(|e| e.message)?;
        let expected = response.content_length();
        let mut stream = response.bytes_stream();
        let mut file = tokio::fs::File::create(&partial)
            .await
            .map_err(|_| "Cannot create temporary Short download")?;
        let mut bytes = 0u64;
        while let Some(chunk) = stream.next().await {
            let chunk =
                chunk.map_err(|_| "Short transfer interrupted; retry to obtain a fresh link")?;
            file.write_all(&chunk)
                .await
                .map_err(|_| "Cannot write Short download; check available disk space")?;
            bytes += chunk.len() as u64;
        }
        file.sync_all()
            .await
            .map_err(|_| "Cannot flush Short download to disk")?;
        drop(file);
        if expected.is_some_and(|size| size != bytes) {
            return Err("Short transfer was incomplete".into());
        }
        verify(partial).await?;
        // Hard-link publication is atomic and refuses to overwrite an existing file.
        tokio::fs::hard_link(&partial, &path)
            .await
            .map_err(|_| "Cannot publish completed MP4")?;
        Ok(path.to_path_buf())
    }
    .await;
    let _ = tokio::fs::remove_file(&partial).await;
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;
    fn movie() -> Vec<u8> {
        let mut bytes = vec![];
        for (kind, data) in [
            (b"ftyp", b"isom0000".as_slice()),
            (b"moov", b"test".as_slice()),
            (b"mdat", b"frames".as_slice()),
        ] {
            bytes.extend_from_slice(&((data.len() + 8) as u32).to_be_bytes());
            bytes.extend_from_slice(kind);
            bytes.extend_from_slice(data);
        }
        bytes
    }
    #[test]
    fn parses_actual_tunnel_and_sanitizes_descriptive_filename() {
        let (url, name) = resolution(&json!({"ok":true,"status":"tunnel","url":"/api/download/file?u=http%3A%2F%2F127.0.0.1%3A9000%2Ftunnel","filename":"I'm Not in Love With My Wife Anymore… ｜ Rabbi Orlofsky (720p, h264).mp4"})).unwrap();
        assert!(url.starts_with("https://www.downloadall.app/api/download/file?"));
        let (stream, _) = resolution(&json!({"ok":true,"status":"tunnel","url":"/api/download/stream?u=fixture","filename":"Short.mp4"})).unwrap();
        assert_eq!(
            stream,
            "https://www.downloadall.app/api/download/stream?u=fixture"
        );
        assert!(filename(&name, "", "abc").starts_with("I'm Not in Love"));
        assert_eq!(
            filename("../../bad:\\name.mp4", "", "abc"),
            "_.._bad__name [abc].mp4"
        );
        assert!(filename(&"א".repeat(300), "", "abc").len() < 255);
        for url in [
            "//evil.example/file",
            "http://example.com/file",
            "file:///tmp/file",
            "/other",
            "https://user:pass@example.com/file",
        ] {
            assert!(resolution(&json!({"url":url})).is_err());
        }
        assert!(resolution(&json!({"ok": false})).is_err());
    }
    #[tokio::test]
    async fn rejects_error_pages_and_truncated_containers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file.mp4");
        for content in [
            b"<html>error</html>".to_vec(),
            movie()[..movie().len() - 1].to_vec(),
            b"".to_vec(),
        ] {
            tokio::fs::write(&path, content).await.unwrap();
            assert!(verify(&path).await.is_err());
        }
        tokio::fs::write(&path, movie()).await.unwrap();
        verify(&path).await.unwrap();
    }
    #[tokio::test]
    async fn restart_after_file_publication_reuses_verified_mp4_without_network() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("video.mp4");
        tokio::fs::write(&path, movie()).await.unwrap();
        let part = dir.path().join(".id.part");
        tokio::fs::write(&part, b"stale partial").await.unwrap();
        assert_eq!(
            recover_existing(dir.path(), "id", path.to_str())
                .await
                .unwrap(),
            Some(path)
        );
        assert!(!part.exists());
        assert!(
            recover_existing(dir.path(), "other", Some("/elsewhere/movie.mp4"))
                .await
                .unwrap()
                .is_none()
        );
    }
    async fn server(body: Vec<u8>, declared: usize) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = [0; 4096];
            let _ = stream.read(&mut request).await;
            stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {declared}\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
            stream.write_all(&body).await.unwrap();
        });
        format!("http://{address}/file")
    }
    #[tokio::test]
    async fn interrupted_transfer_retries_safely_and_never_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("final.mp4");
        let part = dir.path().join(".video.part");
        let client = reqwest::Client::new();
        let broken = server(movie()[..20].to_vec(), movie().len()).await;
        assert!(transfer(&client, &broken, &part, &path).await.is_err());
        assert!(!path.exists());
        assert!(!part.exists());
        // Simulate a stale partial file left by process termination.
        tokio::fs::write(&part, b"stale partial").await.unwrap();
        let fresh = server(movie(), movie().len()).await;
        transfer(&client, &fresh, &part, &path).await.unwrap();
        assert_eq!(tokio::fs::read(&path).await.unwrap(), movie());
        assert!(!part.exists());
        let duplicate = server(movie(), movie().len()).await;
        assert!(transfer(&client, &duplicate, &part, &path).await.is_err());
        assert_eq!(tokio::fs::read(&path).await.unwrap(), movie());
    }
    #[tokio::test]
    #[ignore = "Live DownloadAll transfer of the user-supplied Short; requires network access"]
    async fn live_downloadall_transfer() {
        let client = client().unwrap();
        let (url, name) = resolve(&client, "iIy2rfaCU74").await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(filename(&name, "", "iIy2rfaCU74"));
        transfer(&client, &url, &dir.path().join(".video.part"), &path)
            .await
            .unwrap();
        println!(
            "Verified MP4 transfer: {} bytes; {}",
            path.metadata().unwrap().len(),
            path.file_name().unwrap().to_string_lossy()
        );
    }
}
