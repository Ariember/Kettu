use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};

use super::OfficeError;
use super::archive::{ArchiveError, OfficeArchive, RelEntry, write_zip};
use super::xml::{XmlNode, escape_xml, inspect_image};
use crate::desktop::artifacts::content::has_kettu_diagram_refs;
use crate::desktop::artifacts::types::{
    MAX_DISK_FILE_BYTES, MAX_VERSION_BYTES, VERSION_FILES, is_image_path,
};

const REL_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const PKG_REL_NS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const W_NS: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const WP_NS: &str = "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing";
const A_NS: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
const PIC_NS: &str = "http://schemas.openxmlformats.org/drawingml/2006/picture";

const PAGE_WIDTH_PX: f64 = 600.0;
const TEXT_WIDTH_TWIPS: usize = 9_000;
const EMU_PER_PX: f64 = 9_525.0;
const LINE_COLOR: &str = "C9CDD3";
const CODE_FILL: &str = "F3F4F6";

pub(crate) struct DocxImport {
    pub(crate) markdown: String,
    pub(crate) images: Vec<(String, Vec<u8>)>,
    pub(crate) dropped_pictures: usize,
}

fn map_archive_err(e: ArchiveError) -> OfficeError {
    match e {
        ArchiveError::TooLarge => OfficeError::TooLarge,
        ArchiveError::Unsupported => OfficeError::NeedsHost,
        ArchiveError::Unsafe | ArchiveError::Invalid => OfficeError::Invalid,
    }
}

fn is_false_val(val: Option<&str>) -> bool {
    matches!(val, Some("0" | "false" | "FALSE" | "False" | "none"))
}

fn parse_styles(root: &XmlNode) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for st in root.children("style") {
        if let Some(id) = st.attr("styleId")
            && let Some(name) = st.child("name").and_then(|n| n.attr("val"))
        {
            map.insert(id.to_owned(), name.to_owned());
        }
    }
    map
}

fn parse_numbering(root: &XmlNode) -> HashMap<String, HashMap<usize, bool>> {
    let mut abstracts: HashMap<String, HashMap<usize, bool>> = HashMap::new();
    for an in root.children("abstractNum") {
        let Some(aid) = an.attr("abstractNumId") else {
            continue;
        };
        let mut levels = HashMap::new();
        for lvl in an.children("lvl") {
            let Some(ilvl) = lvl.attr("ilvl").and_then(|s| s.parse::<usize>().ok()) else {
                continue;
            };
            let fmt = lvl
                .child("numFmt")
                .and_then(|n| n.attr("val"))
                .unwrap_or("bullet");
            let ordered = matches!(
                fmt,
                "decimal"
                    | "decimalZero"
                    | "lowerLetter"
                    | "upperLetter"
                    | "lowerRoman"
                    | "upperRoman"
            );
            levels.insert(ilvl, ordered);
        }
        abstracts.insert(aid.to_owned(), levels);
    }

    let mut nums = HashMap::new();
    for num in root.children("num") {
        let Some(nid) = num.attr("numId") else {
            continue;
        };
        let Some(aid) = num.child("abstractNumId").and_then(|n| n.attr("val")) else {
            continue;
        };
        let mut levels = abstracts.get(aid).cloned().unwrap_or_default();
        for ov in num.children("lvlOverride") {
            if let Some(lvl) = ov.child("lvl")
                && let Some(ilvl) = lvl.attr("ilvl").and_then(|s| s.parse::<usize>().ok())
                && let Some(fmt) = lvl.child("numFmt").and_then(|n| n.attr("val"))
            {
                let ordered = matches!(
                    fmt,
                    "decimal"
                        | "decimalZero"
                        | "lowerLetter"
                        | "upperLetter"
                        | "lowerRoman"
                        | "upperRoman"
                );
                levels.insert(ilvl, ordered);
            }
        }
        nums.insert(nid.to_owned(), levels);
    }
    nums
}

fn parse_notes(root: &XmlNode, tag: &str) -> HashMap<String, XmlNode> {
    let mut out = HashMap::new();
    for note in root.children(tag) {
        if matches!(
            note.attr("type"),
            Some("separator" | "continuationSeparator" | "continuationNotice")
        ) {
            continue;
        }
        if let Some(id) = note.attr("id") {
            out.insert(id.to_owned(), note.clone());
        }
    }
    out
}

fn heading_level(style_id: Option<&str>, style_name: Option<&str>) -> usize {
    let name = style_name.unwrap_or("");
    let id = style_id.unwrap_or("");
    if name.eq_ignore_ascii_case("title") || id == "Title" {
        return 1;
    }
    if let Some(rest) = name
        .strip_prefix("heading")
        .or_else(|| name.strip_prefix("Heading"))
        .or_else(|| name.strip_prefix("HEADING"))
    {
        let trimmed = rest.trim();
        if trimmed.len() == 1
            && let Some(d) = trimmed.chars().next().and_then(|c| c.to_digit(10))
            && (1..=6).contains(&d)
        {
            return d as usize;
        }
    }
    if let Some(rest) = id.strip_prefix("Heading")
        && rest.len() == 1
        && let Some(d) = rest.chars().next().and_then(|c| c.to_digit(10))
        && (1..=6).contains(&d)
    {
        return d as usize;
    }
    0
}

fn is_quote_style(style_id: Option<&str>, style_name: Option<&str>) -> bool {
    style_name.is_some_and(|s| s.to_ascii_lowercase().contains("quote"))
        || style_id.is_some_and(|s| s.to_ascii_lowercase().contains("quote"))
}

fn escape_md_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if matches!(
            ch,
            '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '~' | '$' | '|'
        ) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn escape_md_start(line: &str) -> String {
    let leading_ws: usize = line.bytes().take_while(|b| b.is_ascii_whitespace()).count();
    let rest = &line[leading_ws..];
    let prefix = &line[..leading_ws];
    let hash_count = rest.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hash_count)
        && (hash_count == rest.len() || rest.as_bytes()[hash_count].is_ascii_whitespace())
    {
        return format!("{prefix}\\{rest}");
    }
    if rest.starts_with('>') {
        return format!("{prefix}\\{rest}");
    }
    if let Some(first) = rest.as_bytes().first()
        && (*first == b'-' || *first == b'+')
        && (rest.len() == 1 || rest.as_bytes()[1].is_ascii_whitespace())
    {
        return format!("{prefix}\\{rest}");
    }
    if !rest.is_empty() && rest.trim_end().bytes().all(|b| b == b'=') {
        return format!("{prefix}\\{rest}");
    }
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits > 0
        && digits < rest.len()
        && matches!(rest.as_bytes()[digits], b'.' | b')')
        && (digits + 1 == rest.len() || rest.as_bytes()[digits + 1].is_ascii_whitespace())
    {
        return format!("{prefix}{}\\{}", &rest[..digits], &rest[digits..]);
    }
    line.to_owned()
}

