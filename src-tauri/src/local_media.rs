use crate::domain::{Episode, Result};
use std::{collections::HashSet, io::ErrorKind, path::Path};

pub async fn media_duration(source: &Path) -> Result<f64> {
    let mut command = tokio::process::Command::new("ffprobe");
    for binary in ["/opt/homebrew/bin/ffprobe", "/usr/local/bin/ffprobe"] {
        if Path::new(binary).is_file() {
            command = tokio::process::Command::new(binary);
            break;
        }
    }
    let output = tokio::time::timeout(
        std::time::Duration::from_secs(15),
        command
            .args([
                "-v",
                "error",
                "-show_entries",
                "format=duration",
                "-of",
                "default=noprint_wrappers=1:nokey=1",
            ])
            .arg(source)
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| "Reading media duration timed out")?
    .map_err(|_| "Cannot run ffprobe to read media duration")?;
    if !output.status.success() {
        return Err("Cannot read media duration".into());
    }
    let seconds = String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse::<f64>()
        .map_err(|_| "Invalid media duration")?;
    if !seconds.is_finite() || seconds <= 0.0 {
        return Err("Invalid media duration".into());
    }
    Ok(seconds)
}

pub async fn convert_thumbnail(source: &Path, directory: &Path) -> Result<std::path::PathBuf> {
    tokio::fs::create_dir_all(directory)
        .await
        .map_err(|_| "Cannot create thumbnail storage")?;
    let staging =
        tempfile::tempdir_in(directory).map_err(|_| "Cannot create converted thumbnail file")?;
    let output = staging
        .path()
        .join(source.file_name().unwrap_or_default())
        .with_extension("jpg");
    // Finder-launched macOS apps may not inherit Homebrew's PATH.
    let mut command = tokio::process::Command::new("ffmpeg");
    for binary in ["/opt/homebrew/bin/ffmpeg", "/usr/local/bin/ffmpeg"] {
        if Path::new(binary).is_file() {
            command = tokio::process::Command::new(binary);
            break;
        }
    }
    let status = command
        .args(["-nostdin", "-v", "error", "-i"])
        .arg(source)
        .args(["-q:v", "2"])
        .arg(&output)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .status()
        .await
        .map_err(|_| {
            "Cannot run ffmpeg to convert the thumbnail. Install ffmpeg and select the image again."
        })?;
    if !status.success() {
        return Err(
            "ffmpeg could not convert this thumbnail to JPEG. Select another image.".into(),
        );
    }
    let metadata = tokio::fs::metadata(&output)
        .await
        .map_err(|_| "ffmpeg did not create a JPEG thumbnail")?;
    if metadata.len() == 0 || metadata.len() > 2 * 1024 * 1024 {
        return Err(
            "The converted JPEG still exceeds 2 MB or is empty. Select a smaller image.".into(),
        );
    }
    let _ = staging.keep();
    Ok(output)
}

pub fn trash_episode_media(episode: &Episode) -> Result<()> {
    let context = trash::TrashContext::new();
    #[cfg(target_os = "macos")]
    let context = {
        use trash::macos::{DeleteMethod, TrashContextExtMacos};
        let mut context = context;
        context.set_delete_method(DeleteMethod::NsFileManager);
        context
    };
    trash_media_with(episode, |path| {
        context.delete(path).map_err(|error| error.to_string())
    })
}

fn trash_media_with(
    episode: &Episode,
    mut move_to_trash: impl FnMut(&Path) -> Result<()>,
) -> Result<()> {
    let mut seen = HashSet::new();
    for media in episode.media.values() {
        let path = Path::new(&media.path);
        if !seen.insert(path) {
            continue;
        }
        // Missing files include files moved by an earlier, partially successful attempt.
        match std::fs::symlink_metadata(path) {
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(format!("Cannot inspect {}: {error}", path.display())),
            Ok(metadata) if metadata.is_dir() => {
                return Err(format!(
                    "Refusing to move a folder to Trash: {}",
                    path.display()
                ));
            }
            Ok(_) => {}
        }
        move_to_trash(path).map_err(|error| {
            format!(
                "Cannot move {} to Trash: {error}. Retry removal after resolving this issue.",
                path.display()
            )
        })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::Media;

    #[tokio::test]
    async fn reads_duration_and_rejects_invalid_media() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("audio with spaces.wav");
        let data_size = 16000u32;
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_size).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&8000u32.to_le_bytes());
        wav.extend_from_slice(&16000u32.to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_size.to_le_bytes());
        wav.resize(44 + data_size as usize, 0);
        std::fs::write(&source, wav).unwrap();
        assert!((media_duration(&source).await.unwrap() - 1.0).abs() < 0.01);
        std::fs::write(&source, b"invalid").unwrap();
        assert!(media_duration(&source).await.is_err());
    }

    #[tokio::test]
    async fn oversized_thumbnail_becomes_a_separate_jpeg() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("thumbnail with spaces.ppm");
        let mut image = b"P6\n1024 1024\n255\n".to_vec();
        image.resize(image.len() + 1024 * 1024 * 3, 128);
        std::fs::write(&source, &image).unwrap();
        let sibling = source.with_extension("jpg");
        std::fs::write(&sibling, b"existing JPEG").unwrap();
        let directory = temp.path().join("converted");
        let converted = convert_thumbnail(&source, &directory).await.unwrap();
        let jpeg = std::fs::read(&converted).unwrap();
        assert!(jpeg.starts_with(&[0xff, 0xd8, 0xff]));
        assert!(jpeg.len() < 2 * 1024 * 1024);
        assert_eq!(std::fs::read(&source).unwrap(), image);
        assert_eq!(std::fs::read(&sibling).unwrap(), b"existing JPEG");
        assert!(converted.starts_with(directory));
    }

    #[tokio::test]
    async fn failed_thumbnail_conversion_removes_partial_output() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("invalid.png");
        std::fs::write(&source, b"invalid image").unwrap();
        let directory = temp.path().join("converted");
        assert!(convert_thumbnail(&source, &directory).await.is_err());
        assert_eq!(std::fs::read_dir(directory).unwrap().count(), 0);
        assert!(source.exists());
    }

    #[test]
    fn removal_can_retry_after_a_partial_failure() {
        let temp = tempfile::tempdir().unwrap();
        let mut episode = Episode::new("main", Some(1), "UTC").unwrap();
        for name in ["audio", "thumbnail", "video"] {
            let path = temp.path().join(name);
            std::fs::write(&path, name).unwrap();
            episode.media.insert(
                name.into(),
                Media {
                    path: path.to_string_lossy().into_owned(),
                    ..Default::default()
                },
            );
        }
        let mut calls = 0;
        assert!(trash_media_with(&episode, |path| {
            calls += 1;
            if calls == 2 {
                return Err("permission denied".into());
            }
            std::fs::rename(path, path.with_extension("trashed")).unwrap();
            Ok(())
        })
        .unwrap_err()
        .contains("permission denied"));
        trash_media_with(&episode, |path| {
            std::fs::rename(path, path.with_extension("trashed")).unwrap();
            Ok(())
        })
        .unwrap();
        assert!(episode
            .media
            .values()
            .all(|media| !Path::new(&media.path).exists()));
    }

    #[test]
    fn refuses_to_trash_directories() {
        let temp = tempfile::tempdir().unwrap();
        let mut episode = Episode::new("main", Some(1), "UTC").unwrap();
        episode.media.insert(
            "video".into(),
            Media {
                path: temp.path().to_string_lossy().into_owned(),
                ..Default::default()
            },
        );
        assert!(trash_media_with(&episode, |_| panic!("must not trash a directory")).is_err());
    }
}
