//! Main-show block mapping from the supplied draft-save HAR. No guessed scheduling state.
use crate::{domain::Result, integrations::squarespace_plan::SquarespacePlan};
use serde_json::{json, Value};
fn same_json_string(value: &Value, expected: &str) -> bool {
    value.as_str() == Some(expected)
}

pub(super) fn main_draft(mut post: Value, source: &str, plan: &SquarespacePlan) -> Result<Value> {
    let id = post["id"]
        .as_str()
        .ok_or("Duplicate post ID missing")?
        .to_string();
    if id == source {
        return Err("The saved Squarespace target is the template post, not a duplicate copy. Remove the local episode’s saved duplicate in Squarespace (or create a new duplicate) before scheduling.".into());
    }
    if !same_json_string(&post["collectionId"], &plan.collection_id) {
        return Err(format!(
            "This duplicate’s collection does not match the configured main-show collection ({}).",
            plan.collection_id
        ));
    }
    // Squarespace retains template references in nested layout metadata.
    // Ownership comes from the validated top-level post/collection IDs.
    if !post["body"]["layout"].is_object() {
        return Err("Unsupported Squarespace body layout".into());
    }
    if plan.video_id.len() != 11
        || !plan
            .video_id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))
    {
        return Err("A valid uploaded YouTube ID is required.".into());
    }
    if !plan.audio_url.starts_with("https://")
        || plan
            .file_size
            .parse::<u64>()
            .ok()
            .filter(|n| *n > 0)
            .is_none()
    {
        return Err("A verified HTTPS audio URL and nonzero audio byte count are required.".into());
    }
    let rows = post["body"]["layout"]["rows"]
        .as_array_mut()
        .ok_or("Unsupported Squarespace body layout")?;
    let (mut embeds, mut audios, mut sponsors) = (0, 0, 0);
    update_rows(rows, plan, &mut embeds, &mut audios, &mut sponsors)?;
    if embeds != 1 || audios != 1 || (plan.content_sponsorship.is_some() && sponsors != 1) {
        return Err("Expected exactly one YouTube embed, audio block, and separate sponsorship block before the preserved footer. No post was saved.".into());
    }
    post["title"] = json!(plan.title);
    post["urlId"] = json!(plan.slug);
    if let Some(excerpt) = &plan.excerpt {
        post["excerpt"] = json!({"html":text_html(excerpt),"raw":false});
    }
    // A live published destination remains published with its original timestamp.
    if post["workflowState"] != 1 {
        post["workflowState"] = json!(2); // Confirmed by the scheduled-save recording.
        post["publishOn"] = json!(scheduled_millis(plan)?);
    }
    Ok(post)
}
pub(super) fn scheduled_millis(plan: &SquarespacePlan) -> Result<i64> {
    let when = plan
        .publish_at
        .as_deref()
        .ok_or("Choose a future publication date and time.")?;
    let when = chrono::DateTime::parse_from_rfc3339(when)
        .map_err(|_| "Invalid publication date and time")?;
    if when <= chrono::Utc::now() {
        return Err("Choose a future publication date and time.".into());
    }
    Ok(when.timestamp_millis())
}
fn update_rows(
    rows: &mut [Value],
    p: &SquarespacePlan,
    embeds: &mut usize,
    audios: &mut usize,
    sponsors: &mut usize,
) -> Result<()> {
    for row in rows {
        let columns = row["columns"]
            .as_array_mut()
            .ok_or("Unsupported Squarespace columns")?;
        for column in columns {
            if let Some(nested) = column.get_mut("rows").and_then(Value::as_array_mut) {
                update_rows(nested, p, embeds, audios, sponsors)?;
            }
            let Some(blocks) = column.get_mut("blocks").and_then(Value::as_array_mut) else {
                continue;
            };
            let footers: Vec<usize> = blocks
                .iter()
                .enumerate()
                .filter(|(_, b)| {
                    b["type"] == 2 && is_footer(b["value"]["html"].as_str().unwrap_or(""))
                })
                .map(|(i, _)| i)
                .collect();
            for index in footers
                .into_iter()
                .filter(|_| p.content_sponsorship.is_some())
            {
                if index == 0
                    || blocks[index - 1]["type"] != 2
                    || is_footer(blocks[index - 1]["value"]["html"].as_str().unwrap_or(""))
                {
                    return Err("The footer has no separate preceding sponsorship block. Inspect this template before saving.".into());
                }
                let value = &mut blocks[index - 1]["value"];
                if value["source"].as_str().is_none() || value["html"].as_str().is_none() {
                    return Err("Unsupported sponsorship text block".into());
                }
                let html = text_html(p.content_sponsorship.as_deref().unwrap_or(""));
                value["source"] = json!(html);
                value["html"] = json!(html);
                *sponsors += 1;
            }
            for block in blocks {
                let definition = block["definitionName"].as_str().unwrap_or("").to_string();
                if definition == "website.components.embed" {
                    let html = block["value"]["html"]
                        .as_str()
                        .ok_or("Unsupported embed block")?;
                    if html.contains("https://www.youtube.com/embed/") {
                        block["value"]["html"] = json!(replace_video_id(html, &p.video_id)?);
                        *embeds += 1;
                    }
                } else if definition == "website.components.audio" {
                    let value = &mut block["value"];
                    for key in [
                        "audioAssetExternalUrl",
                        "audioAssetLength",
                        "title",
                        "iTunesTitle",
                        "iTunesSummary",
                        "iTunesEpisode",
                        "iTunesSeason",
                        "iTunesDuration",
                        "iTunesEpisodeType",
                    ] {
                        if value[key].as_str().is_none() {
                            return Err(format!(
                                "Unsupported audio field: {key}. No post was saved."
                            ));
                        }
                    }
                    if value["fileLocation"] != "external"
                        || value["iTunesEpisodeNote"]
                            .get("html")
                            .and_then(Value::as_str)
                            .is_none()
                    {
                        return Err("Unsupported podcast audio/episode-notes format".into());
                    }
                    value["audioAssetExternalUrl"] = json!(p.audio_url);
                    value["audioAssetLength"] = json!(p.file_size);
                    value["title"] = json!(p.title);
                    value["iTunesTitle"] = json!(p.title);
                    if p.episode_number.is_some() {
                        value["iTunesEpisode"] = json!(p
                            .episode_number
                            .ok_or("Main episode number missing")?
                            .to_string());
                        value["iTunesSummary"] = json!(p
                            .podcast_summary
                            .as_deref()
                            .ok_or("Podcast summary missing")?);
                        value["iTunesEpisodeNote"] = json!({"html":text_html(p.podcast_notes.as_deref().ok_or("Podcast notes missing")?),"raw":false});
                        value["iTunesSeason"] = json!("");
                        value["iTunesDuration"] = json!("");
                        value["iTunesExplicit"] = json!(false);
                        value["iTunesEpisodeType"] = json!("full");
                    }
                    *audios += 1;
                }
            }
        }
    }
    Ok(())
}
fn is_footer(html: &str) -> bool {
    html.contains("rabbiorlofsky.com/qa")
        && html.contains("tinyurl.com/rabbiOrlofsky")
        && html.contains("rabbiorlofsky.com/music")
}
fn replace_video_id(html: &str, id: &str) -> Result<String> {
    const PREFIX: &str = "https://www.youtube.com/embed/";
    if html.matches(PREFIX).count() != 1 {
        return Err("Ambiguous YouTube iframe".into());
    }
    let start = html.find(PREFIX).ok_or("YouTube iframe not found")? + PREFIX.len();
    let length = html[start..]
        .bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || b"-_".contains(b))
        .count();
    if length == 0 {
        return Err("YouTube iframe has no video ID".into());
    }
    let mut result = html.to_string();
    result.replace_range(start..start + length, id);
    Ok(result)
}
pub(super) fn text_html(text: &str) -> String {
    let text = text.replace('\r', "");
    text.split("\n\n")
        .map(|p| {
            format!(
                "<p style=\"white-space:pre-wrap;\" data-rte-preserve-empty=\"true\">{}</p>",
                p.replace('&', "&amp;")
                    .replace('<', "&lt;")
                    .replace('>', "&gt;")
                    .replace('"', "&quot;")
                    .replace('\'', "&#39;")
                    .replace('\n', "<br>")
            )
        })
        .collect::<String>()
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::*;
    pub(super) fn fixture() -> Value {
        serde_json::from_str(include_str!(
            "../../tests/fixtures/squarespace-main-draft.json"
        ))
        .unwrap()
    }
    fn plan() -> SquarespacePlan {
        let mut s = Settings::default();
        s.series.get_mut("main").unwrap().collection_id = "111111111111111111111111".into();
        let mut e = Episode::new("main", Some(360), "UTC").unwrap();
        e.title = "New title".into();
        e.publish_at = Some("2099-12-29T14:00:00Z".into());
        e.sponsorship = "Sponsor <script> & safe\nline".into();
        e.show_notes = "VIDEO NOTES MUST NOT ENTER POST".into();
        e.remote.insert(
            "youtube".into(),
            Resource {
                id: "bbbbbbbbbbb".into(),
                ..Default::default()
            },
        );
        e.remote.insert(
            "audio".into(),
            Resource {
                url: "https://media.example.invalid/new.mp3".into(),
                bytes: 1234567,
                ..Default::default()
            },
        );
        crate::integrations::squarespace_plan::plan(&e, &s, &derive(&e, &s))
    }
    #[test]
    fn nonmain_save_preserves_notes_excerpt_and_podcast_settings_without_sponsor_block() {
        let mut before = fixture();
        before["body"]["layout"]["rows"][0]["columns"][0]["blocks"]
            .as_array_mut()
            .unwrap()
            .remove(2);
        let mut p = plan();
        p.episode_number = None;
        p.content_sponsorship = None;
        p.excerpt = None;
        p.podcast_summary = None;
        p.podcast_notes = None;
        let after = main_draft(before.clone(), "222222222222222222222222", &p).unwrap();
        let old = &before["body"]["layout"]["rows"][0]["columns"][0]["blocks"];
        let new = &after["body"]["layout"]["rows"][0]["columns"][0]["blocks"];
        assert_eq!(old[2], new[2]);
        assert_eq!(before["excerpt"], after["excerpt"]);
        for field in [
            "iTunesEpisode",
            "iTunesSummary",
            "iTunesEpisodeNote",
            "iTunesSeason",
            "iTunesDuration",
            "iTunesEpisodeType",
            "iTunesExplicit",
            "subtitle",
        ] {
            assert_eq!(old[1]["value"][field], new[1]["value"][field]);
        }
        assert_eq!(new[1]["value"]["audioAssetExternalUrl"], p.audio_url);
        assert_eq!(after["workflowState"], 2);
    }
    #[test]
    fn published_updates_ignore_missing_invalid_and_past_schedule_and_preserve_timestamp() {
        for publish_at in [None, Some("invalid"), Some("2020-01-01T00:00:00Z")] {
            let mut p = plan();
            p.publish_at = publish_at.map(str::to_owned);
            let mut before = fixture();
            before["workflowState"] = json!(1);
            before["publishOn"] = json!(1577836800123i64);
            let after = main_draft(before.clone(), "222222222222222222222222", &p).unwrap();
            assert_eq!(after["workflowState"], 1);
            assert_eq!(after["publishOn"], before["publishOn"]);
            assert_eq!(after["title"], p.title);
        }
    }
    #[test]
    fn schedule_requires_future_time_and_preserves_eastern_instant() {
        let mut p = plan();
        p.publish_at = Some("2099-12-29T09:00:00-05:00".into());
        let eastern = scheduled_millis(&p).unwrap();
        p.publish_at = Some("2099-12-29T14:00:00Z".into());
        assert_eq!(scheduled_millis(&p).unwrap(), eastern);
        p.publish_at = None;
        assert!(scheduled_millis(&p).is_err());
        p.publish_at = Some("2020-01-01T00:00:00Z".into());
        assert!(scheduled_millis(&p).is_err());
    }
    #[test]
    fn recorded_layout_changes_only_intended_fields_and_keeps_footer_design_and_author() {
        let before = fixture();
        let p = plan();
        let after = main_draft(before.clone(), "222222222222222222222222", &p).unwrap();
        let old = &before["body"]["layout"]["rows"][0]["columns"][0]["blocks"];
        let new = &after["body"]["layout"]["rows"][0]["columns"][0]["blocks"];
        assert_eq!(old[3], new[3]);
        assert_eq!(old[1]["value"]["transforms"], new[1]["value"]["transforms"]);
        assert_eq!(
            old[1]["value"]["iTunesAuthor"],
            new[1]["value"]["iTunesAuthor"]
        );
        for field in [
            "authorId",
            "version",
            "unknownFutureField",
            "tags",
            "categories",
            "mainImageId",
            "coverImageUrl",
        ] {
            assert_eq!(before[field], after[field]);
        }
        assert_eq!(after["workflowState"], 2);
        assert_eq!(new[1]["value"]["audioAssetLength"], "1234567");
        assert_eq!(new[1]["value"]["iTunesEpisode"], "360");
        assert!(new[0]["value"]["html"]
            .as_str()
            .unwrap()
            .contains("bbbbbbbbbbb?rel=0"));
        assert!(!after
            .to_string()
            .contains("VIDEO NOTES MUST NOT ENTER POST"));
        assert!(after["excerpt"]["html"]
            .as_str()
            .unwrap()
            .contains("&lt;script&gt;"));
    }
    #[test]
    fn malformed_layout_is_rejected_without_panicking() {
        for layout in [json!(null), json!("invalid"), json!([])] {
            let mut post = fixture();
            post["body"]["layout"] = layout;
            assert!(main_draft(post, "222222222222222222222222", &plan()).is_err());
        }
    }
    #[test]
    fn preserves_server_owned_template_layout_references() {
        let mut post = fixture();
        post["body"]["layout"]["contentItemId"] = json!("222222222222222222222222");
        let after = main_draft(post.clone(), "222222222222222222222222", &plan()).unwrap();
        assert_eq!(
            after["body"]["layout"]["contentItemId"],
            post["body"]["layout"]["contentItemId"]
        );
        assert_eq!(
            after["body"]["layout"]["collectionId"],
            post["body"]["layout"]["collectionId"]
        );
        let mut bad = fixture();
        bad["id"] = json!("222222222222222222222222");
        assert!(main_draft(bad, "222222222222222222222222", &plan()).is_err());
    }
    #[test]
    fn refuses_source_identity_missing_footer_and_ambiguous_audio() {
        assert!(main_draft(fixture(), "333333333333333333333333", &plan()).is_err());
        let mut post = fixture();
        post["body"]["layout"]["rows"][0]["columns"][0]["blocks"]
            .as_array_mut()
            .unwrap()
            .remove(3);
        assert!(main_draft(post, "222222222222222222222222", &plan()).is_err());
        let mut post = fixture();
        let blocks = post["body"]["layout"]["rows"][0]["columns"][0]["blocks"]
            .as_array_mut()
            .unwrap();
        blocks.push(blocks[1].clone());
        assert!(main_draft(post, "222222222222222222222222", &plan()).is_err());
    }
}
