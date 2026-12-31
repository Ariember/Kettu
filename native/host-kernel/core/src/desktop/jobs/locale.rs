//! Locale fallback helpers matching `src/shared/listing-locale.ts::pickLocalized`
//! and `src/shared/workflow.ts` (`workflowText`, `workflowShortName`, `stepName`,
//! `stepPrefixOf`, `outcomeName`).

use serde_json::{Map, Value};

#[derive(Clone, Debug, PartialEq, Eq)]
struct TagParts {
    canonical: String,
    language: String,
    script: String,
    region: Option<String>,
}

fn parse_tag(raw: &str) -> Option<TagParts> {
    let trimmed = raw.trim().replace('_', "-");
    if trimmed.is_empty() || trimmed.len() > 35 {
        return None;
    }
    let parts: Vec<&str> = trimmed.split('-').collect();
    let lang = parts.first()?;
    if !(2..=3).contains(&lang.len()) || !lang.bytes().all(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    let language = lang.to_ascii_lowercase();
    let mut script: Option<String> = None;
    let mut region: Option<String> = None;
    let mut idx = 1;
    if let Some(sub) = parts.get(idx)
        && sub.len() == 4
        && sub.bytes().all(|b| b.is_ascii_alphabetic())
    {
        let mut s = sub.to_ascii_lowercase();
        if let Some(first) = s.get_mut(0..1) {
            first.make_ascii_uppercase();
        }
        script = Some(s);
        idx += 1;
    }
    if let Some(sub) = parts.get(idx)
        && ((sub.len() == 2 && sub.bytes().all(|b| b.is_ascii_alphabetic()))
            || (sub.len() == 3 && sub.bytes().all(|b| b.is_ascii_digit())))
    {
        region = Some(sub.to_ascii_uppercase());
        idx += 1;
    }
    // Reject obviously malformed trailing subtags.
    for extra in &parts[idx..] {
        if extra.is_empty() || !extra.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return None;
        }
    }

    let mut canonical = language.clone();
    if let Some(s) = &script {
        canonical.push('-');
        canonical.push_str(s);
    }
    if let Some(r) = &region {
        canonical.push('-');
        canonical.push_str(r);
    }
    let maximized_script =
        script.unwrap_or_else(|| default_script(&language, region.as_deref()).to_owned());
    Some(TagParts {
        canonical,
        language,
        script: maximized_script,
        region,
    })
}

fn default_script(language: &str, region: Option<&str>) -> &'static str {
    match language {
        "zh" => match region {
            Some("TW" | "HK" | "MO") => "Hant",
            _ => "Hans",
        },
        "ja" => "Jpan",
        "ko" => "Kore",
        "ru" | "uk" | "bg" | "sr" => "Cyrl",
        "ar" | "fa" | "ur" => "Arab",
        "he" | "iw" => "Hebr",
        "hi" | "mr" | "ne" => "Deva",
        "th" => "Thai",
        "el" => "Grek",
        _ => "Latn",
    }
}

fn closest<'a>(
    candidates: &[(TagParts, &'a Map<String, Value>)],
    wanted_lang: &str,
    wanted_script: &str,
) -> Option<&'a Map<String, Value>> {
    let mut best: Option<(usize, &str, &'a Map<String, Value>)> = None;
    for (parts, entry) in candidates {
        if parts.language != wanted_lang {
            continue;
        }
        let rank = (if parts.script == wanted_script { 0 } else { 4 })
            + match parts.region.as_deref() {
                None => 0,
                Some("US") => 1,
                Some(_) => 2,
            };
        let better = match best {
            None => true,
            Some((best_rank, best_tag, _)) => {
                rank < best_rank || (rank == best_rank && parts.canonical.as_str() < best_tag)
            }
        };
        if better {
            best = Some((rank, parts.canonical.as_str(), *entry));
        }
    }
    best.map(|(_, _, entry)| entry)
}

pub(crate) fn pick_locale_entry<'a>(
    locales: Option<&'a Map<String, Value>>,
    locale: &str,
) -> Option<&'a Map<String, Value>> {
    let locales = locales?;
    if locale.trim().is_empty() {
        return None;
    }
    let mut candidates: Vec<(TagParts, &Map<String, Value>)> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (key, value) in locales {
        let Some(entry) = value.as_object() else {
            continue;
        };
        let Some(parts) = parse_tag(key) else {
            continue;
        };
        if seen.insert(parts.canonical.clone()) {
            candidates.push((parts, entry));
        }
    }
    if candidates.is_empty() {
        return None;
    }
    let wanted = parse_tag(locale);
    if let Some(ref w) = wanted {
        if let Some((_, entry)) = candidates
            .iter()
            .find(|(parts, _)| parts.canonical == w.canonical)
        {
            return Some(*entry);
        }
        if let Some(entry) = closest(&candidates, &w.language, &w.script) {
            return Some(entry);
        }
    }
    if wanted.as_ref().is_none_or(|w| w.language != "en")
        && let Some(entry) = closest(&candidates, "en", "Latn")
    {
        return Some(entry);
    }
    None
}

