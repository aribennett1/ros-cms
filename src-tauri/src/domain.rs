use chrono::{NaiveDateTime, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use ts_rs::TS;

pub type Result<T> = std::result::Result<T, String>;
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../src/types/")]
pub struct Series {
    pub name: String,
    pub short: String,
    pub color: String,
    pub bucket: String,
    pub directory: String,
    pub prefix: String,
    pub description_template: String,
    #[serde(default = "default_videographer_credit")]
    pub videographer_credit: String,
    pub collection_id: String,
    pub template_id: String,
    pub playlist_id: String,
    pub drive_folder: String,
    pub torah_config: String,
    pub sponsorship: bool,
    pub enabled: Vec<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../src/types/")]
pub struct Settings {
    pub google_client_id: String,
    #[serde(default = "default_youtube_channel")]
    pub youtube_channel_id: String,
    pub drive_folder: String,
    pub timezone: String,
    pub series: BTreeMap<String, Series>,
    pub accounts: BTreeMap<String, String>,
}
pub fn default_collection_id(series: &str) -> &'static str {
    match series {
        "main" => "5bbbdc809140b782d10ee6ca",
        "parsha" => "6532427c1e4e165c21ce126b",
        "qa" => "6907ad7a8018e44e0f4eacda",
        _ => "",
    }
}
fn default_videographer_credit() -> String {
    "For videography bookings, contact Yaakov Shlomo on WhatsApp: +972 55-551-6236".into()
}
fn default_youtube_channel() -> String {
    "@RabbiOrlofsky".into()
}
impl Default for Settings {
    fn default() -> Self {
        let mut series = BTreeMap::new();
        for (id, name, short, bucket, directory, tracking) in [
            (
                "main",
                "The Rabbi Orlofsky Show",
                "Main podcast",
                "rabbi-orlofsky-show",
                "episodes/",
                "rabbi_orlofsky_show",
            ),
            (
                "parsha",
                "Parsha in Five",
                "Parsha in Five",
                "orlofsky-parasha-in-5",
                "",
                "3131462",
            ),
            ("qa", "Q&A Podcast", "Q&A", "Q-A-Podcast", "", "3956213"),
        ] {
            series.insert(id.into(),Series{name:name.into(),short:short.into(),color:match id {"main"=>"#416c55","parsha"=>"#aa8050",_=>"#6a6a97"}.into(),bucket:bucket.into(),directory:directory.into(),prefix:format!("https://media.blubrry.com/{tracking}/f000.backblazeb2.com/file/{bucket}/{directory}"),description_template:String::new(),videographer_credit:default_videographer_credit(),collection_id:default_collection_id(id).into(),template_id:String::new(),playlist_id:String::new(),drive_folder:String::new(),torah_config:serde_json::to_string(&default_torah_config(id)).expect("static Torah Anytime defaults"),sponsorship:id=="main",enabled:vec!["backblaze".into(),"youtube".into(),"drive".into(),"squarespace".into(),"torah".into()]});
        }
        Self {
            google_client_id: String::new(),
            youtube_channel_id: default_youtube_channel(),
            drive_folder: String::new(),
            timezone: "America/New_York".into(),
            series,
            accounts: BTreeMap::new(),
        }
    }
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../src/types/")]
pub struct Media {
    pub name: String,
    #[ts(type = "number")]
    pub size: u64,
    pub identity: String,
    #[ts(type = "number")]
    pub modified: u64,
    pub kind: String,
    pub path: String,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../src/types/")]
pub struct Resource {
    pub id: String,
    pub url: String,
    pub identity: String,
    pub object_name: String,
    #[ts(type = "number")]
    pub bytes: u64,
    pub verified: bool,
    pub shared: bool,
    pub published: bool,
    pub episode_id: String,
    pub previous: Vec<Resource>,
    #[serde(default)]
    pub youtube_notice: Option<String>,
    #[serde(default)]
    pub youtube_cleanup_status: Option<String>,
    #[serde(default)]
    pub deleted_at: Option<String>,
}
impl Resource {
    #[cfg(test)]
    pub fn find(&self, id: &str) -> Option<&Self> {
        if self.id == id {
            Some(self)
        } else {
            self.previous.iter().find_map(|resource| resource.find(id))
        }
    }
    pub fn find_mut(&mut self, id: &str) -> Option<&mut Self> {
        if self.id == id {
            Some(self)
        } else {
            self.previous
                .iter_mut()
                .find_map(|resource| resource.find_mut(id))
        }
    }
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../src/types/")]
pub struct Operation {
    pub status: String,
    pub message: String,
    pub progress: f64,
    pub fingerprint: String,
    pub last_success: Option<String>,
    pub confirmed_publication: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../src/types/")]
pub struct Episode {
    pub id: String,
    pub series: String,
    pub title: String,
    pub number: Option<u32>,
    pub parsha: String,
    pub year: i32,
    pub date: String,
    pub time: String,
    pub timezone: String,
    pub recorded_date: String,
    pub recorded_time: String,
    pub publish_at: Option<String>,
    pub sponsorship: String,
    #[serde(default)]
    pub show_notes: String,
    #[serde(default)]
    #[ts(type = "number | null")]
    pub torah_category: Option<i64>,
    #[serde(default)]
    #[ts(type = "number | null")]
    pub torah_subcategory: Option<i64>,
    pub description_override: Option<String>,
    pub slug_override: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub revision: u32,
    pub media: BTreeMap<String, Media>,
    pub remote: BTreeMap<String, Resource>,
    pub operations: BTreeMap<String, Operation>,
    pub submitted: Option<serde_json::Value>,
    #[serde(default)]
    pub torah_submission: Option<TorahSubmission>,
}
// Hebrew New Year, including the molad postponement rules. Dates use Rata Die.
fn hebrew_year(date: chrono::NaiveDate) -> i32 {
    fn elapsed(year: i32) -> i32 {
        let months = (235 * year - 234) / 19;
        let parts = 12084 + 13753 * months;
        let day = 29 * months + parts / 25920;
        day + i32::from((3 * (day + 1)) % 7 < 3)
    }
    fn new_year(year: i32) -> i32 {
        let day = elapsed(year);
        let correction = if elapsed(year + 1) - day == 356 {
            2
        } else if day - elapsed(year - 1) == 382 {
            1
        } else {
            0
        };
        -1373427 + day + correction
    }
    use chrono::Datelike;
    let mut year = date.year() + 3760;
    while date.num_days_from_ce() >= new_year(year + 1) {
        year += 1;
    }
    while date.num_days_from_ce() < new_year(year) {
        year -= 1;
    }
    year
}

impl Episode {
    pub fn new(series: &str, number: Option<u32>, timezone: &str) -> Result<Self> {
        if !["main", "parsha", "qa"].contains(&series) {
            return Err("Unknown series".into());
        }
        let now = Utc::now().to_rfc3339();
        Ok(Self {
            id: uuid::Uuid::new_v4().to_string(),
            series: series.into(),
            title: String::new(),
            number,
            parsha: String::new(),
            year: if series == "parsha" {
                hebrew_year(
                    Utc::now()
                        .with_timezone(
                            &timezone
                                .parse::<chrono_tz::Tz>()
                                .map_err(|_| "Unknown timezone")?,
                        )
                        .date_naive(),
                )
            } else {
                chrono::Datelike::year(&Utc::now())
            },
            date: String::new(),
            time: "09:00".into(),
            timezone: timezone.into(),
            recorded_date: String::new(),
            recorded_time: String::new(),
            publish_at: None,
            sponsorship: String::new(),
            show_notes: String::new(),
            torah_category: None,
            torah_subcategory: None,
            description_override: None,
            slug_override: None,
            created_at: now.clone(),
            updated_at: now,
            revision: 0,
            media: BTreeMap::new(),
            remote: BTreeMap::new(),
            operations: BTreeMap::new(),
            submitted: None,
            torah_submission: None,
        })
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../src/types/")]
pub struct Derived {
    pub title: String,
    pub slug: String,
    pub filename: String,
    pub object_name: String,
    pub description: String,
    pub squarespace_blurb: String,
    pub audio_url: String,
    pub suggested_audio_url: String,
    pub youtube_url: String,
    pub schedule_error: Option<String>,
}
#[derive(Clone, Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../src/types/")]
pub struct EpisodeView {
    pub squarespace: crate::integrations::squarespace_plan::SquarespacePlan,
    #[serde(flatten)]
    #[ts(flatten)]
    pub episode: Episode,
    pub computed: Derived,
    pub torah: TorahPreview,
}
pub fn slug(value: &str) -> String {
    value
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}
pub fn encode_filename(value: &str) -> String {
    urlencoding::encode(value).replace("%20", "+")
}
pub fn publication(date: &str, time: &str, zone: &str) -> Result<Option<String>> {
    if date.is_empty() || time.is_empty() {
        return Ok(None);
    }
    let tz: chrono_tz::Tz = zone.parse().map_err(|_| "Unknown publication timezone")?;
    let local = NaiveDateTime::parse_from_str(&format!("{date}T{time}"), "%Y-%m-%dT%H:%M")
        .map_err(|_| "Invalid publication date or time")?;
    match tz.from_local_datetime(&local) {
        chrono::LocalResult::Single(dt) => Ok(Some(
            dt.with_timezone(&Utc)
                .to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        )),
        chrono::LocalResult::Ambiguous(_, _) => Err(
            "This time occurs twice during daylight saving changes. Choose another time.".into(),
        ),
        chrono::LocalResult::None => Err(
            "This time does not exist during daylight saving changes. Choose another time.".into(),
        ),
    }
}
pub fn derive(e: &Episode, s: &Settings) -> Derived {
    let c = &s.series[&e.series];
    let title = if e.series == "main" {
        format!(
            "{} (Ep. {})",
            if e.title.is_empty() {
                "Untitled episode"
            } else {
                &e.title
            },
            e.number.unwrap_or(1)
        )
    } else if e.title.is_empty() {
        "Untitled episode".into()
    } else {
        e.title.clone()
    };
    let filename = if e.title.trim().is_empty() {
        format!("draft-{}.mp3", e.id)
    } else {
        let stem = e.title.trim().trim_end_matches(".mp3");
        let stem = if e.series == "main" {
            format!("{} (Ep. {})", stem, e.number.unwrap_or(1))
        } else {
            stem.to_owned()
        };
        format!("{}.mp3", stem.replace(['/', '\\', '\0'], "-"))
    };
    let generated_slug = match e.series.as_str() {
        "main" => e.number.map(|n| n.to_string()).unwrap_or_default(),
        "parsha" => slug(&format!("{} {}", e.parsha, e.year)),
        _ => slug(&e.title),
    };
    let boilerplate = c
        .description_template
        .replace("{title}", &e.title)
        .replace(
            "{number}",
            &e.number.map(|n| n.to_string()).unwrap_or_default(),
        )
        .replace("{parsha}", &e.parsha)
        .replace("{year}", &e.year.to_string());
    let description = e.description_override.clone().unwrap_or_else(|| {
        [
            if c.sponsorship {
                e.sponsorship.trim()
            } else {
                ""
            },
            e.show_notes.trim(),
            boilerplate.as_str(),
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
    });
    Derived {
        title,
        slug: e.slug_override.clone().unwrap_or(generated_slug),
        object_name: format!("{}{}", c.directory, filename),
        suggested_audio_url: format!("{}{}", c.prefix, encode_filename(&filename)),
        filename,
        description,
        squarespace_blurb: if e.series == "main" {
            [e.sponsorship.trim(), c.videographer_credit.trim()]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n\n")
        } else {
            String::new()
        },
        audio_url: e
            .remote
            .get("audio")
            .map(|r| r.url.clone())
            .unwrap_or_default(),
        youtube_url: e
            .remote
            .get("youtube")
            .map(|r| format!("https://www.youtube.com/watch?v={}", r.id))
            .unwrap_or_default(),
        schedule_error: publication(&e.date, &e.time, &e.timezone).err(),
    }
}
pub fn view(e: Episode, s: &Settings) -> EpisodeView {
    let computed = derive(&e, s);
    EpisodeView {
        squarespace: crate::integrations::squarespace_plan::plan(&e, s, &computed),
        torah: torah_preview(&e, s),
        episode: e,
        computed,
    }
}
pub fn fingerprint(value: &impl Serialize) -> String {
    use sha2::{Digest, Sha256};
    format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(value).expect("serializable state"))
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn defaults_and_urls() {
        let s = Settings::default();
        for (id, tracking) in [
            ("main", "rabbi_orlofsky_show"),
            ("parsha", "3131462"),
            ("qa", "3956213"),
        ] {
            let mut e = Episode::new(id, Some(12), &s.timezone).unwrap();
            e.title = "A + B שלום".into();
            let d = derive(&e, &s);
            assert!(d.suggested_audio_url.contains(tracking));
            let suffix = if id == "main" { "+%28Ep.+12%29" } else { "" };
            assert!(d
                .suggested_audio_url
                .ends_with(&format!("A+%2B+B+%D7%A9%D7%9C%D7%95%D7%9D{suffix}.mp3")));
        }
    }
    #[test]
    fn timezones() {
        assert_eq!(
            publication("2026-12-15", "09:00", "America/New_York")
                .unwrap()
                .unwrap(),
            "2026-12-15T14:00:00Z"
        );
        assert_eq!(
            publication("2026-07-15", "09:00", "America/New_York")
                .unwrap()
                .unwrap(),
            "2026-07-15T13:00:00Z"
        );
        assert!(publication("2026-03-08", "02:30", "America/New_York").is_err());
        assert!(publication("2026-11-01", "01:30", "America/New_York").is_err());
    }
    #[test]
    fn descriptions_and_overrides() {
        let mut s = Settings::default();
        s.series.get_mut("main").unwrap().description_template = "{title}\nEpisode {number}".into();
        let mut e = Episode::new("main", Some(17), &s.timezone).unwrap();
        e.title = "Faith".into();
        e.sponsorship = "Dedicated to learning".into();
        assert_eq!(
            derive(&e, &s).description,
            "Dedicated to learning\n\nFaith\nEpisode 17"
        );
        e.description_override = Some("Custom\nMultiline".into());
        e.slug_override = Some("custom".into());
        e.title = "Changed".into();
        assert_eq!(derive(&e, &s).description, "Custom\nMultiline");
        assert_eq!(derive(&e, &s).slug, "custom");
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, TS)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
#[ts(export, export_to = "../../src/types/")]
pub struct TorahConfig {
    #[ts(type = "number")]
    pub speaker: i64,
    #[ts(type = "number | null")]
    pub series: Option<i64>,
    #[ts(type = "number")]
    pub category: i64,
    #[ts(type = "number | null")]
    pub subcategory: Option<i64>,
    #[ts(type = "number")]
    pub language: i64,
    #[ts(type = "number[]")]
    pub projects: Vec<i64>,
    pub should_apply_watermark: bool,
    pub should_be_hd: bool,
    pub should_skip_intro: bool,
}
impl Default for TorahConfig {
    fn default() -> Self {
        Self {
            speaker: 256,
            series: None,
            category: 102,
            subcategory: None,
            language: 1,
            projects: vec![1],
            should_apply_watermark: true,
            should_be_hd: false,
            should_skip_intro: false,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../src/types/")]
pub struct TorahSnapshot {
    pub title: String,
    pub description: String,
    pub publication: Option<String>,
    pub recorded_at: Option<String>,
    pub timezone: String,
    pub config: TorahConfig,
    pub upload_id: String,
    pub drive_video_id: String,
    pub thumbnail: Media,
}
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../src/types/")]
pub struct TorahSubmission {
    pub snapshot: TorahSnapshot,
    pub stage: String,
    pub lecture_id: Option<String>,
    pub requested_at: String,
    pub submitted_at: Option<String>,
}
#[derive(Clone, Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../src/types/")]
pub struct TorahPreview {
    pub ready: bool,
    pub reasons: Vec<String>,
    pub changed_fields: Vec<String>,
    pub title: String,
    pub description: String,
    pub publication: Option<String>,
    pub stage: String,
    pub lecture_id: Option<String>,
}

pub fn default_torah_config(series: &str) -> TorahConfig {
    let mut config = TorahConfig::default();
    if series == "parsha" {
        config.category = 23;
    }
    if series == "qa" {
        config.series = Some(937);
        config.category = 102;
    }
    config
}
pub fn effective_torah_config(e: &Episode, s: &Settings) -> Result<TorahConfig> {
    // Merge omitted fields with the same series defaults shown by the editor.
    // Older saved configurations can predate the Q&A category default.
    let raw = s.series[&e.series].torah_config.trim();
    let saved: serde_json::Value = if raw.is_empty() {
        serde_json::json!({})
    } else {
        serde_json::from_str(raw)
            .map_err(|_| "Configure Torah Anytime speaker and topic defaults in Settings.")?
    };
    let fields = saved
        .as_object()
        .ok_or("Torah Anytime configuration must be a JSON object.")?;
    let mut merged = serde_json::to_value(default_torah_config(&e.series))
        .map_err(|_| "Cannot prepare Torah Anytime defaults")?;
    merged.as_object_mut().unwrap().extend(fields.clone());
    // Zero was the old unset topic default, never a valid user selection.
    if merged["category"] == 0 {
        merged["category"] = serde_json::json!(default_torah_config(&e.series).category);
    }
    let mut config: TorahConfig = serde_json::from_value(merged)
        .map_err(|_| "Configure Torah Anytime speaker and topic defaults in Settings.")?;
    if let Some(category) = e.torah_category {
        config.category = category;
        config.subcategory = e.torah_subcategory;
    } else if e.torah_subcategory.is_some() {
        return Err("Choose a topic before selecting a subtopic.".into());
    }
    if e.torah_category.is_none() && config.category == 23 && config.subcategory.is_none() {
        config.subcategory = crate::torah_topics::guess_parsha(if e.parsha.trim().is_empty() {
            &e.title
        } else {
            &e.parsha
        });
    }
    crate::torah_topics::validate(config.category, config.subcategory)?;
    Ok(config)
}
pub fn torah_publication(e: &Episode) -> Option<String> {
    e.publish_at.clone().filter(|when| {
        e.submitted.is_none()
            || chrono::DateTime::parse_from_rfc3339(when).is_ok_and(|time| time > Utc::now())
    })
}
pub fn torah_snapshot(e: &Episode, s: &Settings) -> Result<TorahSnapshot> {
    if !s.series[&e.series].enabled.iter().any(|p| p == "torah") {
        return Err("Torah Anytime is disabled for this series.".into());
    }
    if e.title.trim().is_empty() {
        return Err("Enter an episode title.".into());
    }
    let config = effective_torah_config(e, s)?;
    if config.series.is_some_and(|id| id <= 0)
        || config.speaker <= 0
        || config.category <= 0
        || config.language <= 0
        || config.projects.is_empty()
        || config.projects.iter().any(|v| *v <= 0)
    {
        return Err("Set valid speaker, category, language, and project identifiers in Torah Anytime configuration.".into());
    }
    if !e.date.is_empty() && e.publish_at.is_none() {
        return Err("Choose a valid publication date, time, and timezone.".into());
    }
    let video = e
        .remote
        .get("driveVideo")
        .filter(|r| r.verified && r.shared && r.deleted_at.is_none())
        .ok_or("Wait for the Google Drive video and sharing verification.")?;
    if e.media
        .get("video")
        .is_some_and(|media| media.identity != video.identity)
    {
        return Err("Wait for the selected replacement video to finish uploading to Drive.".into());
    }
    if let Some(when) = &e.publish_at {
        if e.submitted.is_none()
            && chrono::DateTime::parse_from_rfc3339(when)
                .map(|time| time.timestamp() <= Utc::now().timestamp())
                .unwrap_or(true)
        {
            return Err("Choose a future native publication time, or clear the date to submit for immediate processing.".into());
        }
    }
    let upload = e
        .remote
        .get("torahUpload")
        .filter(|r| r.verified && r.identity == video.id)
        .ok_or("Wait for Torah Anytime to finish importing the Drive video.")?;
    if e.submitted.is_some()
        && !torah_changed_fields(e, s).is_empty()
        && upload.object_name
            != crate::integrations::torah_workflow::ingest_fingerprint(e, s).unwrap_or_default()
    {
        return Err("Wait for Torah Anytime to import the edited episode from Drive.".into());
    }
    let thumbnail = e
        .media
        .get("thumbnail")
        .ok_or("Select a thumbnail before submitting.")?
        .clone();
    let thumb = e
        .remote
        .get("driveThumbnail")
        .filter(|r| r.verified && r.deleted_at.is_none() && r.identity == thumbnail.identity)
        .ok_or("Wait for the Drive thumbnail upload.")?;
    if thumb.id.is_empty() {
        return Err("The Drive thumbnail has no remote identifier.".into());
    }
    let recorded_at = publication(&e.date, &e.time, &e.timezone)?;
    let d = derive(e, s);
    Ok(TorahSnapshot {
        title: e.title.trim().to_owned(),
        description: d.description,
        publication: torah_publication(e),
        recorded_at,
        timezone: e.timezone.clone(),
        config,
        upload_id: upload.id.clone(),
        drive_video_id: video.id.clone(),
        thumbnail,
    })
}
pub fn torah_changed_fields(e: &Episode, s: &Settings) -> Vec<String> {
    let d = derive(e, s);
    let mut changes = Vec::new();
    if let Some(submission) = &e.torah_submission {
        let old = &submission.snapshot;
        for (field, changed) in [
            ("title", e.title.trim() != old.title),
            ("description", d.description != old.description),
            (
                "publication",
                e.publish_at != old.publication && torah_publication(e) != old.publication,
            ),
            ("timezone", e.timezone != old.timezone),
            (
                "video",
                e.remote.get("driveVideo").map(|r| &r.id) != Some(&old.drive_video_id)
                    || e.media.get("video").is_some_and(|m| {
                        e.remote
                            .get("driveVideo")
                            .is_none_or(|r| r.identity != m.identity)
                    }),
            ),
            (
                "thumbnail",
                e.media.get("thumbnail").map(|m| &m.identity) != Some(&old.thumbnail.identity),
            ),
            (
                "recorded time",
                publication(&e.date, &e.time, &e.timezone).ok().flatten() != old.recorded_at,
            ),
            (
                "configuration",
                effective_torah_config(e, s).ok().as_ref() != Some(&old.config),
            ),
        ] {
            if changed {
                changes.push(field.into())
            }
        }
    }
    changes
}
pub fn torah_preview(e: &Episode, s: &Settings) -> TorahPreview {
    let d = derive(e, s);
    let snapshot = torah_snapshot(e, s);
    let mut reasons = Vec::new();
    if e.torah_submission.is_none() {
        if let Err(error) = &snapshot {
            reasons.push(error.clone())
        }
    }
    if e.submitted.is_some() && e.torah_submission.is_none() {
        reasons.push("The existing lecture ID and submission snapshot are missing. Inspect Torah Anytime before replacing it.".into());
    }
    let changes = torah_changed_fields(e, s);
    if let Some(submission) = &e.torah_submission {
        if submission.stage == "Submitted" {
            if changes.is_empty() {
                reasons.push(
                    "This episode has already been submitted. Edit it to prepare a replacement."
                        .into(),
                );
            }
            if submission.lecture_id.is_none() {
                reasons.push("The existing lecture ID is missing. Inspect Torah Anytime before replacing it.".into());
            }
            if let Err(error) = &snapshot {
                reasons.push(error.clone());
            }
        } else {
            reasons.push("A submission is already authorized. Resume its existing operation instead of submitting again.".into());
        }
    }
    TorahPreview {
        ready: reasons.is_empty(),
        reasons,
        changed_fields: changes,
        title: e.title.trim().to_owned(),
        description: d.description,
        publication: torah_publication(e),
        stage: e
            .torah_submission
            .as_ref()
            .map(|s| s.stage.clone())
            .unwrap_or_else(|| {
                if e.remote.get("torahUpload").is_some_and(|r| r.verified) {
                    "Ready for review".into()
                } else {
                    "Waiting for ingestion".into()
                }
            }),
        lecture_id: e
            .torah_submission
            .as_ref()
            .and_then(|s| s.lecture_id.clone()),
    }
}

#[cfg(test)]
mod inherited_torah_defaults_tests {
    use super::*;
    #[test]
    fn series_topic_defaults_match_their_content() {
        for (series, category) in [("main", 102), ("qa", 102), ("parsha", 23)] {
            let mut settings = Settings::default();
            let episode = Episode::new(series, None, "UTC").unwrap();
            for raw in ["", "{}", r#"{"category":0}"#] {
                settings.series.get_mut(series).unwrap().torah_config = raw.into();
                assert_eq!(
                    effective_torah_config(&episode, &settings)
                        .unwrap()
                        .category,
                    category
                );
            }
            settings.series.get_mut(series).unwrap().torah_config = r#"{"category":8}"#.into();
            assert_eq!(
                effective_torah_config(&episode, &settings)
                    .unwrap()
                    .category,
                8
            );
        }
    }
    #[test]
    fn legacy_qa_config_uses_the_category_shown_in_the_editor() {
        let mut s = Settings::default();
        let mut e = Episode::new("qa", None, "UTC").unwrap();
        for raw in ["", "{}", r#"{"speaker":256,"series":937}"#] {
            s.series.get_mut("qa").unwrap().torah_config = raw.into();
            assert_eq!(effective_torah_config(&e, &s).unwrap().category, 102);
        }
        e.torah_category = Some(8);
        assert_eq!(effective_torah_config(&e, &s).unwrap().category, 8);
        e.torah_category = None;
        s.series.get_mut("qa").unwrap().torah_config = r#"{"category":0}"#.into();
        assert_eq!(effective_torah_config(&e, &s).unwrap().category, 102);
    }
}

#[cfg(test)]
mod hebrew_year_tests {
    use super::*;
    #[test]
    fn year_changes_on_rosh_hashanah() {
        for (date, expected) in [
            ("2026-09-11", 5786),
            ("2026-09-12", 5787),
            ("2026-12-27", 5787),
            ("2027-01-01", 5787),
            ("2027-10-01", 5787),
            ("2027-10-02", 5788),
        ] {
            assert_eq!(hebrew_year(date.parse().unwrap()), expected, "{date}");
        }
    }
    #[test]
    fn parsha_defaults_and_saved_unset_topics() {
        let mut settings = Settings::default();
        let mut episode = Episode::new("parsha", None, "America/New_York").unwrap();
        episode.title = "Parshas Breishis".into();
        settings.series.get_mut("parsha").unwrap().torah_config = r#"{"category":0}"#.into();
        let config = effective_torah_config(&episode, &settings).unwrap();
        assert_eq!((config.category, config.subcategory), (23, Some(45)));
        episode.torah_category = Some(23);
        episode.torah_subcategory = Some(46);
        assert_eq!(
            effective_torah_config(&episode, &settings)
                .unwrap()
                .subcategory,
            Some(46)
        );
    }
}
