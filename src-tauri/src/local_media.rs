use crate::domain::{Episode, Result};
use std::{collections::HashSet, io::ErrorKind, path::Path};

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