fn safe_link(href: &str) -> Option<String> {
    let lower = href.to_ascii_lowercase();
    if !lower.starts_with("http:") && !lower.starts_with("https:") && !lower.starts_with("mailto:")
    {
        return None;
    }
    let mut out = String::with_capacity(href.len());
    for ch in href.chars() {
        match ch {
            '(' => out.push_str("%28"),
            ')' => out.push_str("%29"),
            c if c.is_whitespace() => out.push_str("%20"),
            c => out.push(c),
        }
    }
    Some(out)
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct InlineMarks {
    bold: bool,
    italic: bool,
    strike: bool,
}

struct InlinePiece {
    text: String,
    marks: InlineMarks,
}

fn join_marked(pieces: &[InlinePiece]) -> String {
    let mut out = String::new();
    let mut i = 0usize;
    while i < pieces.len() {
        let marks = pieces[i].marks;
        let mut text = String::new();
        while i < pieces.len() && pieces[i].marks == marks {
            text.push_str(&pieces[i].text);
            i += 1;
        }
        let mut open = String::new();
        if marks.bold {
            open.push_str("**");
        }
        if marks.italic {
            open.push('*');
        }
        if marks.strike {
            open.push_str("~~");
        }
        if open.is_empty() || text.trim().is_empty() {
            out.push_str(&text);
            continue;
        }
        let close: String = open.chars().rev().collect();
        let trimmed = text.trim();
        let lead_len = text.len() - text.trim_start().len();
        let trail_len = text.len() - text.trim_end().len();
        let lead = &text[..lead_len];
        let trail = &text[text.len() - trail_len..];
        out.push_str(lead);
        out.push_str(&open);
        out.push_str(trimmed);
        out.push_str(&close);
        out.push_str(trail);
    }
    out
}

struct DocxReader<'a> {
    archive: &'a OfficeArchive,
    rels: HashMap<String, RelEntry>,
    styles: HashMap<String, String>,
    numbering: HashMap<String, HashMap<usize, bool>>,
    footnotes: HashMap<String, XmlNode>,
    endnotes: HashMap<String, XmlNode>,
    images: Vec<(String, Vec<u8>)>,
    dropped_pictures: usize,
    rendered_notes: Vec<String>,
    note_numbers: HashMap<String, usize>,
}

impl<'a> DocxReader<'a> {
    fn convert(&mut self, body: &XmlNode) -> String {
        let blocks = self.blocks(&body.children);
        let main = blocks.join("\n\n");
        let notes = self.rendered_notes.join("\n");
        let combined = match (main.is_empty(), notes.is_empty()) {
            (true, true) => String::new(),
            (false, true) => format!("{main}\n"),
            (true, false) => format!("{notes}\n"),
            (false, false) => format!("{main}\n\n{notes}\n"),
        };
        combined
    }

    fn blocks(&mut self, nodes: &[XmlNode]) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut list_items: Option<Vec<String>> = None;
        let mut widths: Vec<usize> = Vec::new();
        let mut counters: Vec<usize> = Vec::new();

