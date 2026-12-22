//! Editorial intent, separate from unverified private Squarespace write payloads.
use crate::domain::*;
use serde::Serialize;
use ts_rs::TS;
#[derive(Clone, Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../src/types/")]
pub struct SquarespacePlan {
    pub collection_id: String,
    pub template_id: String,
    pub title: String,
    pub video_id: String,
    pub audio_url: String,
    pub audio_title: String,
    pub file_size: String,
    pub podcast_summary: Option<String>,
    pub podcast_notes: Option<String>,
    pub episode_number: Option<u32>,
    pub content_sponsorship: Option<String>,
    pub excerpt: Option<String>,
    pub slug: String,
    pub thumbnail_name: String,
    pub publish_at: Option<String>,
    pub preserve: Vec<String>,
    pub blockers: Vec<String>,
}
pub(crate) fn draft_fingerprint(e: &Episode, s: &Settings) -> String {
    fingerprint(&(
        plan(e, s, &derive(e, s)),
        e.media.get("thumbnail").map(|m| &m.identity),
        e.remote.get("audio").map(|r| &r.identity),
    ))
}
pub fn plan(e: &Episode, s: &Settings, d: &Derived) -> SquarespacePlan {
    let config = &s.series[&e.series];
    let main = e.series == "main";
    let audio = e.remote.get("audio");
    let mut blockers = vec![];
    if e.title.trim().is_empty() {
        blockers.push("Enter an episode title.".into());
    }
    if main && e.number.is_none_or(|n| n == 0) {
        blockers.push("Set the main episode number.".into());
    }
    if !audio.is_some_and(|r| {
        r.verified
            && e.media
                .get("audio")
                .is_some_and(|m| m.identity == r.identity)
    }) {
        blockers.push("Wait for the current audio upload and verified tracked URL.".into());
    }
    if !e
        .remote
        .get("youtube")
        .is_some_and(|r| r.verified && !r.id.is_empty())
    {
        blockers.push("Wait for a verified YouTube video on the correct channel.".into());
    }
    if !e.media.contains_key("thumbnail") {
        blockers.push("Choose the new thumbnail.".into());
    }
    // Existing owned posts are read live before writing. Published posts need no schedule.
    if !e
        .remote
        .get("squarespace")
        .is_some_and(|r| r.episode_id == e.id && r.id != r.identity)
    {
        if let Some(error) = &d.schedule_error {
            blockers.push(error.clone());
        }
        if !e
            .publish_at
            .as_deref()
            .and_then(|v| chrono::DateTime::parse_from_rfc3339(v).ok())
            .is_some_and(|v| v > chrono::Utc::now())
        {
            blockers.push("Choose a future publication date and time.".into());
        }
    }
    if audio.is_some_and(|r| r.object_name != d.object_name) {
        blockers.push("Wait for the renamed audio and verified tracked URL.".into());
    }
    let mut preserve = vec![
        "Duplicate the existing post; keep its layout and all unedited blocks.".into(),
        "Keep artist, author, subtitle, design settings, and blank source URL.".into(),
        "Replace the Options thumbnail without deleting its source media file.".into(),
        "Preserve published status and publication time; otherwise save as Scheduled at the selected time. Verify content, state, and timestamp.".into(),
    ];
    if main {
        preserve.push(
            "Keep podcast episode type Full, season/duration blank, explicit content off.".into(),
        );
        preserve.push("Replace only the sponsorship section at the top of Content; preserve the complete question/WhatsApp/social/music footer, including the videographer credit.".into());
    } else {
        preserve.push("Preserve podcast summary, episode notes, subtitle, excerpt, and existing content notes. Do not add an episode number.".into());
    }
    SquarespacePlan {
        collection_id: config.collection_id.clone(),
        template_id: config.template_id.clone(),
        title: d.title.clone(),
        video_id: e
            .remote
            .get("youtube")
            .map(|r| r.id.clone())
            .unwrap_or_default(),
        audio_url: d.audio_url.clone(),
        audio_title: d.title.clone(),
        file_size: audio.map(|r| r.bytes.to_string()).unwrap_or_default(),
        podcast_summary: main.then(|| d.squarespace_blurb.clone()),
        podcast_notes: main.then(|| d.squarespace_blurb.clone()),
        episode_number: if main { e.number } else { None },
        content_sponsorship: main.then(|| e.sponsorship.trim().into()),
        excerpt: main.then(|| e.sponsorship.trim().into()),
        slug: d.slug.clone(),
        thumbnail_name: e
            .media
            .get("thumbnail")
            .map(|m| m.name.clone())
            .unwrap_or_default(),
        publish_at: e.publish_at.clone(),
        preserve,
        blockers,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn show_notes_never_enter_squarespace_and_nonmain_fields_are_preserved() {
        let s = Settings::default();
        for series in ["main", "parsha", "qa"] {
            let mut e = Episode::new(series, Some(42), &s.timezone).unwrap();
            e.title = "Title".into();
            e.sponsorship = "Sponsored by Example".into();
            e.show_notes = "LONG SHOW NOTES VIDEO ONLY".into();
            let d = derive(&e, &s);
            let p = plan(&e, &s, &d);
            assert!(d.description.contains("LONG SHOW NOTES"));
            assert!(!serde_json::to_string(&p)
                .unwrap()
                .contains("LONG SHOW NOTES"));
            if series == "main" {
                assert_eq!(p.title, "Title (Ep. 42)");
                assert!(p.podcast_summary.unwrap().contains("Yaakov Shlomo"));
                assert_eq!(
                    p.content_sponsorship.as_deref(),
                    Some("Sponsored by Example")
                );
            } else {
                assert!(p.podcast_summary.is_none());
                assert!(p.podcast_notes.is_none());
                assert!(p.excerpt.is_none());
                assert!(p.episode_number.is_none());
            }
        }
    }
    #[test]
    fn existing_posts_allow_live_status_check_without_schedule_but_wait_for_audio_rename() {
        let s = Settings::default();
        let mut e = Episode::new("main", Some(42), "UTC").unwrap();
        e.title = "Updated title".into();
        e.publish_at = None;
        e.date = "invalid".into();
        let has_time_blocker = |e: &Episode| {
            plan(e, &s, &derive(e, &s))
                .blockers
                .iter()
                .any(|b| b.contains("publication") || b.contains("date"))
        };
        assert!(has_time_blocker(&e));
        e.remote.insert(
            "squarespace".into(),
            Resource {
                id: "duplicate".into(),
                identity: "source".into(),
                episode_id: e.id.clone(),
                ..Default::default()
            },
        );
        assert!(!has_time_blocker(&e));
        e.remote.insert(
            "audio".into(),
            Resource {
                object_name: "old-name.mp3".into(),
                ..Default::default()
            },
        );
        let waiting = |e: &Episode| {
            plan(e, &s, &derive(e, &s))
                .blockers
                .iter()
                .any(|b| b.contains("renamed audio"))
        };
        assert!(waiting(&e));
        let name = derive(&e, &s).object_name;
        e.remote.get_mut("audio").unwrap().object_name = name;
        assert!(!waiting(&e));
    }
    #[test]
    fn actual_audio_bytes_are_decimal_without_formatting() {
        let s = Settings::default();
        let mut e = Episode::new("main", Some(1), &s.timezone).unwrap();
        e.remote.insert(
            "audio".into(),
            Resource {
                bytes: 123456789,
                ..Default::default()
            },
        );
        assert_eq!(plan(&e, &s, &derive(&e, &s)).file_size, "123456789");
    }
}
