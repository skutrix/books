//! Deterministic categorization rules: a description substring maps to an account.

use serde::{Deserialize, Serialize};

use crate::{invalid, CoreResult};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleDraft {
    /// Case-insensitive substring of the bank description.
    pub pattern: String,
    pub account_id: i64,
    #[serde(default)]
    pub memo: String,
}

impl RuleDraft {
    pub fn validate(&self) -> CoreResult<()> {
        if normalize(&self.pattern).len() < 3 {
            return invalid("a rule pattern needs at least 3 characters");
        }
        Ok(())
    }
}

pub fn normalize(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ").to_uppercase()
}

/// Returns the index of the matching rule. The longest pattern wins, so a
/// specific rule beats a general one; ties go to the earliest rule.
pub fn best_match<'a>(description: &str, patterns: impl IntoIterator<Item = &'a str>) -> Option<usize> {
    let haystack = normalize(description);
    let mut best: Option<(usize, usize)> = None;
    for (i, pattern) in patterns.into_iter().enumerate() {
        let needle = normalize(pattern);
        if !needle.is_empty() && haystack.contains(&needle) && best.is_none_or(|(_, len)| needle.len() > len) {
            best = Some((i, needle.len()));
        }
    }
    best.map(|(i, _)| i)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn longest_pattern_wins_and_case_is_ignored() {
        let rules = ["google", "GOOGLE *CLOUD", "cloudflare"];
        assert_eq!(best_match("Google  *Cloud 4f2a", rules), Some(1));
        assert_eq!(best_match("GOOGLE WORKSPACE", rules), Some(0));
        assert_eq!(best_match("CLOUDFLARE INC", rules), Some(2));
        assert_eq!(best_match("MICROSOFT", rules), None);
    }

    #[test]
    fn short_patterns_are_rejected() {
        assert!(RuleDraft { pattern: " a ".into(), account_id: 1, memo: String::new() }.validate().is_err());
        assert!(RuleDraft { pattern: "aws".into(), account_id: 1, memo: String::new() }.validate().is_ok());
    }
}
