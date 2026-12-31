use super::{artifact_matches_search, ArtifactPresentation};
use crate::domain::{ByteCount, Completeness};
use std::time::{Duration, SystemTime};

pub(crate) fn bytes(value: &str) -> Option<u64> {
    let split = value.find(|c: char| !c.is_ascii_digit())?;
    let (number, unit) = value.split_at(split);
    let scale = match unit.to_ascii_lowercase().as_str() {
        "b" => 1,
        "kib" => 1 << 10,
        "mib" => 1 << 20,
        "gib" => 1 << 30,
        "tib" => 1 << 40,
        _ => return None,
    };
    number.parse::<u64>().ok()?.checked_mul(scale)
}

enum Condition {
    Size(u64),
    Age(Duration),
    Invalid,
}

pub(super) struct Query<'a> {
    text: Vec<&'a str>,
    conditions: Vec<Condition>,
}

impl<'a> Query<'a> {
    pub fn parse(query: &'a str) -> Self {
        let mut text = Vec::new();
        let mut conditions = Vec::new();
        for word in query.split_whitespace() {
            let lower = word.to_ascii_lowercase();
            let condition = if lower.starts_with("size:") {
                lower
                    .strip_prefix("size:>")
                    .and_then(bytes)
                    .map(Condition::Size)
            } else if lower.starts_with("age:") {
                lower
                    .strip_prefix("age:>")
                    .and_then(|s| s.strip_suffix('d'))
                    .filter(|n| n.bytes().all(|b| b.is_ascii_digit()))
                    .and_then(|n| n.parse::<u64>().ok())
                    .and_then(|n| n.checked_mul(86400))
                    .map(|seconds| Condition::Age(Duration::from_secs(seconds)))
            } else {
                text.push(word);
                continue;
            };
            conditions.push(condition.unwrap_or(Condition::Invalid));
        }
        let text = if conditions.is_empty() {
            vec![query]
        } else {
            text
        };
        Self { text, conditions }
    }

    pub fn matches(&self, item: &ArtifactPresentation, now: SystemTime) -> bool {
        self.conditions.iter().all(|condition| match condition {
            Condition::Size(n) => matches!(item.artifact.size,ByteCount::Exact(bytes) if bytes>*n),
            Condition::Age(limit) => {
                let mtime = &item.artifact.latest_modified;
                mtime.completeness == Completeness::Complete
                    && mtime
                        .value
                        .and_then(|t| now.duration_since(t).ok())
                        .is_some_and(|age| age > *limit)
            }
            Condition::Invalid => false,
        }) && self
            .text
            .iter()
            .all(|word| artifact_matches_search(item, word))
    }
}