fn non_null_str<'a>(map: Option<&'a Map<String, Value>>, key: &str) -> Option<&'a str> {
    map?.get(key)?.as_str()
}

pub(crate) struct WorkflowLocalizedText {
    pub(crate) name: String,
    pub(crate) short_name: String,
    pub(crate) description: String,
    pub(crate) when: Option<String>,
}

pub(crate) fn workflow_text(workflow: &Map<String, Value>, locale: &str) -> WorkflowLocalizedText {
    let locales = workflow.get("locales").and_then(Value::as_object);
    let own = pick_locale_entry(locales, locale);
    let base_name = workflow
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let name = non_null_str(own, "name").unwrap_or(base_name).to_owned();
    let short_name = non_null_str(own, "shortName")
        .or_else(|| workflow.get("shortName").and_then(Value::as_str))
        .unwrap_or(&name)
        .to_owned();
    let description = non_null_str(own, "description")
        .or_else(|| workflow.get("description").and_then(Value::as_str))
        .unwrap_or_default()
        .to_owned();
    let when = non_null_str(own, "when")
        .or_else(|| workflow.get("when").and_then(Value::as_str))
        .map(str::to_owned);
    WorkflowLocalizedText {
        name,
        short_name,
        description,
        when,
    }
}

pub(crate) fn workflow_short_name(workflow: &Map<String, Value>, locale: &str) -> String {
    let locales = workflow.get("locales").and_then(Value::as_object);
    let own = pick_locale_entry(locales, locale);
    non_null_str(own, "shortName")
        .or_else(|| workflow.get("shortName").and_then(Value::as_str))
        .or_else(|| non_null_str(own, "name"))
        .or_else(|| workflow.get("name").and_then(Value::as_str))
        .unwrap_or_default()
        .trim()
        .to_owned()
}

pub(crate) fn step_name(workflow: &Map<String, Value>, step_id: &str, locale: &str) -> String {
    let locales = workflow.get("locales").and_then(Value::as_object);
    let own = pick_locale_entry(locales, locale);
    if let Some(name) = own
        .and_then(|o| o.get("steps"))
        .and_then(Value::as_object)
        .and_then(|m| m.get(step_id))
        .and_then(Value::as_str)
    {
        return name.to_owned();
    }
    if let Some(steps) = workflow.get("steps").and_then(Value::as_array) {
        for step in steps {
            if step.get("id").and_then(Value::as_str) == Some(step_id)
                && let Some(name) = step.get("name").and_then(Value::as_str)
            {
                return name.to_owned();
            }
        }
    }
    step_id.to_owned()
}

pub(crate) fn step_prefix_of(workflow: &Map<String, Value>, step_id: &str, locale: &str) -> String {
    let locales = workflow.get("locales").and_then(Value::as_object);
    let own = pick_locale_entry(locales, locale);
    if let Some(prefix) = own
        .and_then(|o| o.get("prefixes"))
        .and_then(Value::as_object)
        .and_then(|m| m.get(step_id))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return prefix.to_owned();
    }
    let steps = workflow.get("steps").and_then(Value::as_array);
    let found = steps.and_then(|arr| {
        arr.iter()
            .enumerate()
            .find(|(_, s)| s.get("id").and_then(Value::as_str) == Some(step_id))
    });
    if let Some((_, step)) = found
        && let Some(prefix) = step
            .get("prefix")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        return prefix.to_owned();
    }
    let label = step_name(workflow, step_id, locale);
    match found {
        Some((idx, _)) => format!("{:02} {label}", idx + 1),
        None => label,
    }
}

pub(crate) fn outcome_name(
    workflow: &Map<String, Value>,
    step_id: &str,
    outcome: &str,
    locale: &str,
) -> String {
    let locales = workflow.get("locales").and_then(Value::as_object);
    let own = pick_locale_entry(locales, locale);
    own.and_then(|o| o.get("outcomes"))
        .and_then(Value::as_object)
        .and_then(|m| m.get(step_id))
        .and_then(Value::as_object)
        .and_then(|m| m.get(outcome))
        .and_then(Value::as_str)
        .unwrap_or(outcome)
        .to_owned()
}
