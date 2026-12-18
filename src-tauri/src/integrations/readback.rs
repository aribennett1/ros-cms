use serde_json::Value;

pub fn numeric_id(value: &Value) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_str()?.parse().ok())
        .or_else(|| {
            value
                .as_f64()
                .filter(|v| v.is_finite() && v.fract() == 0.0 && v.abs() < 9_007_199_254_740_992.0)
                .map(|v| v as i64)
        })
        .or_else(|| value.get("id").and_then(numeric_id))
}
pub fn same_instant(a: &str, b: &str) -> bool {
    chrono::DateTime::parse_from_rfc3339(a)
        .ok()
        .zip(chrono::DateTime::parse_from_rfc3339(b).ok())
        .is_some_and(|(a, b)| a.timestamp() == b.timestamp())
}
// JSON servers can serialize integral fields as floating-point numbers.
// Preserve every field and array position while comparing equivalent numbers.
pub fn first_difference(expected: &Value, actual: &Value, path: &str) -> Option<String> {
    match (expected, actual) {
        (Value::Number(a), Value::Number(b)) if a.as_f64() == b.as_f64() => None,
        (Value::Object(a), Value::Object(b)) => {
            for (key, value) in a {
                let next = format!("{path}.{key}");
                match b.get(key) {
                    Some(other) => {
                        if let Some(diff) = first_difference(value, other, &next) {
                            return Some(diff);
                        }
                    }
                    None => return Some(next),
                }
            }
            b.keys()
                .find(|key| !a.contains_key(*key))
                .map(|key| format!("{path}.{key}"))
        }
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => a
            .iter()
            .zip(b)
            .enumerate()
            .find_map(|(i, (a, b))| first_difference(a, b, &format!("{path}[{i}]"))),
        _ if expected == actual => None,
        _ => Some(path.into()),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn representation_differences_do_not_hide_real_changes() {
        assert_eq!(numeric_id(&json!({"id":"937"})), Some(937));
        assert!(same_instant(
            "2026-12-22T14:00:00Z",
            "2026-12-22T09:00:00.797-05:00"
        ));
        assert!(!same_instant(
            "2026-12-22T14:00:00Z",
            "2026-12-22T14:00:01Z"
        ));
        assert!(first_difference(&json!({"span":12}), &json!({"span":12.0}), "layout").is_none());
        assert_eq!(
            first_difference(
                &json!({"text":"wanted"}),
                &json!({"text":"wrong"}),
                "layout"
            ),
            Some("layout.text".into())
        );
    }
}
