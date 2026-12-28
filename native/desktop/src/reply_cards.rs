//! Shared reading of the reply-card dialect for thread display and Markdown export.
//! Protocol reference: https://github.com/KettuAI/Kettu/tree/main/src/shared/reply-cards
use std::collections::HashMap;

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct ReplyCard {
    pub kind: String,
    pub set: HashMap<String, String>,
    pub outs: Vec<String>,
    pub head: Vec<String>,
    pub rows: Vec<Vec<String>>,
    pub raw: String,
    pub text: Vec<String>,
    pub done: bool,
}

impl ReplyCard {
    pub fn option(&self, key: &str) -> &str {
        self.set.get(key).map_or("", String::as_str)
    }
    pub fn images(&self) -> impl Iterator<Item = &str> {
        self.option("images")
            .split([',', '，', '、'])
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }
    pub fn cell(&self, row: usize, col: usize) -> &str {
        self.rows
            .get(row)
            .and_then(|r| r.get(col))
            .map_or("", String::as_str)
    }
    pub fn title(&self) -> &str {
        ["title", "question"]
            .into_iter()
            .map(|k| self.option(k))
            .find(|s| !s.is_empty())
            .unwrap_or_default()
    }
}

pub(crate) fn meta(info: &str) -> Option<&str> {
    let info = info.trim();
    let name = info.split_whitespace().next()?;
    name.eq_ignore_ascii_case("ui")
        .then(|| info[name.len()..].trim())
}

fn setting(line: &str) -> Option<(String, &str)> {
    let (name, val) = line.split_once(':')?;
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    let val = val.trim();
    Some((
        name.to_ascii_lowercase(),
        val.strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .unwrap_or(val),
    ))
}

fn cells(line: &str) -> Vec<String> {
    let line = line.trim();
    let line = line.strip_prefix('|').unwrap_or(line);
    let mut row = Vec::new();
    let mut cell = String::new();
    for c in line.chars() {
        if c == '|' && !cell.ends_with('\\') {
            row.push(cell.trim().to_owned());
            cell.clear();
        } else {
            if c == '|' {
                cell.pop();
            }
            cell.push(c);
        }
    }
    if !cell.is_empty() || row.is_empty() {
        row.push(cell.trim().to_owned());
    }
    row
}

fn rule(line: &str) -> bool {
    line.contains('-')
        && line
            .bytes()
            .all(|b| matches!(b, b'|' | b':' | b'-' | b' ' | b'\t'))
}

fn notes_start(lines: &[&str]) -> Option<usize> {
    // A leading pipe in a shell pipeline or Rust match must survive as code.
    let last = lines
        .iter()
        .rposition(|l| !l.trim().is_empty() && !l.starts_with("note:"))?;
    let start = lines[..=last].iter().rposition(|l| !l.starts_with('|'))? + 1;
    if start >= last {
        return None;
    }
    // The last table can directly follow code lines that also start with '|'.
    let start = lines[start + 1..=last]
        .iter()
        .rposition(|line| rule(line))
        .map_or(start, |index| start + index);
    let head = cells(lines[start]);
    if head.len() < 2 {
        return None;
    }
    let name = head[0].to_lowercase();
    let named = [
        "mark", "line", "no.", "#", "标记", "标号", "标注", "行", "印",
    ]
    .iter()
    .any(|prefix| name.starts_with(prefix));
    let numbered = rule(lines[start + 1])
        && start + 1 < last
        && lines[start + 2..=last].iter().all(|line| {
            let row = cells(line);
            row.len() > 1
                && row[0]
                    .trim_matches(['(', ')', '（', '）', '#', '.'])
                    .parse::<u32>()
                    .is_ok()
        });
    (named || numbered).then_some(start)
}

