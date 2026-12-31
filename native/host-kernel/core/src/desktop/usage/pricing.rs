//! Embedded pricing catalog, model normalization, and price lookup matching
//! `native/host-kernel/src/usage_stats/pricing.rs` and `usage_records/common.rs`.

use std::collections::HashMap;
use std::sync::OnceLock;

use serde::Deserialize;

use super::NEEDS_HOST;

// Shared pricing catalog from the agent host; parsed lazily on first use.
const PRICES_JSON: &str = include_str!("../../../../../../src/agent-host/usage/prices.json");

// Longest-first variant suffixes matching `usage_stats/pricing.rs` and `usage_records/common.rs`.
const VARIANT_SUFFIXES: &[&str] = &[
    "extra-high",
    "persistent",
    "thinking",
    "minimal",
    "medium",
    "tiered",
    "x-high",
    "xhigh",
    "high",
    "none",
    "low",
    "max",
    "off",
];

const EFFORTS: &[&str] = &[
    "minimal",
    "low",
    "medium",
    "high",
    "xhigh",
    "x-high",
    "extra-high",
    "max",
    "persistent",
    "none",
    "off",
];

const PAREN_TAGS: &[&str] = &[
    "extra-high",
    "x-high",
    "minimal",
    "low",
    "medium",
    "high",
    "xhigh",
    "max",
    "persistent",
    "thinking",
    "tiered",
    "none",
    "off",
];

#[derive(Debug, Clone, Deserialize)]
pub(super) struct PriceEntry {
    pub(super) input: f64,
    pub(super) output: f64,
    #[serde(rename = "cacheRead")]
    pub(super) cache_read: f64,
    #[serde(rename = "cacheWrite")]
    pub(super) cache_write: f64,
    #[serde(rename = "cacheWrite1h", default)]
    pub(super) cache_write_1h: Option<f64>,
}

#[derive(Debug, Deserialize)]
pub(super) struct PriceCatalog {
    #[serde(rename = "asOf", default)]
    pub(super) as_of: String,
    pub(super) models: HashMap<String, PriceEntry>,
}

static PRICE_CATALOG: OnceLock<Result<PriceCatalog, &'static str>> = OnceLock::new();

pub(super) fn price_catalog() -> Result<&'static PriceCatalog, &'static str> {
    match PRICE_CATALOG
        .get_or_init(|| serde_json::from_str::<PriceCatalog>(PRICES_JSON).map_err(|_| NEEDS_HOST))
    {
        Ok(catalog) => Ok(catalog),
        Err(err) => Err(*err),
    }
}

pub(super) fn prices_as_of() -> Result<&'static str, &'static str> {
    Ok(price_catalog()?.as_of.as_str())
}

fn strip_one_trailing_tag(s: &str) -> Option<&str> {
    if let Some(before_close) = s.strip_suffix(']') {
        let open = before_close.rfind('[')?;
        if !before_close[open + 1..].contains(']') {
            return Some(before_close[..open].trim_end());
        }
        return None;
    }
    if let Some(before_close) = s.strip_suffix(')') {
        let open = before_close.rfind('(')?;
        let inner = &before_close[open + 1..];
        if PAREN_TAGS.contains(&inner) {
            return Some(before_close[..open].trim_end());
        }
    }
    None
}

fn strip_compact_date_suffix(s: &str) -> &str {
    let b = s.as_bytes();
    if b.len() >= 9 && b[b.len() - 9] == b'-' && b[b.len() - 8..].iter().all(u8::is_ascii_digit) {
        &s[..b.len() - 9]
    } else {
        s
    }
}

fn strip_dashed_date_suffix(s: &str) -> &str {
    let b = s.as_bytes();
    if b.len() >= 11
        && b[b.len() - 11] == b'-'
        && b[b.len() - 10..b.len() - 6].iter().all(u8::is_ascii_digit)
        && b[b.len() - 6] == b'-'
        && b[b.len() - 5..b.len() - 3].iter().all(u8::is_ascii_digit)
        && b[b.len() - 3] == b'-'
        && b[b.len() - 2..].iter().all(u8::is_ascii_digit)
    {
        &s[..b.len() - 11]
    } else {
        s
    }
}

