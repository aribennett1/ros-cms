//! Public category IDs from the user's TAT Scraper/topics.json snapshot.
use crate::domain::Result;
use serde::Deserialize;
use std::sync::OnceLock;
#[derive(Deserialize)]
pub struct Topic {
    pub id: i64,
    pub name: String,
    pub subtopics: Vec<Subtopic>,
}
#[derive(Deserialize)]
pub struct Subtopic {
    pub id: i64,
    pub name: String,
}
pub fn catalog() -> &'static [Topic] {
    static TOPICS: OnceLock<Vec<Topic>> = OnceLock::new();
    TOPICS.get_or_init(|| {
        serde_json::from_str(include_str!("../../src/data/torah-topics.json"))
            .expect("bundled topic catalog must be valid")
    })
}
pub fn validate(category: i64, subcategory: Option<i64>) -> Result<()> {
    let topic = catalog()
        .iter()
        .find(|t| t.id == category)
        .ok_or("Choose a valid Torah Anytime topic from the dropdown.")?;
    if let Some(id) = subcategory {
        if !topic
            .subtopics
            .iter()
            .any(|s| s.id == id && !s.name.is_empty())
        {
            return Err(format!(
                "The selected subtopic does not belong to {}. Choose a subtopic again.",
                topic.name
            ));
        }
    }
    Ok(())
}
// Aliases copied from TAT Scraper/classifyTopicNew.gs (the maintained classifier).
// Only unambiguous textual Parsha matches are used; ambiguous titles remain unset.
pub fn guess_parsha(title: &str) -> Option<i64> {
    fn normalize(text: &str) -> String {
        text.to_lowercase()
            .chars()
            .filter(|c| !"'’‘`״׳".contains(*c))
            .map(|c| {
                if c.is_ascii_alphanumeric() || ('א'..='ת').contains(&c) {
                    c
                } else {
                    ' '
                }
            })
            .collect::<String>()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    }
    static ALIASES: OnceLock<std::collections::BTreeMap<String, Vec<String>>> = OnceLock::new();
    let aliases = ALIASES.get_or_init(|| {
        serde_json::from_str(include_str!("../../src/data/parsha-aliases.json")).unwrap()
    });
    let text = format!(" {} ", normalize(title));
    let mut hits: Vec<i64> = catalog()
        .iter()
        .find(|t| t.id == 23)?
        .subtopics
        .iter()
        .filter(|sub| {
            aliases
                .get(&sub.id.to_string())
                .into_iter()
                .flatten()
                .chain(std::iter::once(&sub.name))
                .any(|alias| text.contains(&format!(" {} ", normalize(alias))))
        })
        .map(|sub| sub.id)
        .collect();
    // A combined reading takes precedence over either of its components.
    for (combined, a, b) in [
        (224, 66, 67),
        (222, 71, 72),
        (100003, 73, 74),
        (223, 76, 77),
        (100082, 95, 96),
    ] {
        if hits.contains(&combined) {
            hits.retain(|id| *id != a && *id != b);
        }
    }
    if hits.len() == 1 {
        Some(hits[0])
    } else {
        None
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn guesses_only_unambiguous_parsha_names() {
        assert_eq!(guess_parsha("Parshas Breishis"), Some(45));
        assert_eq!(guess_parsha("Vayakhel-Pekudei"), Some(224));
        assert_eq!(guess_parsha("Noach and Lech Lecha"), None);
        assert_eq!(guess_parsha("Growing together"), None);
    }
    #[test]
    fn catalog_ids_and_parent_relationships_are_valid() {
        use std::collections::HashSet;
        let mut ids = HashSet::new();
        let mut children = HashSet::new();
        assert_eq!(catalog().len(), 68);
        for topic in catalog() {
            assert!(topic.id > 0 && ids.insert(topic.id) && !topic.name.is_empty());
            for sub in &topic.subtopics {
                assert!(sub.id > 0 && children.insert(sub.id) && !sub.name.is_empty());
                assert!(validate(topic.id, Some(sub.id)).is_ok());
            }
        }
        assert_eq!(children.len(), 290);
        assert!(validate(8, Some(27)).is_ok());
        assert!(validate(23, Some(27)).is_err());
        assert!(validate(102, None).is_ok());
        assert!(validate(-1, None).is_err());
    }
}