        for node in nodes {
            match node.name.as_str() {
                "p" => {
                    let ppr = node.child("pPr");
                    let style_id = ppr
                        .and_then(|p| p.child("pStyle"))
                        .and_then(|s| s.attr("val"));
                    let style_name = style_id
                        .and_then(|id| self.styles.get(id))
                        .map(String::as_str);
                    let h_level = heading_level(style_id, style_name);
                    let num_pr = ppr.and_then(|p| p.child("numPr"));
                    let num_info = if h_level == 0 {
                        num_pr.and_then(|np| {
                            let num_id = np.child("numId")?.attr("val")?;
                            if num_id == "0" {
                                return None;
                            }
                            let ilvl = np
                                .child("ilvl")
                                .and_then(|n| n.attr("val"))
                                .and_then(|s| s.parse::<usize>().ok())
                                .unwrap_or(0)
                                .min(8);
                            let ordered = self
                                .numbering
                                .get(num_id)
                                .and_then(|m| m.get(&ilvl))
                                .copied()
                                .unwrap_or(false);
                            Some((ilvl, ordered))
                        })
                    } else {
                        None
                    };

                    if let Some((level, is_ordered)) = num_info {
                        widths.truncate(level + 1);
                        counters.truncate(level + 1);
                        while widths.len() <= level {
                            widths.push(2);
                        }
                        while counters.len() <= level {
                            counters.push(0);
                        }
                        counters[level] += 1;
                        let marker = if is_ordered {
                            format!("{}.", counters[level])
                        } else {
                            "-".to_owned()
                        };
                        widths[level] = marker.len() + 1;
                        let indent_len: usize = widths[..level].iter().sum();
                        let indent = " ".repeat(indent_len);
                        let cont_indent = " ".repeat(indent_len + marker.len() + 1);
                        let text = self.inline_paragraph(node, true);
                        let mut lines = text.split('\n');
                        let first_line = lines.next().unwrap_or("");
                        let mut item = format!("{indent}{marker} {first_line}");
                        for extra in lines {
                            item.push('\n');
                            item.push_str(&cont_indent);
                            item.push_str(extra);
                        }
                        if let Some(ref mut items) = list_items {
                            items.push(item);
                            if let Some(last) = out.last_mut() {
                                *last = items.join("\n");
                            }
                        } else {
                            out.push(item.clone());
                            list_items = Some(vec![item]);
                        }
                        continue;
                    }

                    list_items = None;
                    widths.clear();
                    counters.clear();
                    let block = self.paragraph(node, h_level, is_quote_style(style_id, style_name));
                    if !block.is_empty() {
                        out.push(block);
                    }
                }
                "tbl" => {
                    list_items = None;
                    widths.clear();
                    counters.clear();
                    let table = self.table(node);
                    if !table.is_empty() {
                        out.push(table);
                    }
                }
                "sdt" => {
                    if let Some(content) = node.child("sdtContent") {
                        let nested = self.blocks(&content.children);
                        if !nested.is_empty() {
                            list_items = None;
                            widths.clear();
                            counters.clear();
                            out.extend(nested);
                        }
                    }
                }
                "ins" => {
                    let nested = self.blocks(&node.children);
                    if !nested.is_empty() {
                        list_items = None;
                        widths.clear();
                        counters.clear();
                        out.extend(nested);
                    }
                }
                _ => {}
            }
        }
        out
    }

    fn paragraph(&mut self, p: &XmlNode, h_level: usize, quoted: bool) -> String {
        let text = self.inline_paragraph(p, false);
        if text.trim().is_empty() {
            return String::new();
        }
        if h_level > 0 {
            let hashes = "#".repeat(h_level.min(6));
            return format!("{hashes} {}", text.replace('\n', " "));
        }
        let lines: Vec<String> = text.split('\n').map(escape_md_start).collect();
        if quoted {
            return lines
                .into_iter()
                .map(|l| format!("> {l}"))
                .collect::<Vec<_>>()
                .join("\n");
        }
        lines.join("\\\n")
    }

    fn table_grid(&mut self, tbl: &XmlNode) -> Vec<Vec<String>> {
        let mut grid: Vec<Vec<String>> = Vec::new();
        for tr in tbl.children("tr") {
            let mut row_cells: Vec<String> = Vec::new();
            for tc in tr.children("tc") {
                let tc_pr = tc.child("tcPr");
                let span = tc_pr
                    .and_then(|p| p.child("gridSpan"))
                    .and_then(|g| g.attr("val"))
                    .and_then(|s| s.parse::<usize>().ok())
                    .unwrap_or(1)
                    .clamp(1, 64);
                let vmerge_continue = tc_pr
                    .and_then(|p| p.child("vMerge"))
                    .is_some_and(|vm| vm.attr("val") != Some("restart"));

                if vmerge_continue {
                    for _ in 0..span {
                        row_cells.push(String::new());
                    }
                    continue;
                }

                let mut parts = Vec::new();
                for child in &tc.children {
                    if child.name == "p" {
                        let t = self.inline_paragraph(child, false);
                        if !t.trim().is_empty() {
                            parts.push(t);
                        }
                    } else if child.name == "tbl" {
                        let nested = self.cells_text(child);
                        if !nested.trim().is_empty() {
                            parts.push(nested);
                        }
                    }
                }
                let text = parts.join(" ").replace('\n', " ").trim().to_owned();
                row_cells.push(text);
                for _ in 1..span {
                    row_cells.push(String::new());
                }
            }
            if !row_cells.is_empty() {
                grid.push(row_cells);
            }
        }
        grid
    }

    fn table(&mut self, tbl: &XmlNode) -> String {
        let grid = self.table_grid(tbl);
        let width = grid.iter().map(Vec::len).max().unwrap_or(0);
        if width == 0 {
            return String::new();
        }
        let fmt_row = |cells: &[String]| -> String {
            let mut line = String::from("| ");
            for i in 0..width {
                if i > 0 {
                    line.push_str(" | ");
                }
                if let Some(c) = cells.get(i) {
                    line.push_str(c);
                }
            }
            line.push_str(" |");
            line
        };
        let mut lines = Vec::with_capacity(grid.len() + 1);
        lines.push(fmt_row(&grid[0]));
        lines.push(format!("|{}", " --- |".repeat(width)));
        for row in &grid[1..] {
            lines.push(fmt_row(row));
        }
        lines.join("\n")
    }

    fn cells_text(&mut self, tbl: &XmlNode) -> String {
        let mut parts = Vec::new();
        let mut stack: Vec<&XmlNode> = tbl.children.iter().rev().collect();
        while let Some(node) = stack.pop() {
            if node.name == "p" {
                let t = self.inline_paragraph(node, false);
                if !t.trim().is_empty() {
                    parts.push(t);
                }
            } else {
                for c in node.children.iter().rev() {
                    stack.push(c);
                }
            }
        }
        parts.join(" ")
    }

    fn rows_text_for_note(&mut self, tbl: &XmlNode) -> String {
        self.table_grid(tbl)
            .into_iter()
            .filter(|row| row.iter().any(|c| !c.is_empty()))
            .map(|row| row.join(" \\| ").trim().to_owned())
            .collect::<Vec<_>>()
            .join("; ")
    }

    fn inline_paragraph(&mut self, p: &XmlNode, list_item: bool) -> String {
        let mut pieces = Vec::new();
        let mut first = true;
        for child in &p.children {
            self.visit_inline(
                child,
                InlineMarks::default(),
                list_item,
                &mut first,
                &mut pieces,
            );
        }
        let joined = join_marked(&pieces);
        let mut cleaned = String::with_capacity(joined.len());
        let mut prev_lines = joined.split('\n').peekable();
        while let Some(seg) = prev_lines.next() {
            cleaned.push_str(seg.trim_end_matches(' '));
            if prev_lines.peek().is_some() {
                cleaned.push('\n');
            }
        }
        cleaned.trim().to_owned()
    }

    fn visit_inline(
        &mut self,
        node: &XmlNode,
        marks: InlineMarks,
        list_item: bool,
        first: &mut bool,
        pieces: &mut Vec<InlinePiece>,
    ) {
        match node.name.as_str() {
            "pPr" | "rPr" | "del" | "proofErr" | "bookmarkStart" | "bookmarkEnd"
            | "commentRangeStart" | "commentRangeEnd" | "commentReference" => return,
            "AlternateContent" => {
                if let Some(choice) = node.child("Choice") {
                    for c in &choice.children {
                        self.visit_inline(c, marks, list_item, first, pieces);
                    }
                }
                return;
            }
            "r" => {
                let mut next = marks;
                if let Some(rpr) = node.child("rPr") {
                    if let Some(b) = rpr.child("b")
                        && !is_false_val(b.attr("val"))
                    {
                        next.bold = true;
                    }
                    if let Some(i) = rpr.child("i")
                        && !is_false_val(i.attr("val"))
                    {
                        next.italic = true;
                    }
                    if let Some(s) = rpr.child("strike")
                        && !is_false_val(s.attr("val"))
                    {
                        next.strike = true;
                    }
                }
                for c in &node.children {
                    self.visit_inline(c, next, list_item, first, pieces);
                }
                return;
            }
            "t" => {
                pieces.push(InlinePiece {
                    text: escape_md_text(&node.text),
                    marks,
                });
            }
            "tab" => {
                pieces.push(InlinePiece {
                    text: " ".to_owned(),
                    marks,
                });
            }
            "br" => {
                let btype = node.attr("type").unwrap_or("textWrapping");
                if btype == "textWrapping" {
                    pieces.push(InlinePiece {
                        text: "\n".to_owned(),
                        marks: InlineMarks::default(),
                    });
                }
            }
            "checkbox" => {
                if list_item && *first {
                    let checked = node
                        .child("checked")
                        .and_then(|c| c.attr("val"))
                        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
                    pieces.push(InlinePiece {
                        text: if checked { "[x] " } else { "[ ] " }.to_owned(),
                        marks: InlineMarks::default(),
                    });
                }
            }
            "hyperlink" => {
                let href = node
                    .attr_prefixed("r", "id")
                    .or_else(|| node.attr("id"))
                    .and_then(|rid| self.rels.get(rid))
                    .filter(|rel| rel.external)
                    .and_then(|rel| safe_link(&rel.target));
                let mut inner_pieces = Vec::new();
                let mut inner_first = false;
                for c in &node.children {
                    self.visit_inline(
                        c,
                        InlineMarks::default(),
                        false,
                        &mut inner_first,
                        &mut inner_pieces,
                    );
                }
                let text = join_marked(&inner_pieces).replace('\n', " ");
                if !text.trim().is_empty() {
                    let emitted = match href {
                        Some(url) => format!("[{}]({url})", text.trim()),
                        None => text,
                    };
                    pieces.push(InlinePiece {
                        text: emitted,
                        marks: InlineMarks::default(),
                    });
                }
            }
            "drawing" | "pict" => {
                let blip_embed = node
                    .find("blip")
                    .and_then(|b| b.attr_prefixed("r", "embed").or_else(|| b.attr("embed")));
                let blip_link = node
                    .find("blip")
                    .and_then(|b| b.attr_prefixed("r", "link").or_else(|| b.attr("link")));
                let vml_id = node
                    .find("imagedata")
                    .and_then(|im| im.attr_prefixed("r", "id").or_else(|| im.attr("id")));
                let rid = blip_embed.or(vml_id);
                if rid.is_none() && blip_link.is_some() {
                    self.dropped_pictures += 1;
                } else if let Some(id) = rid {
                    let alt_raw = node
                        .find("docPr")
                        .and_then(|d| d.attr("descr").or_else(|| d.attr("name")))
                        .unwrap_or("");
                    let alt = escape_md_text(alt_raw)
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ");
                    let img_bytes = self
                        .rels
                        .get(id)
                        .filter(|r| !r.external)
                        .and_then(|r| self.archive.get(&r.target));
                    if let Some(bytes) = img_bytes
                        && let Some((ext, _, _)) = inspect_image(bytes)
                    {
                        let path = format!("images/image-{}.{ext}", self.images.len() + 1);
                        self.images.push((path.clone(), bytes.to_vec()));
                        pieces.push(InlinePiece {
                            text: format!("![{alt}]({path})"),
                            marks: InlineMarks::default(),
                        });
                    } else {
                        self.dropped_pictures += 1;
                    }
                }
            }
            "footnoteReference" | "endnoteReference" => {
                let note_type = if node.name == "footnoteReference" {
                    "footnote"
                } else {
                    "endnote"
                };
                if let Some(id) = node.attr("id")
                    && let Some(n) = self.resolve_note(note_type, id)
                {
                    pieces.push(InlinePiece {
                        text: format!("[^{n}]"),
                        marks: InlineMarks::default(),
                    });
                }
            }
            "sdt" => {
                if let Some(content) = node.child("sdtContent") {
                    for c in &content.children {
                        self.visit_inline(c, marks, list_item, first, pieces);
                    }
                }
                return;
            }
            _ => {
                for c in &node.children {
                    self.visit_inline(c, marks, list_item, first, pieces);
                }
                return;
            }
        }
        *first = false;
    }

    fn resolve_note(&mut self, note_type: &str, note_id: &str) -> Option<usize> {
        let key = format!("{note_type}-{note_id}");
        if let Some(&n) = self.note_numbers.get(&key) {
            return Some(n);
        }
        let note_node = if note_type == "footnote" {
            self.footnotes.get(note_id).cloned()
        } else {
            self.endnotes.get(note_id).cloned()
        }?;
        let n = self.note_numbers.len() + 1;
        self.note_numbers.insert(key, n);
        let mut parts = Vec::new();
        for block in &note_node.children {
            if block.name == "p" {
                let t = self.inline_paragraph(block, false);
                if !t.trim().is_empty() {
                    parts.push(t);
                }
            } else if block.name == "tbl" {
                let t = self.rows_text_for_note(block);
                if !t.trim().is_empty() {
                    parts.push(t);
                }
            }
        }
        let text = parts.join(" ").replace('\n', " ");
        self.rendered_notes.push(format!("[^{n}]: {text}"));
        Some(n)
    }
}

