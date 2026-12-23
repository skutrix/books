//! What a reviewer asks the owner when it cannot decide, and what each answer does.

use serde::{Deserialize, Serialize};

use crate::{CoreError, CoreResult};

/// One answer the owner can pick. With neither field set, it posts the proposal as it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    pub label: String,
    /// Post it to this account instead of the proposed one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<i64>,
    /// Post nothing: hand the proposal back to the agents with this answer.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub send_back: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    pub text: String,
    /// Empty when the answer has to be written.
    pub choices: Vec<Choice>,
}

impl Question {
    pub fn validate(&self) -> CoreResult<()> {
        let bad = |m: &str| Err(CoreError::Invalid(m.into()));
        if self.text.trim().is_empty() {
            return bad("a question is required: ask the owner one thing, in one sentence");
        }
        if self.choices.len() == 1 || self.choices.len() > 5 {
            return bad("give two to five choices, or none when the owner has to write the answer");
        }
        for (i, c) in self.choices.iter().enumerate() {
            if c.label.trim().is_empty() || c.label.chars().count() > 120 {
                return bad("every choice needs a label of at most 120 characters");
            }
            if c.send_back && c.account_id.is_some() {
                return bad("a choice either posts to an account or sends the proposal back, not both");
            }
            if self.choices[..i].iter().any(|o| o.label.trim().eq_ignore_ascii_case(c.label.trim())) {
                return bad("two choices have the same label");
            }
            if !c.send_back && self.choices[..i].iter().any(|o| !o.send_back && o.account_id == c.account_id) {
                return bad("two choices would post the same thing; combine them, or use send_back for one that needs a different entry");
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn choice(label: &str, account_id: Option<i64>, send_back: bool) -> Choice {
        Choice { label: label.into(), account_id, send_back }
    }

    #[test]
    fn choices_must_be_distinct_answers() {
        let ask = |choices| Question { text: "Which?".into(), choices }.validate().is_ok();
        assert!(ask(vec![]));
        assert!(ask(vec![choice("API", None, false), choice("ChatGPT", Some(6), false), choice("A loan", None, true), choice("Private", None, true)]));
        assert!(!ask(vec![choice("API", None, false)]));
        assert!(!ask(vec![choice("API", None, false), choice("api ", Some(6), false)]));
        assert!(!ask(vec![choice("API", None, false), choice("Yes", None, false)]));
        assert!(!ask(vec![choice("API", None, false), choice("Both", Some(6), true)]));
        assert!(Question { text: " ".into(), choices: vec![] }.validate().is_err());
    }
}