fn read_raw<'a>(card: &mut ReplyCard, mut lines: &'a [&'a str]) -> &'a [&'a str] {
    while let Some((name, val)) = lines.first().and_then(|line| setting(line)) {
        if !matches!(
            name.as_str(),
            "title"
                | "file"
                | "lang"
                | "language"
                | "note"
                | "to"
                | "cc"
                | "subject"
                | "kind"
                | "submit"
                | "tone"
                | "height"
                | "src"
        ) {
            break;
        }
        if card.kind != "app" || matches!(name.as_str(), "title" | "note") {
            card.set.insert(name, val.to_owned());
        }
        lines = &lines[1..];
    }
    if card.kind == "app" {
        return &[];
    }
    if lines.first().is_some_and(|l| {
        l.trim().is_empty() || l.trim().len() >= 3 && l.trim().bytes().all(|b| b == b'-')
    }) {
        lines = &lines[1..];
    }
    let end = if card.kind == "code" {
        notes_start(lines).unwrap_or(lines.len())
    } else {
        lines.len()
    };
    card.raw = lines[..end].join("\n").trim_end().to_owned();
    &lines[end..]
}

fn list_item(line: &str) -> Option<Vec<String>> {
    let (prefix, item) = line.split_once(char::is_whitespace)?;
    if !matches!(prefix, "-" | "*") && prefix.strip_suffix('.')?.parse::<u32>().is_err() {
        return None;
    }
    let item = item.trim();
    let (text, state) = match item.get(..3) {
        Some("[x]" | "[X]") => (&item[3..], "done"),
        Some("[ ]" | "[~]" | "[-]") => (&item[3..], "waiting"),
        _ if item.starts_with("正在") || item.ends_with('中') || item.ends_with("ing") => {
            (item, "running")
        }
        _ => (item, ""),
    };
    Some(vec![text.trim().to_owned(), state.to_owned()])
}

pub(crate) fn parse(meta: &str, source: &str, done: bool) -> ReplyCard {
    let name = meta
        .trim()
        .trim_start_matches('@')
        .split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '-' | '_' | '/'))
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let mut card = ReplyCard {
        done,
        ..Default::default()
    };
    card.kind = match name.as_str() {
        "" => "table",
        "stat" | "metric" | "metrics" => "stats",
        "link" => "links",
        "file" => "files",
        "fact" => "facts",
        "point" => "points",
        "step" => "steps",
        "check" => "checks",
        "question" | "questions" => "ask",
        "schedule" | "agenda" => "timeline",
        "bar" | "column" | "line" | "area" | "stacked" | "scatter" | "share" | "pie" | "donut" => {
            let kind = if matches!(name.as_str(), "pie" | "donut") {
                "share"
            } else {
                &name
            };
            card.set.insert("kind".into(), kind.to_string());
            "chart"
        }
        _ => &name,
    }
    .to_owned();
    let mut lines: Vec<_> = source.lines().collect();
    if !done && !source.ends_with('\n') {
        lines.pop();
    }
    let lines = if matches!(card.kind.as_str(), "draft" | "code" | "app") {
        read_raw(&mut card, &lines)
    } else {
        &lines[..]
    };
    let mut written = false;
    for &line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() || rule(trimmed) {
            continue;
        }
        if trimmed.starts_with('|')
            || trimmed.contains(" | ") && (written || setting(line).is_none())
        {
            let row = cells(
                trimmed
                    .strip_prefix("- ")
                    .or_else(|| trimmed.strip_prefix("* "))
                    .unwrap_or(trimmed),
            );
            if card.head.is_empty() {
                card.head = row;
                written = true;
            } else {
                card.rows.push(row);
            }
        } else if !written && let Some(row) = list_item(trimmed) {
            if card.head.is_empty() {
                card.head = vec![String::new(); 2];
            }
            card.rows.push(row);
        } else if let Some((key, val)) = setting(line) {
            if key == "out" {
                card.outs.push(val.to_owned());
            } else {
                card.set.insert(key, val.to_owned());
            }
        }
    }
    if done && card.rows.is_empty() && card.raw.is_empty() && card.option("images").is_empty() {
        card.text = lines
            .iter()
            .filter(|l| !l.trim().is_empty() && setting(l).is_none())
            .map(|s| s.to_string())
            .collect();
    }
    normalize(&mut card);
    card
}

fn normalize(card: &mut ReplyCard) {
    let numbered = |name: &str, i: usize| {
        name.strip_prefix(&(i + 1).to_string())
            .and_then(|s| s.strip_prefix(['.', '、', ')']))
            .map(|s| name.len() - s.trim_start().len())
    };
    if card.rows.len() > 1
        && card
            .rows
            .iter()
            .enumerate()
            .all(|(i, row)| numbered(&row[0], i).is_some())
    {
        for (i, row) in card.rows.iter_mut().enumerate() {
            let n = numbered(&row[0], i).unwrap();
            row[0].drain(..n);
        }
    }
    if !matches!(card.kind.as_str(), "choice" | "compare") {
        return;
    }
    let mut best = None;
    let mut label = |value: &mut String| {
        if let Some((name, mark)) = value.rsplit_once(['(', '（'])
            && matches!(
                mark.trim_end_matches([')', '）'])
                    .trim()
                    .to_lowercase()
                    .as_str(),
                "推荐" | "建议" | "首选" | "recommended" | "おすすめ" | "추천"
            )
        {
            *value = name.trim().to_owned();
            best.get_or_insert_with(|| value.clone());
        }
    };
    if card.kind == "compare" {
        card.head.iter_mut().for_each(label);
    } else {
        for row in &mut card.rows {
            if row.iter().skip(1).all(String::is_empty)
                && let Some((key, val)) = row[0].split_once([':', '：'])
            {
                *row = vec![key.trim().to_owned(), val.trim().to_owned()];
            }
            label(&mut row[0]);
        }
    }
    if let Some(best) = best {
        card.set.entry("best".into()).or_insert(best);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reply_cards_stream_and_normalize() {
        let body = "title: Example\nName | Why\n---|---\n1. A（推荐） | a\\|b\n2. B | more";
        let live = parse("choice", body, false);
        assert_eq!(live.rows.len(), 1);
        let done = parse("choice", body, true);
        assert_eq!(done.option("best"), "A");
        assert_eq!(done.cell(0, 1), "a|b");
        assert_eq!(done.cell(1, 0), "B");
        assert_eq!(parse("pie", "", true).option("kind"), "share");
        assert_eq!(
            parse("steps", "- [x] One\n- [ ] Two", true).cell(1, 1),
            "waiting"
        );
    }
    #[test]
    fn reply_cards_keep_raw_code_and_separate_notes() {
        let card = parse(
            "code",
            "lang: rust\nlet x = 1;\n| a | b\n| Mark | Note |\n|--|--|\n| 1 | ok |",
            true,
        );
        assert_eq!(card.raw, "let x = 1;\n| a | b");
        assert_eq!(card.cell(0, 1), "ok");
        assert!(
            parse("app", "title: Preview\n---\n<script>hide()</script>", true)
                .raw
                .is_empty()
        );
    }
}