pub(crate) fn read_docx_document(bytes: &[u8]) -> Result<DocxImport, OfficeError> {
    let archive = OfficeArchive::open(bytes).map_err(map_archive_err)?;
    let doc_root = archive
        .read_xml("word/document.xml")
        .map_err(map_archive_err)?
        .filter(|n| n.name == "document")
        .ok_or(OfficeError::Invalid)?;
    if doc_root.find("altChunk").is_some() {
        return Err(OfficeError::NeedsHost);
    }
    let body = doc_root.child("body").ok_or(OfficeError::Invalid)?;
    let rels = archive
        .relations("word/document.xml")
        .map_err(map_archive_err)?;
    let styles = match archive
        .read_xml("word/styles.xml")
        .map_err(map_archive_err)?
    {
        Some(node) => parse_styles(&node),
        None => HashMap::new(),
    };
    let numbering = match archive
        .read_xml("word/numbering.xml")
        .map_err(map_archive_err)?
    {
        Some(node) => parse_numbering(&node),
        None => HashMap::new(),
    };
    let footnotes = match archive
        .read_xml("word/footnotes.xml")
        .map_err(map_archive_err)?
    {
        Some(node) => parse_notes(&node, "footnote"),
        None => HashMap::new(),
    };
    let endnotes = match archive
        .read_xml("word/endnotes.xml")
        .map_err(map_archive_err)?
    {
        Some(node) => parse_notes(&node, "endnote"),
        None => HashMap::new(),
    };

    let mut reader = DocxReader {
        archive: &archive,
        rels,
        styles,
        numbering,
        footnotes,
        endnotes,
        images: Vec::new(),
        dropped_pictures: 0,
        rendered_notes: Vec::new(),
        note_numbers: HashMap::new(),
    };
    let markdown = reader.convert(body);

    let file_count = 1 + reader.images.len();
    if file_count > VERSION_FILES {
        return Err(OfficeError::TooMany);
    }
    if markdown.len() > MAX_DISK_FILE_BYTES {
        return Err(OfficeError::TooLarge);
    }
    let mut total = markdown.len();
    for (_, data) in &reader.images {
        if data.len() > MAX_DISK_FILE_BYTES {
            return Err(OfficeError::TooLarge);
        }
        total = total.saturating_add(data.len());
        if total > MAX_VERSION_BYTES {
            return Err(OfficeError::TooLarge);
        }
    }

    Ok(DocxImport {
        markdown,
        images: reader.images,
        dropped_pictures: reader.dropped_pictures,
    })
}

fn markdown_counts(markdown: &str) -> (usize, usize) {
    let mut headings = 0usize;
    let mut tables = 0usize;
    let mut fenced = false;
    for line in markdown.split('\n') {
        let trimmed_start = line.trim_start();
        if trimmed_start.starts_with("```") || trimmed_start.starts_with("~~~") {
            fenced = !fenced;
        }
        if fenced {
            continue;
        }
        let hashes = line.bytes().take_while(|&b| b == b'#').count();
        if (1..=6).contains(&hashes) && line.as_bytes().get(hashes) == Some(&b' ') {
            headings += 1;
        } else if is_table_divider_line(line) {
            tables += 1;
        }
    }
    (headings, tables)
}

fn is_table_divider_line(line: &str) -> bool {
    let trimmed = line.trim_end();
    if !trimmed.starts_with('|') || !trimmed.ends_with('|') || trimmed.len() < 5 {
        return false;
    }
    let inner = &trimmed[1..trimmed.len() - 1];
    let mut cells = 0usize;
    for seg in inner.split('|') {
        let s = seg.trim();
        let s = s.strip_prefix(':').unwrap_or(s);
        let s = s.strip_suffix(':').unwrap_or(s);
        if s.len() < 3 || !s.bytes().all(|b| b == b'-') {
            return false;
        }
        cells += 1;
    }
    cells > 0
}

pub(crate) fn docx_summary(bytes: &[u8]) -> Result<Value, OfficeError> {
    let read = read_docx_document(bytes)?;
    let (headings, tables) = markdown_counts(&read.markdown);
    let archive = OfficeArchive::open(bytes).map_err(map_archive_err)?;
    let headers = archive.paths().any(|p| {
        let Some(rest) = p.strip_prefix("word/") else {
            return false;
        };
        let Some(stem) = rest.strip_suffix(".xml") else {
            return false;
        };
        let tail = stem
            .strip_prefix("header")
            .or_else(|| stem.strip_prefix("footer"));
        tail.is_some_and(|d| d.bytes().all(|b| b.is_ascii_digit()))
    });
    let doc_root = archive
        .read_xml("word/document.xml")
        .map_err(map_archive_err)?
        .ok_or(OfficeError::Invalid)?;
    let changes = doc_root.find("ins").is_some() || doc_root.find("del").is_some();
    let comments = match archive
        .read_xml("word/comments.xml")
        .map_err(map_archive_err)?
    {
        Some(node) => {
            let mut found = Vec::new();
            node.find_all("comment", &mut found);
            found.len()
        }
        None => 0,
    };

    Ok(json!({
        "format": "docx",
        "headings": headings,
        "tables": tables,
        "pictures": read.images.len(),
        "droppedPictures": read.dropped_pictures,
        "headers": headers,
        "comments": comments,
        "changes": changes,
    }))
}

// ---------------------------------------------------------------------------
// DOCX Writer (document.md + images/* -> .docx OOXML archive)
// ---------------------------------------------------------------------------

struct DocxWriteCtx<'a> {
    images: &'a HashMap<String, Vec<u8>>,
    media: Vec<(String, Vec<u8>)>,
    media_exts: HashSet<String>,
    rels: Vec<(String, String, String, bool)>,
    next_rel_id: usize,
    next_docpr_id: usize,
    ordered_lists: usize,
}

impl<'a> DocxWriteCtx<'a> {
    fn new(images: &'a HashMap<String, Vec<u8>>) -> Self {
        Self {
            images,
            media: Vec::new(),
            media_exts: HashSet::new(),
            rels: vec![
                (
                    "rId1".to_owned(),
                    format!("{REL_NS}/styles"),
                    "styles.xml".to_owned(),
                    false,
                ),
                (
                    "rId2".to_owned(),
                    format!("{REL_NS}/numbering"),
                    "numbering.xml".to_owned(),
                    false,
                ),
            ],
            next_rel_id: 3,
            next_docpr_id: 1,
            ordered_lists: 0,
        }
    }

    fn add_hyperlink(&mut self, url: &str) -> String {
        let rid = format!("rId{}", self.next_rel_id);
        self.next_rel_id += 1;
        self.rels.push((
            rid.clone(),
            format!("{REL_NS}/hyperlink"),
            url.to_owned(),
            true,
        ));
        rid
    }

