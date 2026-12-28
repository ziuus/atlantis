//! Desktop-entry ranking. No application launching, filesystem or desktop I/O.
#![allow(dead_code)]
use crate::launcher_input::QUERY_LIMIT;
const FIELD_LIMIT: usize = 512;

#[derive(Clone, Debug, Default)]
pub(crate) struct SearchTerms {
    name: String,
    id: String,
    hints: String,
    comment: String,
}

pub(crate) struct Query {
    phrase: String,
    blank: bool,
}

pub(crate) type Score = (u8, u16);

impl Query {
    pub(crate) fn new(raw: &str) -> Self {
        let raw = raw.trim();
        let lower: String = raw
            .chars()
            .take(QUERY_LIMIT)
            .flat_map(char::to_lowercase)
            .collect();
        Self {
            phrase: normalize(
                lower.strip_suffix(".desktop").unwrap_or(&lower),
                QUERY_LIMIT,
            ),
            blank: raw.is_empty(),
        }
    }
}

fn normalize(raw: &str, limit: usize) -> String {
    let mut result = String::new();
    let mut space_pending = false;
    for c in raw.chars().take(limit) {
        if c.is_alphanumeric() {
            if space_pending && !result.is_empty() {
                result.push(' ');
            }
            result.extend(c.to_lowercase());
            space_pending = false;
        } else {
            space_pending = true;
        }
    }
    result
}

fn word_match(haystack: &str, needle: &str) -> u16 {
    haystack
        .split_ascii_whitespace()
        .map(|word| {
            if word == needle {
                3
            } else if word.starts_with(needle) {
                2
            } else if word.contains(needle) {
                1
            } else {
                0
            }
        })
        .max()
        .unwrap_or(0)
}

impl SearchTerms {
    pub(crate) fn new(name: &str, generic: &str, keywords: &str, comment: &str) -> Self {
        Self {
            name: normalize(name, FIELD_LIMIT),
            id: String::new(),
            hints: format!(
                "{} {}",
                normalize(generic, FIELD_LIMIT),
                normalize(keywords, FIELD_LIMIT)
            ),
            comment: normalize(comment, FIELD_LIMIT),
        }
    }

    pub(crate) fn set_id(&mut self, id: &str) {
        self.id = normalize(id.strip_suffix(".desktop").unwrap_or(id), FIELD_LIMIT);
    }

    pub(crate) fn sort_name(&self) -> &str {
        &self.name
    }

    pub(crate) fn score(&self, query: &Query) -> Option<Score> {
        if query.blank {
            return Some((0, 0));
        }
        if query.phrase.is_empty() {
            return None;
        }
        if self.name == query.phrase {
            return Some((5, 0));
        }
        if self.id == query.phrase {
            return Some((4, 0));
        }
        let mut all_in_name = true;
        let mut sum = 0;
        for word in query.phrase.split_ascii_whitespace() {
            let name = word_match(&self.name, word);
            let id = word_match(&self.id, word);
            let hints = word_match(&self.hints, word);
            let comment = word_match(&self.comment, word);
            all_in_name &= name >= 2;
            let weight = [
                if name > 0 { name + 4 } else { 0 },
                if id > 0 { id + 2 } else { 0 },
                if hints > 0 { hints + 2 } else { 0 },
                comment,
            ]
            .into_iter()
            .max()
            .unwrap_or(0);
            if weight == 0 {
                return None;
            }
            sum += weight;
        }
        let tier = if self.name.starts_with(&query.phrase) {
            3
        } else if all_in_name {
            2
        } else {
            1
        };
        Some((tier, sum))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_unicode_case_and_common_desktop_id_punctuation() {
        let mut terms = SearchTerms::new("Éditeur", "", "", "");
        terms.set_id("org.example.Aurora-Editor.desktop");
        assert!(terms.score(&Query::new("  ÉDITEUR ")).is_some());
        assert!(terms
            .score(&Query::new("org.example.aurora-editor.DESKTOP"))
            .is_some());
        assert!(terms.score(&Query::new("aurora")).is_some());
        assert!(terms.score(&Query::new("desktop")).is_none());
        assert!(terms.score(&Query::new("! . ;")).is_none());
    }
}