pub(super) fn canonical_model(model: &str) -> String {
    let Some(rest) = model.strip_prefix("gemini-4-helium") else {
        return model.to_owned();
    };
    let mut rem = rest;
    while !rem.is_empty() {
        let Some(after_sep) = rem.strip_prefix('-').or_else(|| rem.strip_prefix(':')) else {
            return model.to_owned();
        };
        let Some(matched) = VARIANT_SUFFIXES.iter().copied().find(|suffix| {
            after_sep.strip_prefix(suffix).is_some_and(|tail| {
                tail.is_empty() || tail.starts_with('-') || tail.starts_with(':')
            })
        }) else {
            return model.to_owned();
        };
        rem = &after_sep[matched.len()..];
    }
    format!("gemini-helium{rest}")
}

pub(super) fn normalize_model(raw: &str) -> String {
    let lower = raw.trim().to_lowercase();
    let mut current = lower.as_str();
    for _ in 0..3 {
        let Some(next) = strip_one_trailing_tag(current) else {
            break;
        };
        let next = next.trim();
        if next.len() == current.len() {
            break;
        }
        current = next;
    }
    let mut parts: Vec<&str> = current.split('/').filter(|p| !p.is_empty()).collect();
    if parts.len() > 1
        && let Some(last) = parts.last()
        && EFFORTS.contains(last)
    {
        parts.pop();
    }
    let model = parts.last().copied().unwrap_or("");
    let after_compact = strip_compact_date_suffix(model);
    canonical_model(strip_dashed_date_suffix(after_compact))
}

fn swap_digit_sep(input: &str, from: u8, to: u8) -> Option<String> {
    let bytes = input.as_bytes();
    if bytes.len() < 3 {
        return None;
    }
    let mut changed = false;
    let mut out = bytes.to_vec();
    for i in 1..bytes.len() - 1 {
        if bytes[i] == from && bytes[i - 1].is_ascii_digit() && bytes[i + 1].is_ascii_digit() {
            out[i] = to;
            changed = true;
        }
    }
    if changed {
        String::from_utf8(out).ok()
    } else {
        None
    }
}

fn lookup_price(catalog: &'static PriceCatalog, candidate: &str) -> Option<&'static PriceEntry> {
    if candidate.is_empty() {
        return None;
    }
    if let Some(exact) = catalog.models.get(candidate) {
        return Some(exact);
    }
    if let Some(dotted) = swap_digit_sep(candidate, b'-', b'.')
        && let Some(price) = catalog.models.get(&dotted)
    {
        return Some(price);
    }
    if let Some(dashed) = swap_digit_sep(candidate, b'.', b'-')
        && let Some(price) = catalog.models.get(&dashed)
    {
        return Some(price);
    }
    None
}

fn strip_one_trailing_variant(s: &str) -> Option<&str> {
    let bytes = s.as_bytes();
    for suffix in VARIANT_SUFFIXES {
        let sb = suffix.as_bytes();
        if bytes.len() > sb.len() && bytes[bytes.len() - sb.len()..] == *sb {
            let sep = bytes[bytes.len() - sb.len() - 1];
            if sep == b'-' || sep == b':' {
                return Some(&s[..bytes.len() - sb.len() - 1]);
            }
        }
    }
    let without_dashed = strip_dashed_date_suffix(s);
    if without_dashed.len() != s.len() {
        return Some(without_dashed);
    }
    let without_compact = strip_compact_date_suffix(s);
    if without_compact.len() != s.len() {
        return Some(without_compact);
    }
    if bytes.len() >= 2
        && bytes[bytes.len() - 2] == b'-'
        && bytes[bytes.len() - 1].is_ascii_lowercase()
    {
        return Some(&s[..bytes.len() - 2]);
    }
    None
}

pub(super) fn price_for(model: &str) -> Result<Option<&'static PriceEntry>, &'static str> {
    if model.is_empty() {
        return Ok(None);
    }
    let catalog = price_catalog()?;
    if let Some(exact) = catalog.models.get(model) {
        return Ok(Some(exact));
    }
    let normalized = normalize_model(model);
    if normalized.is_empty() {
        return Ok(None);
    }
    if let Some(direct) = lookup_price(catalog, &normalized) {
        return Ok(Some(direct));
    }
    let mut base = normalized.as_str();
    for _ in 0..4 {
        let Some(next) = strip_one_trailing_variant(base) else {
            break;
        };
        if next.len() == base.len() {
            break;
        }
        base = next;
        if let Some(matched) = lookup_price(catalog, base) {
            return Ok(Some(matched));
        }
    }
    let preview = format!("{base}-preview");
    Ok(lookup_price(catalog, &preview))
}