    fn add_image(&mut self, bytes: &[u8], ext: &str) -> String {
        let rid = format!("rId{}", self.next_rel_id);
        self.next_rel_id += 1;
        let idx = self.media.len() + 1;
        let rel_target = format!("media/image{idx}.{ext}");
        let archive_path = format!("word/{rel_target}");
        self.media.push((archive_path, bytes.to_vec()));
        self.media_exts.insert(ext.to_owned());
        self.rels
            .push((rid.clone(), format!("{REL_NS}/image"), rel_target, false));
        rid
    }

    fn next_docpr(&mut self) -> usize {
        let id = self.next_docpr_id;
        self.next_docpr_id += 1;
        id
    }
}

#[derive(Clone, Copy, Default)]
struct RunStyle {
    bold: bool,
    italic: bool,
    strike: bool,
    code: bool,
    hyperlink: bool,
}

fn render_text_run(text: &str, style: RunStyle) -> String {
    let mut rpr = String::new();
    if style.hyperlink {
        rpr.push_str("<w:rStyle w:val=\"Hyperlink\"/>");
    }
    if style.bold {
        rpr.push_str("<w:b/>");
    }
    if style.italic {
        rpr.push_str("<w:i/>");
    }
    if style.strike {
        rpr.push_str("<w:strike/>");
    }
    if style.code {
        rpr.push_str(&format!(
            "<w:rFonts w:ascii=\"Consolas\" w:hAnsi=\"Consolas\" w:cs=\"Consolas\"/><w:shd w:val=\"clear\" w:color=\"auto\" w:fill=\"{CODE_FILL}\"/>"
        ));
    }
    let rpr_xml = if rpr.is_empty() {
        String::new()
    } else {
        format!("<w:rPr>{rpr}</w:rPr>")
    };
    let preserve = text.starts_with(' ') || text.ends_with(' ') || text.contains("  ");
    let space = if preserve {
        " xml:space=\"preserve\""
    } else {
        ""
    };
    format!("<w:r>{rpr_xml}<w:t{space}>{}</w:t></w:r>", escape_xml(text))
}

fn render_image_drawing(
    ctx: &mut DocxWriteCtx<'_>,
    alt: &str,
    target: &str,
    style: RunStyle,
) -> String {
    let clean = target.trim().trim_start_matches('<').trim_end_matches('>');
    let norm = clean.strip_prefix("./").unwrap_or(clean);
    if is_image_path(norm)
        && let Some(bytes) = ctx.images.get(norm)
        && let Some((ext, w, h)) = inspect_image(bytes)
    {
        let scale = (PAGE_WIDTH_PX / f64::from(w)).min(1.0);
        let cx = ((f64::from(w) * scale).round() * EMU_PER_PX) as u64;
        let cy = ((f64::from(h) * scale).round() * EMU_PER_PX) as u64;
        let rid = ctx.add_image(bytes, ext);
        let id = ctx.next_docpr();
        let esc_name = escape_xml(norm);
        let esc_alt = escape_xml(alt);
        return format!(
            "<w:r><w:drawing><wp:inline distT=\"0\" distB=\"0\" distL=\"0\" distR=\"0\"><wp:extent cx=\"{cx}\" cy=\"{cy}\"/><wp:docPr id=\"{id}\" name=\"{esc_name}\" descr=\"{esc_alt}\"/><a:graphic xmlns:a=\"{A_NS}\"><a:graphicData uri=\"{PIC_NS}\"><pic:pic xmlns:pic=\"{PIC_NS}\"><pic:nvPicPr><pic:cNvPr id=\"{id}\" name=\"{esc_name}\" descr=\"{esc_alt}\"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed=\"{rid}\"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"{cx}\" cy=\"{cy}\"/></a:xfrm><a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r>"
        );
    }
    if alt.is_empty() {
        String::new()
    } else {
        render_text_run(
            &format!("[{alt}]"),
            RunStyle {
                italic: true,
                ..style
            },
        )
    }
}

fn find_matching_delim(s: &str, delim: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let dlen = delim.len();
    let mut i = 0usize;
    while i + dlen <= bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if &s[i..i + dlen] == delim {
            return Some(i);
        }
        let ch = s[i..].chars().next().unwrap();
        i += ch.len_utf8();
    }
    None
}

fn render_inlines(
    ctx: &mut DocxWriteCtx<'_>,
    text: &str,
    style: RunStyle,
    in_table_cell: bool,
) -> String {
    let mut out = String::new();
    let mut plain = String::new();
    let flush = |out: &mut String, plain: &mut String, style: RunStyle| {
        if !plain.is_empty() {
            out.push_str(&render_text_run(plain, style));
            plain.clear();
        }
    };

    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            if bytes[i + 1] == b'\n' {
                flush(&mut out, &mut plain, style);
                out.push_str("<w:r><w:br/></w:r>");
                i += 2;
                continue;
            }
            let next_ch = text[i + 1..].chars().next().unwrap();
            plain.push(next_ch);
            i += 1 + next_ch.len_utf8();
            continue;
        }
        if bytes[i] == b'\n' {
            if plain.ends_with("  ") {
                let trim_len = plain.trim_end_matches(' ').len();
                plain.truncate(trim_len);
                flush(&mut out, &mut plain, style);
                out.push_str("<w:r><w:br/></w:r>");
            } else {
                plain.push(' ');
            }
            i += 1;
            continue;
        }
        if bytes[i] == b'`' {
            let mut ticks = 1usize;
            while i + ticks < bytes.len() && bytes[i + ticks] == b'`' {
                ticks += 1;
            }
            let marker = &text[i..i + ticks];
            if let Some(rel_end) = text[i + ticks..].find(marker) {
                flush(&mut out, &mut plain, style);
                let mut code = text[i + ticks..i + ticks + rel_end].to_owned();
                if in_table_cell {
                    code = code.replace("\\|", "|");
                }
                out.push_str(&render_text_run(
                    &code,
                    RunStyle {
                        code: true,
                        ..style
                    },
                ));
                i += ticks + rel_end + ticks;
                continue;
            }
        }
        if bytes[i] == b'!'
            && bytes.get(i + 1) == Some(&b'[')
            && let Some(close_b) = find_matching_delim(&text[i + 2..], "](")
        {
            let after_open = i + 2 + close_b + 2;
            if let Some(close_p) = text[after_open..].find(')') {
                flush(&mut out, &mut plain, style);
                let alt = &text[i + 2..i + 2 + close_b];
                let url = &text[after_open..after_open + close_p];
                out.push_str(&render_image_drawing(ctx, alt, url, style));
                i = after_open + close_p + 1;
                continue;
            }
        }
        if bytes[i] == b'['
            && let Some(close_b) = find_matching_delim(&text[i + 1..], "](")
        {
            let after_open = i + 1 + close_b + 2;
            if let Some(close_p) = text[after_open..].find(')') {
                flush(&mut out, &mut plain, style);
                let label = &text[i + 1..i + 1 + close_b];
                let href = text[after_open..after_open + close_p].trim();
                let lower = href.to_ascii_lowercase();
                if lower.starts_with("http://") || lower.starts_with("https://") {
                    let rid = ctx.add_hyperlink(href);
                    let clean_label: String = label
                        .chars()
                        .filter(|c| !matches!(c, '*' | '_' | '`' | '~'))
                        .collect();
                    out.push_str(&format!(
                        "<w:hyperlink r:id=\"{rid}\">{}</w:hyperlink>",
                        render_text_run(
                            &clean_label,
                            RunStyle {
                                hyperlink: true,
                                ..style
                            }
                        )
                    ));
                } else {
                    out.push_str(&render_inlines(ctx, label, style, in_table_cell));
                }
                i = after_open + close_p + 1;
                continue;
            }
        }
        if (text[i..].starts_with("**") || text[i..].starts_with("__"))
            && let Some(end) = find_matching_delim(&text[i + 2..], &text[i..i + 2])
            && end > 0
        {
            flush(&mut out, &mut plain, style);
            out.push_str(&render_inlines(
                ctx,
                &text[i + 2..i + 2 + end],
                RunStyle {
                    bold: true,
                    ..style
                },
                in_table_cell,
            ));
            i += 2 + end + 2;
            continue;
        }
        if text[i..].starts_with("~~")
            && let Some(end) = find_matching_delim(&text[i + 2..], "~~")
            && end > 0
        {
            flush(&mut out, &mut plain, style);
            out.push_str(&render_inlines(
                ctx,
                &text[i + 2..i + 2 + end],
                RunStyle {
                    strike: true,
                    ..style
                },
                in_table_cell,
            ));
            i += 2 + end + 2;
            continue;
        }
        if (bytes[i] == b'*' || bytes[i] == b'_')
            && bytes.get(i + 1) != Some(&bytes[i])
            && let Some(end) = find_matching_delim(&text[i + 1..], &text[i..i + 1])
            && end > 0
        {
            flush(&mut out, &mut plain, style);
            out.push_str(&render_inlines(
                ctx,
                &text[i + 1..i + 1 + end],
                RunStyle {
                    italic: true,
                    ..style
                },
                in_table_cell,
            ));
            i += 1 + end + 1;
            continue;
        }
        if bytes[i] == b'&' {
            let rest = &text[i..];
            let decoded = if rest.starts_with("&amp;") {
                Some(("&", 5))
            } else if rest.starts_with("&lt;") {
                Some(("<", 4))
            } else if rest.starts_with("&gt;") {
                Some((">", 4))
            } else if rest.starts_with("&quot;") {
                Some(("\"", 6))
            } else if rest.starts_with("&#39;") {
                Some(("'", 5))
            } else if rest.starts_with("&nbsp;") {
                Some(("\u{00a0}", 6))
            } else {
                None
            };
            if let Some((rep, len)) = decoded {
                plain.push_str(rep);
                i += len;
                continue;
            }
        }
        let ch = text[i..].chars().next().unwrap();
        plain.push(ch);
        i += ch.len_utf8();
    }
    flush(&mut out, &mut plain, style);
    out
}

