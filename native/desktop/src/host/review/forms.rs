//! Questions and MCP forms share position-based drafts. Only the adapter
//! knows the host's field keys and enum values.
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize, PartialEq, Eq)]
pub(crate) struct Variant {
    pub label: String,
    pub description: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum FieldKind {
    Text,
    Email,
    Uri,
    Date,
    DateTime,
    Number,
    Integer,
    Boolean,
    Choice,
    Choices,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
pub(crate) struct Field {
    #[serde(rename = "type")]
    pub kind: FieldKind,
    pub required: bool,
    pub min: Option<String>,
    pub max: Option<String>,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Question {
    pub header: String,
    pub question: String,
    pub multi_select: bool,
    pub allows_text: bool,
    pub secret: bool,
    pub options: Vec<Variant>,
    pub field: Option<Field>,
}

// Answers, notes and their envelopes deliberately have no Debug implementation.
#[derive(Serialize)]
pub(crate) struct Answer {
    pub question: usize,
    pub choices: Vec<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

#[derive(Serialize)]
#[serde(untagged)]
pub(crate) enum Reply {
    Option {
        option: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
    Questions {
        answers: Vec<Answer>,
    },
    Form {
        option: String,
        fields: Vec<Answer>,
    },
}

pub(super) fn note_text(text: &str) -> Result<Option<String>, &'static str> {
    let text = text.trim();
    if text.encode_utf16().count() > 4_000 || text.contains('\0') {
        return Err("invalid_permission_note");
    }
    Ok((!text.is_empty()).then(|| text.to_owned()))
}

impl Question {
    pub(crate) fn required(&self) -> bool {
        self.field.as_ref().is_some_and(|f| f.required)
    }

    pub(super) fn answer(
        &self,
        question: usize,
        choices: &[usize],
        text: &str,
    ) -> Result<Option<Answer>, &'static str> {
        let text = text.trim();
        let count = choices.len() + usize::from(!text.is_empty());
        if count == 0 {
            return if self.required() {
                Err("permission_field_required")
            } else {
                Ok(None)
            };
        }
        if (!self.multi_select && count > 1)
            || (!self.allows_text && !text.is_empty())
            || choices.len() > 100
            || choices.iter().any(|&i| i >= self.options.len())
            || choices.windows(2).any(|pair| pair[0] >= pair[1])
            || text.contains('\0')
        {
            return Err("invalid_permission_answers");
        }
        if text.encode_utf16().count() > 10_000 {
            return Err("permission_answer_too_long");
        }
        Ok(Some(Answer {
            question,
            choices: choices.to_vec(),
            text: (!text.is_empty()).then(|| text.to_owned()),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn question() -> Question {
        serde_json::from_value(serde_json::json!({
            "header": "Plan", "question": "Select", "multiSelect": false,
            "allowsText": true, "secret": false,
            "options": [{"label":"A"}, {"label":"B"}]
        }))
        .unwrap()
    }

    #[test]
    fn skips_do_not_shift_answer_positions_or_grant_permission() {
        let mut ask = question();
        assert!(ask.answer(0, &[], "   ").unwrap().is_none());
        assert!(ask.answer(1, &[0], "also text").is_err());
        assert!(ask.answer(1, &[2], "").is_err());
        ask.multi_select = true;
        assert!(ask.answer(1, &[0, 0], "").is_err());
        let answers = vec![ask.answer(1, &[0, 1], "  补充 ").unwrap().unwrap()];
        assert_eq!(
            serde_json::to_value(Reply::Questions { answers }).unwrap(),
            serde_json::json!({"answers":[{"question":1,"choices":[0,1],"text":"补充"}]})
        );
        ask.allows_text = false;
        assert!(ask.answer(1, &[], "text").is_err());
        ask.field = Some(Field {
            kind: FieldKind::Choices,
            required: true,
            min: None,
            max: None,
        });
        assert!(ask.answer(1, &[], "").is_err());
    }

    #[test]
    fn text_limits_match_the_host_in_utf16_units() {
        let ask = question();
        assert!(ask.answer(0, &[], &"😀".repeat(5_000)).is_ok());
        assert!(ask.answer(0, &[], &"😀".repeat(5_001)).is_err());
        assert!(note_text(&"😀".repeat(2_000)).is_ok());
        assert!(note_text(&"😀".repeat(2_001)).is_err());
        assert!(note_text("\0").is_err());
        assert_eq!(note_text(" \n ").unwrap(), None);
    }
}