fn split_md_table_row(line: &str) -> Vec<String> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let bytes = trimmed.as_bytes();
    let mut pipes = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if bytes[i] == b'`' {
            let mut ticks = 1usize;
            while i + ticks < bytes.len() && bytes[i + ticks] == b'`' {
                ticks += 1;
            }
            let marker = &trimmed[i..i + ticks];
            if let Some(rel) = trimmed[i + ticks..].find(marker) {
                i += ticks + rel + ticks;
                continue;
            }
            i += ticks;
            continue;
        }
        if bytes[i] == b'|' {
            pipes.push(i);
        }
        i += 1;
    }
    if pipes.len() == 1 && trimmed.len() == 1 {
        return Vec::new();
    }
    let mut content_start = 0usize;
    let mut content_end = trimmed.len();
    let mut first = 0usize;
    let mut last_opt = if pipes.is_empty() {
        None
    } else {
        Some(pipes.len() - 1)
    };
    if let Some(last) = last_opt
        && first <= last
        && pipes[first] == 0
    {
        content_start = 1;
        first += 1;
    }
    if let Some(last) = last_opt
        && first <= last
        && pipes[last] == trimmed.len() - 1
    {
        content_end = trimmed.len() - 1;
        last_opt = last.checked_sub(1);
    }
    let mut cells = Vec::new();
    let mut cell_start = content_start;
    if let Some(last) = last_opt
        && first <= last
    {
        for &p in &pipes[first..=last] {
            cells.push(trimmed[cell_start..p].trim().to_owned());
            cell_start = p + 1;
        }
    }
    cells.push(trimmed[cell_start..content_end].trim().to_owned());
    cells
}

fn is_gfm_table_divider(line: &str) -> bool {
    let trimmed = line.trim();
    if !trimmed.contains('|') {
        return false;
    }
    let inner = trimmed.strip_prefix('|').unwrap_or(trimmed);
    let inner = inner.strip_suffix('|').unwrap_or(inner);
    let mut cells = 0usize;
    for seg in inner.split('|') {
        let s = seg.trim();
        let s = s.strip_prefix(':').unwrap_or(s);
        let s = s.strip_suffix(':').unwrap_or(s);
        if s.is_empty() || !s.bytes().all(|b| b == b'-') {
            return false;
        }
        cells += 1;
    }
    cells > 0
}

fn render_md_table(
    ctx: &mut DocxWriteCtx<'_>,
    header_line: &str,
    data_lines: &[&str],
    out: &mut String,
) {
    let header_cells = split_md_table_row(header_line);
    let data_rows: Vec<Vec<String>> = data_lines.iter().map(|l| split_md_table_row(l)).collect();
    let cols = header_cells
        .len()
        .max(data_rows.iter().map(Vec::len).max().unwrap_or(0))
        .max(1);
    let col_w = TEXT_WIDTH_TWIPS / cols;
    out.push_str("<w:tbl><w:tblPr><w:tblW w:w=\"5000\" w:type=\"pct\"/><w:tblBorders><w:top w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"auto\"/><w:left w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"auto\"/><w:bottom w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"auto\"/><w:right w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"auto\"/><w:insideH w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"auto\"/><w:insideV w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"auto\"/></w:tblBorders></w:tblPr><w:tblGrid>");
    for _ in 0..cols {
        out.push_str(&format!("<w:gridCol w:w=\"{col_w}\"/>"));
    }
    out.push_str("</w:tblGrid>");

    let mut all_rows: Vec<(bool, Vec<String>)> = Vec::with_capacity(1 + data_rows.len());
    all_rows.push((true, header_cells));
    for r in data_rows {
        all_rows.push((false, r));
    }
    for (is_header, cells) in all_rows {
        out.push_str("<w:tr>");
        if is_header {
            out.push_str("<w:trPr><w:tblHeader/></w:trPr>");
        }
        let st = RunStyle {
            bold: is_header,
            ..RunStyle::default()
        };
        for c_idx in 0..cols {
            let raw = cells.get(c_idx).map(String::as_str).unwrap_or("");
            let tc_shd = if is_header {
                format!("<w:shd w:val=\"clear\" w:color=\"auto\" w:fill=\"{CODE_FILL}\"/>")
            } else {
                String::new()
            };
            let runs = if raw.is_empty() {
                String::new()
            } else {
                render_inlines(ctx, raw, st, true)
            };
            out.push_str(&format!(
                "<w:tc><w:tcPr><w:tcW w:w=\"{col_w}\" w:type=\"dxa\"/>{tc_shd}</w:tcPr><w:p>{runs}</w:p></w:tc>"
            ));
        }
        out.push_str("</w:tr>");
    }
    out.push_str("</w:tbl>");
}

fn is_horizontal_rule_md(trimmed: &str) -> bool {
    let chars: Vec<char> = trimmed.chars().filter(|c| !c.is_whitespace()).collect();
    chars.len() >= 3 && matches!(chars[0], '-' | '*' | '_') && chars.iter().all(|&c| c == chars[0])
}

fn parse_list_line(line: &str) -> Option<(usize, bool, &str)> {
    let indent = line
        .bytes()
        .take_while(|b| *b == b' ' || *b == b'\t')
        .map(|b| if b == b'\t' { 4 } else { 1 })
        .sum::<usize>();
    let rest = line.trim_start_matches([' ', '\t']);
    let b = rest.as_bytes();
    if b.len() >= 2 && matches!(b[0], b'-' | b'*' | b'+') && matches!(b[1], b' ' | b'\t') {
        return Some((indent, false, rest[2..].trim_start()));
    }
    let digits = b.iter().take_while(|c| c.is_ascii_digit()).count();
    if (1..=9).contains(&digits)
        && digits + 1 < b.len()
        && matches!(b[digits], b'.' | b')')
        && matches!(b[digits + 1], b' ' | b'\t')
    {
        return Some((indent, true, rest[digits + 2..].trim_start()));
    }
    None
}

fn markdown_to_body_xml(ctx: &mut DocxWriteCtx<'_>, markdown: &str) -> String {
    let raw_lines: Vec<&str> = markdown
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();
    let mut body = String::new();
    let mut i = 0usize;
    let n = raw_lines.len();
    let mut cur_ordered_num_id: Option<usize> = None;

    while i < n {
        let line = raw_lines[i];
        let trimmed = line.trim();
        if trimmed.is_empty() {
            cur_ordered_num_id = None;
            i += 1;
            continue;
        }
        // Fenced code block.
        let first_b = trimmed.as_bytes()[0];
        if (first_b == b'`' || first_b == b'~')
            && trimmed.bytes().take_while(|&b| b == first_b).count() >= 3
        {
            cur_ordered_num_id = None;
            let flen = trimmed.bytes().take_while(|&b| b == first_b).count();
            i += 1;
            let mut code_lines = Vec::new();
            while i < n {
                let lt = raw_lines[i].trim();
                let clen = lt.bytes().take_while(|&b| b == first_b).count();
                if clen >= flen && lt[clen..].trim().is_empty() {
                    i += 1;
                    break;
                }
                code_lines.push(raw_lines[i]);
                i += 1;
            }
            if code_lines.is_empty() {
                code_lines.push("");
            }
            for cl in code_lines {
                let preserve = cl.starts_with(' ') || cl.ends_with(' ') || cl.contains("  ");
                let space = if preserve {
                    " xml:space=\"preserve\""
                } else {
                    ""
                };
                body.push_str(&format!(
                    "<w:p><w:pPr><w:spacing w:before=\"0\" w:after=\"0\"/><w:shd w:val=\"clear\" w:color=\"auto\" w:fill=\"{CODE_FILL}\"/></w:pPr><w:r><w:rPr><w:rFonts w:ascii=\"Consolas\" w:hAnsi=\"Consolas\" w:cs=\"Consolas\"/><w:sz w:val=\"19\"/></w:rPr><w:t{space}>{}</w:t></w:r></w:p>",
                    escape_xml(cl)
                ));
            }
            continue;
        }
        // ATX heading.
        let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
        if (1..=6).contains(&hashes)
            && (hashes == trimmed.len() || trimmed.as_bytes()[hashes].is_ascii_whitespace())
        {
            cur_ordered_num_id = None;
            let content = trimmed[hashes..].trim().trim_end_matches('#').trim_end();
            let runs = render_inlines(ctx, content, RunStyle::default(), false);
            body.push_str(&format!(
                "<w:p><w:pPr><w:pStyle w:val=\"Heading{hashes}\"/></w:pPr>{runs}</w:p>"
            ));
            i += 1;
            continue;
        }
        // Horizontal rule.
        if is_horizontal_rule_md(trimmed) {
            cur_ordered_num_id = None;
            body.push_str(&format!(
                "<w:p><w:pPr><w:pBdr><w:bottom w:val=\"single\" w:sz=\"6\" w:space=\"1\" w:color=\"{LINE_COLOR}\"/></w:pBdr></w:pPr></w:p>"
            ));
            i += 1;
            continue;
        }
        // Blockquote.
        if trimmed.starts_with('>') {
            cur_ordered_num_id = None;
            let mut q_lines = Vec::new();
            while i < n && raw_lines[i].trim().starts_with('>') {
                let s = raw_lines[i].trim();
                q_lines.push(
                    s.strip_prefix("> ")
                        .or_else(|| s.strip_prefix('>'))
                        .unwrap_or(s),
                );
                i += 1;
            }
            if q_lines.len() >= 2
                && q_lines[0].contains('|')
                && is_gfm_table_divider(q_lines[1].trim())
            {
                let data: Vec<&str> = q_lines[2..]
                    .iter()
                    .copied()
                    .take_while(|l| !l.trim().is_empty() && l.contains('|'))
                    .collect();
                render_md_table(ctx, q_lines[0].trim(), &data, &mut body);
            } else {
                let joined = q_lines.join("\n");
                let runs = render_inlines(ctx, &joined, RunStyle::default(), false);
                body.push_str(&format!(
                    "<w:p><w:pPr><w:ind w:left=\"360\"/><w:pBdr><w:left w:val=\"single\" w:sz=\"12\" w:space=\"8\" w:color=\"{LINE_COLOR}\"/></w:pBdr></w:pPr>{runs}</w:p>"
                ));
            }
            continue;
        }
        // GFM table.
        if trimmed.contains('|') && i + 1 < n && is_gfm_table_divider(raw_lines[i + 1].trim()) {
            cur_ordered_num_id = None;
            let header_line = trimmed;
            i += 2;
            let mut data_lines = Vec::new();
            while i < n && !raw_lines[i].trim().is_empty() && raw_lines[i].contains('|') {
                data_lines.push(raw_lines[i]);
                i += 1;
            }
            render_md_table(ctx, header_line, &data_lines, &mut body);
            continue;
        }
        // List item.
        if let Some((indent, ordered, item_text)) = parse_list_line(line) {
            let level = (indent / 2).min(8);
            let num_id = if ordered {
                if let Some(id) = cur_ordered_num_id {
                    id
                } else {
                    ctx.ordered_lists += 1;
                    let id = 1 + ctx.ordered_lists;
                    cur_ordered_num_id = Some(id);
                    id
                }
            } else {
                cur_ordered_num_id = None;
                1
            };
            let (prefix, rest) = if let Some(after) = item_text
                .strip_prefix("[x] ")
                .or_else(|| item_text.strip_prefix("[X] "))
            {
                ("\u{2611} ", after)
            } else if let Some(after) = item_text.strip_prefix("[ ] ") {
                ("\u{2610} ", after)
            } else {
                ("", item_text)
            };
            let mut runs = String::new();
            if !prefix.is_empty() {
                runs.push_str(&render_text_run(prefix, RunStyle::default()));
            }
            runs.push_str(&render_inlines(ctx, rest, RunStyle::default(), false));
            body.push_str(&format!(
                "<w:p><w:pPr><w:numPr><w:ilvl w:val=\"{level}\"/><w:numId w:val=\"{num_id}\"/></w:numPr></w:pPr>{runs}</w:p>"
            ));
            i += 1;
            continue;
        }
        // Paragraph (or Setext heading).
        cur_ordered_num_id = None;
        let mut p_lines = vec![line];
        i += 1;
        let mut setext_level = 0usize;
        while i < n {
            let next_t = raw_lines[i].trim();
            if next_t.is_empty() {
                break;
            }
            if !next_t.is_empty() && next_t.bytes().all(|b| b == b'=') {
                setext_level = 1;
                i += 1;
                break;
            }
            if !next_t.is_empty() && next_t.bytes().all(|b| b == b'-') && next_t.len() >= 2 {
                setext_level = 2;
                i += 1;
                break;
            }
            let h = next_t.bytes().take_while(|&b| b == b'#').count();
            if (1..=6).contains(&h)
                && (h == next_t.len() || next_t.as_bytes()[h].is_ascii_whitespace())
            {
                break;
            }
            if next_t.starts_with("```")
                || next_t.starts_with("~~~")
                || next_t.starts_with('>')
                || is_horizontal_rule_md(next_t)
                || parse_list_line(raw_lines[i]).is_some()
            {
                break;
            }
            p_lines.push(raw_lines[i]);
            i += 1;
        }
        let joined = p_lines.join("\n");
        let runs = render_inlines(ctx, &joined, RunStyle::default(), false);
        if setext_level > 0 {
            body.push_str(&format!(
                "<w:p><w:pPr><w:pStyle w:val=\"Heading{setext_level}\"/></w:pPr>{runs}</w:p>"
            ));
        } else {
            body.push_str(&format!("<w:p>{runs}</w:p>"));
        }
    }

    if body.is_empty() {
        body.push_str("<w:p/>");
    }
    body
}

fn build_numbering_xml(ordered_lists: usize) -> String {
    let mut xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<w:numbering xmlns:w=\"{W_NS}\">"
    );
    // abstractNumId=0: bullet list
    xml.push_str("<w:abstractNum w:abstractNumId=\"0\">");
    for lvl in 0..9usize {
        let left = 720 * (lvl + 1);
        xml.push_str(&format!(
            "<w:lvl w:ilvl=\"{lvl}\"><w:start w:val=\"1\"/><w:numFmt w:val=\"bullet\"/><w:lvlText w:val=\"&#x2022;\"/><w:lvlJc w:val=\"left\"/><w:pPr><w:ind w:left=\"{left}\" w:hanging=\"360\"/></w:pPr></w:lvl>"
        ));
    }
    xml.push_str("</w:abstractNum>");
    // abstractNumId=1: ordered list
    xml.push_str("<w:abstractNum w:abstractNumId=\"1\">");
    let fmts = ["decimal", "lowerLetter", "lowerRoman"];
    for lvl in 0..9usize {
        let left = 720 * (lvl + 1);
        let fmt = fmts[lvl % 3];
        let n = lvl + 1;
        xml.push_str(&format!(
            "<w:lvl w:ilvl=\"{lvl}\"><w:start w:val=\"1\"/><w:numFmt w:val=\"{fmt}\"/><w:lvlText w:val=\"%{n}.\"/><w:lvlJc w:val=\"left\"/><w:pPr><w:ind w:left=\"{left}\" w:hanging=\"360\"/></w:pPr></w:lvl>"
        ));
    }
    xml.push_str("</w:abstractNum>");
    xml.push_str("<w:num w:numId=\"1\"><w:abstractNumId w:val=\"0\"/></w:num>");
    for idx in 0..ordered_lists.max(1) {
        let num_id = 2 + idx;
        xml.push_str(&format!(
            "<w:num w:numId=\"{num_id}\"><w:abstractNumId w:val=\"1\"/><w:lvlOverride w:ilvl=\"0\"><w:startOverride w:val=\"1\"/></w:lvlOverride></w:num>"
        ));
    }
    xml.push_str("</w:numbering>");
    xml
}

fn build_styles_xml() -> String {
    let mut xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<w:styles xmlns:w=\"{W_NS}\"><w:docDefaults><w:pPrDefault><w:pPr><w:spacing w:after=\"120\" w:line=\"276\" w:lineRule=\"auto\"/></w:pPr></w:pPrDefault></w:docDefaults><w:style w:type=\"paragraph\" w:default=\"1\" w:styleId=\"Normal\"><w:name w:val=\"Normal\"/></w:style><w:style w:type=\"character\" w:styleId=\"Hyperlink\"><w:name w:val=\"Hyperlink\"/><w:rPr><w:color w:val=\"0563C1\"/><w:u w:val=\"single\"/></w:rPr></w:style>"
    );
    let sizes = [36, 30, 26, 24, 22, 20];
    for (idx, sz) in sizes.iter().enumerate() {
        let level = idx + 1;
        xml.push_str(&format!(
            "<w:style w:type=\"paragraph\" w:styleId=\"Heading{level}\"><w:name w:val=\"heading {level}\"/><w:basedOn w:val=\"Normal\"/><w:pPr><w:keepNext/><w:spacing w:before=\"240\" w:after=\"120\"/></w:pPr><w:rPr><w:b/><w:sz w:val=\"{sz}\"/></w:rPr></w:style>"
        ));
    }
    xml.push_str("</w:styles>");
    xml
}

/// Writes a Markdown document and its attached `images/*` assets as a valid OOXML `.docx` archive.
pub(crate) fn write_docx_document(
    title: &str,
    markdown: &str,
    images: &HashMap<String, Vec<u8>>,
    max_bytes: usize,
) -> Result<Vec<u8>, OfficeError> {
    if has_kettu_diagram_refs(markdown) {
        return Err(OfficeError::NeedsHost);
    }

    let mut ctx = DocxWriteCtx::new(images);
    let body_xml = markdown_to_body_xml(&mut ctx, markdown);

    let document_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<w:document xmlns:w=\"{W_NS}\" xmlns:r=\"{REL_NS}\" xmlns:wp=\"{WP_NS}\"><w:body>{body_xml}<w:sectPr><w:pgSz w:w=\"12240\" w:h=\"15840\"/><w:pgMar w:top=\"1440\" w:right=\"1440\" w:bottom=\"1440\" w:left=\"1440\"/></w:sectPr></w:body></w:document>"
    );

    let mut doc_rels = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"{PKG_REL_NS}\">"
    );
    for (id, rtype, target, external) in &ctx.rels {
        let mode = if *external {
            " TargetMode=\"External\""
        } else {
            ""
        };
        doc_rels.push_str(&format!(
            "<Relationship Id=\"{id}\" Type=\"{rtype}\" Target=\"{}\"{mode}/>",
            escape_xml(target)
        ));
    }
    doc_rels.push_str("</Relationships>");

    let core_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<cp:coreProperties xmlns:cp=\"http://schemas.openxmlformats.org/package/2006/metadata/core-properties\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\"><dc:title>{}</dc:title><dc:creator>Oinas</dc:creator></cp:coreProperties>",
        escape_xml(title)
    );
    let root_rels = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"{PKG_REL_NS}\"><Relationship Id=\"rId1\" Type=\"{REL_NS}/officeDocument\" Target=\"word/document.xml\"/><Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties\" Target=\"docProps/core.xml\"/></Relationships>"
    );

    let mut ct = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/>",
    );
    for ext in &ctx.media_exts {
        let mime = match ext.as_str() {
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "gif" => "image/gif",
            _ => continue,
        };
        ct.push_str(&format!(
            "<Default Extension=\"{ext}\" ContentType=\"{mime}\"/>"
        ));
    }
    ct.push_str("<Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/><Override PartName=\"/word/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml\"/><Override PartName=\"/word/numbering.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml\"/><Override PartName=\"/docProps/core.xml\" ContentType=\"application/vnd.openxmlformats-package.core-properties+xml\"/></Types>");

    let styles_xml = build_styles_xml();
    let numbering_xml = build_numbering_xml(ctx.ordered_lists);

    let mut parts: Vec<(String, Vec<u8>)> = vec![
        ("[Content_Types].xml".to_owned(), ct.into_bytes()),
        ("_rels/.rels".to_owned(), root_rels.into_bytes()),
        ("docProps/core.xml".to_owned(), core_xml.into_bytes()),
        ("word/document.xml".to_owned(), document_xml.into_bytes()),
        (
            "word/_rels/document.xml.rels".to_owned(),
            doc_rels.into_bytes(),
        ),
        ("word/styles.xml".to_owned(), styles_xml.into_bytes()),
        ("word/numbering.xml".to_owned(), numbering_xml.into_bytes()),
    ];
    for (path, data) in ctx.media {
        parts.push((path, data));
    }

    let refs: Vec<(&str, &[u8])> = parts
        .iter()
        .map(|(p, b)| (p.as_str(), b.as_slice()))
        .collect();
    write_zip(&refs, max_bytes).map_err(map_archive_err)
}
