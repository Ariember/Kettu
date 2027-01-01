use std::collections::HashMap;
use std::fs;
use std::io::{Cursor, Write};
use std::path::Path;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use flate2::Compression;
use flate2::write::DeflateEncoder;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use tempfile::tempdir;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use super::archive::{ArchiveError, OfficeArchive};
use super::docx::{docx_summary, read_docx_document};
use super::pptx::{pptx_summary, read_pptx_deck};
use super::xlsx::{read_xlsx_workbook, xlsx_file_lost, xlsx_summary};
use super::xml::{XmlError, parse_xml};
use super::{OfficeError, export_docx_bytes, export_pptx_bytes, export_xlsx_bytes};
use crate::desktop::artifacts::state::put_content;
use crate::desktop::artifacts::{service, service_with_events};

const SCHEMA_V20: &str = "
  PRAGMA foreign_keys = ON;
  CREATE TABLE artifacts (
    id               TEXT PRIMARY KEY,
    project          TEXT NOT NULL,
    title            TEXT NOT NULL,
    head             INTEGER NOT NULL,
    session_id       TEXT NOT NULL,
    created_at       INTEGER NOT NULL,
    updated_at       INTEGER NOT NULL,
    deleted_at       INTEGER,
    seen             INTEGER,
    owner_account_id TEXT
  ) STRICT;
  CREATE TABLE artifact_versions (
    artifact_id TEXT NOT NULL REFERENCES artifacts (id) ON DELETE CASCADE,
    n           INTEGER NOT NULL,
    size        INTEGER NOT NULL,
    pages       INTEGER NOT NULL,
    author      TEXT,
    note        TEXT,
    created_at  INTEGER NOT NULL,
    batch_id    TEXT,
    PRIMARY KEY (artifact_id, n)
  ) STRICT, WITHOUT ROWID;
  CREATE TABLE artifact_files (
    artifact_id TEXT NOT NULL,
    n           INTEGER NOT NULL,
    path        TEXT NOT NULL,
    hash        TEXT NOT NULL,
    size        INTEGER NOT NULL,
    PRIMARY KEY (artifact_id, n, path),
    FOREIGN KEY (artifact_id, n) REFERENCES artifact_versions (artifact_id, n) ON DELETE CASCADE
  ) STRICT, WITHOUT ROWID;
  CREATE TABLE artifact_types (
    artifact_id TEXT NOT NULL,
    n           INTEGER NOT NULL,
    type        TEXT NOT NULL,
    format      INTEGER NOT NULL,
    PRIMARY KEY (artifact_id, n),
    FOREIGN KEY (artifact_id, n) REFERENCES artifact_versions (artifact_id, n) ON DELETE CASCADE
  ) STRICT, WITHOUT ROWID;
  CREATE TABLE artifact_runtime (
    artifact_id  TEXT NOT NULL,
    n            INTEGER NOT NULL,
    capabilities TEXT NOT NULL,
    runtime      INTEGER NOT NULL,
    PRIMARY KEY (artifact_id, n),
    FOREIGN KEY (artifact_id, n) REFERENCES artifact_versions (artifact_id, n) ON DELETE CASCADE
  ) STRICT, WITHOUT ROWID;
  CREATE TABLE artifact_consents (
    artifact_id TEXT NOT NULL REFERENCES artifacts (id) ON DELETE CASCADE,
    capability  TEXT NOT NULL,
    granted_at  INTEGER NOT NULL,
    PRIMARY KEY (artifact_id, capability)
  ) STRICT, WITHOUT ROWID;
  CREATE TABLE artifact_threads (
    artifact_id    TEXT NOT NULL REFERENCES artifacts (id) ON DELETE CASCADE,
    id             TEXT NOT NULL,
    anchor         TEXT NOT NULL,
    created_at     INTEGER NOT NULL,
    resolved_at    INTEGER,
    sent_at        INTEGER,
    sent_to        TEXT,
    changed_at     INTEGER,
    changed_by     TEXT,
    batch_id       TEXT,
    before_version INTEGER,
    after_version  INTEGER,
    PRIMARY KEY (artifact_id, id)
  ) STRICT, WITHOUT ROWID;
  CREATE TABLE artifact_comments (
    artifact_id   TEXT NOT NULL,
    thread_id     TEXT NOT NULL,
    n             INTEGER NOT NULL,
    person        TEXT NOT NULL,
    session_id    TEXT,
    body          TEXT NOT NULL,
    created_at    INTEGER NOT NULL,
    sent_at       INTEGER,
    sent_to       TEXT,
    sent_batch_id TEXT,
    PRIMARY KEY (artifact_id, thread_id, n),
    FOREIGN KEY (artifact_id, thread_id) REFERENCES artifact_threads (artifact_id, id) ON DELETE CASCADE
  ) STRICT, WITHOUT ROWID;
  CREATE TABLE artifact_comment_batches (
    artifact_id         TEXT NOT NULL REFERENCES artifacts (id) ON DELETE CASCADE,
    id                  TEXT NOT NULL,
    sent_by             TEXT NOT NULL,
    session_id          TEXT NOT NULL,
    note                TEXT,
    before_version      INTEGER NOT NULL,
    after_version       INTEGER,
    status              TEXT NOT NULL,
    created_at          INTEGER NOT NULL,
    ended_at            INTEGER,
    review_dismissed_at INTEGER,
    PRIMARY KEY (artifact_id, id)
  ) STRICT, WITHOUT ROWID;
  CREATE TABLE artifact_comment_batch_items (
    artifact_id     TEXT NOT NULL,
    batch_id        TEXT NOT NULL,
    seq             INTEGER NOT NULL,
    thread_id       TEXT NOT NULL,
    outcome         TEXT NOT NULL,
    changed_version INTEGER,
    updated_at      INTEGER NOT NULL,
    PRIMARY KEY (artifact_id, batch_id, thread_id),
    FOREIGN KEY (artifact_id, batch_id) REFERENCES artifact_comment_batches (artifact_id, id) ON DELETE CASCADE
  ) STRICT, WITHOUT ROWID;
  PRAGMA user_version = 20;
";

fn init_profile(profile: &Path) {
    fs::create_dir_all(profile.join("state")).unwrap();
    let conn = Connection::open(profile.join("state").join("threads.db")).unwrap();
    conn.execute_batch(SCHEMA_V20).unwrap();
}

fn add_version_raw(
    profile: &Path,
    id: &str,
    n: i64,
    type_name: &str,
    files: &[(&str, &[u8])],
    pages: i64,
) {
    let conn = Connection::open(profile.join("state").join("threads.db")).unwrap();
    let total_size: i64 = files.iter().map(|(_, b)| b.len() as i64).sum();
    conn.execute(
        "INSERT INTO artifact_versions (artifact_id, n, size, pages, author, note, created_at, batch_id)
         VALUES (?, ?, ?, ?, NULL, 'Test v', 1700000200000, NULL)",
        params![id, n, total_size, pages],
    )
    .unwrap();
    for (p, data) in files {
        let hash = put_content(profile, data).unwrap();
        conn.execute(
            "INSERT INTO artifact_files (artifact_id, n, path, hash, size) VALUES (?, ?, ?, ?, ?)",
            params![id, n, p, hash, data.len() as i64],
        )
        .unwrap();
    }
    conn.execute(
        "INSERT INTO artifact_types (artifact_id, n, type, format) VALUES (?, ?, ?, 1)",
        params![id, n, type_name],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO artifact_runtime (artifact_id, n, capabilities, runtime) VALUES (?, ?, '[]', 1)",
        params![id, n],
    )
    .unwrap();
    conn.execute(
        "UPDATE artifacts SET head = ?, updated_at = 1700000200000 WHERE id = ?",
        params![n, id],
    )
    .unwrap();
}

fn tiny_png(w: u32, h: u32) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    out.extend_from_slice(&13u32.to_be_bytes());
    out.extend_from_slice(b"IHDR");
    out.extend_from_slice(&w.to_be_bytes());
    out.extend_from_slice(&h.to_be_bytes());
    out.extend_from_slice(&[8, 6, 0, 0, 0]);
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(b"IEND");
    out.extend_from_slice(&0u32.to_be_bytes());
    out
}

fn build_raw_zip(entries: &[(&str, &[u8], Option<u32>)]) -> Vec<u8> {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    for &(name, data, mode) in entries {
        let mut opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        if let Some(m) = mode {
            opts = opts.unix_permissions(m);
        }
        writer.start_file(name, opts).unwrap();
        writer.write_all(data).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

struct RawZipSpec<'a> {
    name: &'a str,
    data: &'a [u8],
    unix_mode: u32,
    method: u16,
    declared_size: Option<u32>,
}

fn ieee_crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

/// Builds a spec-compliant raw ZIP (stored or raw-deflated) with exact Unix mode, method, and
/// declared uncompressed size fields.
fn build_stored_zip_raw(entries: &[RawZipSpec<'_>]) -> Vec<u8> {
    let mut locals = Vec::new();
    let mut centrals = Vec::new();
    for entry in entries {
        let name = entry.name.as_bytes();
        let crc = ieee_crc32(entry.data);
        let payload: Vec<u8> = if entry.method == 8 {
            let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
            enc.write_all(entry.data).unwrap();
            enc.finish().unwrap()
        } else {
            entry.data.to_vec()
        };
        let comp_size = payload.len() as u32;
        let uncomp_size = entry.declared_size.unwrap_or(entry.data.len() as u32);
        let local_offset = locals.len() as u32;

        // Local file header (30 bytes) + name + payload.
        locals.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        locals.extend_from_slice(&20u16.to_le_bytes());
        locals.extend_from_slice(&0x0800u16.to_le_bytes());
        locals.extend_from_slice(&entry.method.to_le_bytes());
        locals.extend_from_slice(&0u16.to_le_bytes());
        locals.extend_from_slice(&0u16.to_le_bytes());
        locals.extend_from_slice(&crc.to_le_bytes());
        locals.extend_from_slice(&comp_size.to_le_bytes());
        locals.extend_from_slice(&uncomp_size.to_le_bytes());
        locals.extend_from_slice(&(name.len() as u16).to_le_bytes());
        locals.extend_from_slice(&0u16.to_le_bytes());
        locals.extend_from_slice(name);
        locals.extend_from_slice(&payload);

        // Central directory header (46 bytes) with Unix version-made-by (3) and external mode.
        centrals.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        centrals.extend_from_slice(&((3u16 << 8) | 20u16).to_le_bytes());
        centrals.extend_from_slice(&20u16.to_le_bytes());
        centrals.extend_from_slice(&0x0800u16.to_le_bytes());
        centrals.extend_from_slice(&entry.method.to_le_bytes());
        centrals.extend_from_slice(&0u16.to_le_bytes());
        centrals.extend_from_slice(&0u16.to_le_bytes());
        centrals.extend_from_slice(&crc.to_le_bytes());
        centrals.extend_from_slice(&comp_size.to_le_bytes());
        centrals.extend_from_slice(&uncomp_size.to_le_bytes());
        centrals.extend_from_slice(&(name.len() as u16).to_le_bytes());
        centrals.extend_from_slice(&0u16.to_le_bytes());
        centrals.extend_from_slice(&0u16.to_le_bytes());
        centrals.extend_from_slice(&0u16.to_le_bytes());
        centrals.extend_from_slice(&0u16.to_le_bytes());
        centrals.extend_from_slice(&(entry.unix_mode << 16).to_le_bytes());
        centrals.extend_from_slice(&local_offset.to_le_bytes());
        centrals.extend_from_slice(name);
    }

    let cd_offset = locals.len() as u32;
    let cd_size = centrals.len() as u32;
    let count = entries.len() as u16;
    let mut out = locals;
    out.extend_from_slice(&centrals);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn sample_workbook_json() -> Value {
    json!({
        "title": "Q1 Budget",
        "styles": {
            "hdr": { "bold": true, "fill": "#d0ebff", "align": "center" },
            "money": { "format": "$#,##0" }
        },
        "sheets": [
            {
                "name": "Summary",
                "cells": {
                    "A1": { "v": "Category", "s": "hdr" },
                    "B1": { "v": "Amount", "s": "hdr" },
                    "A2": "Infra",
                    "B2": { "v": 120, "s": "money" },
                    "A3": "Tools",
                    "B3": { "v": 80, "s": "money" },
                    "A4": "Total",
                    "B4": { "f": "=SUM(B2:B3)", "v": 200, "s": "money" },
                    "C1": "Overview"
                },
                "merges": ["C1:D1"],
                "freeze": { "rows": 1 },
                "filter": {
                    "range": "A1:B3",
                    "columns": {
                        "A": { "values": ["Infra", "Tools"] }
                    }
                },
                "charts": [
                    {
                        "type": "column",
                        "data": "A1:B3",
                        "title": "Spend",
                        "at": "E2"
                    }
                ]
            },
            {
                "name": "Notes",
                "hidden": true,
                "cells": { "A1": "Internal" }
            }
        ]
    })
}

fn build_docx_with_extras(png: &[u8]) -> Vec<u8> {
    let doc_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
  xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"
  xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
  xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
  <w:body>
    <w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>Release Plan</w:t></w:r></w:p>
    <w:p>
      <w:r><w:rPr><w:b/></w:rPr><w:t>Core</w:t></w:r>
      <w:r><w:t xml:space="preserve"> and </w:t></w:r>
      <w:hyperlink r:id="rIdLink"><w:r><w:t>Docs</w:t></w:r></w:hyperlink>
      <w:ins w:id="1"><w:r><w:t> updated</w:t></w:r></w:ins>
      <w:r><w:footnoteReference w:id="1"/></w:r>
    </w:p>
    <w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr></w:pPr><w:r><w:t>First item</w:t></w:r></w:p>
    <w:tbl>
      <w:tr>
        <w:tc><w:p><w:r><w:t>Metric</w:t></w:r></w:p></w:tc>
        <w:tc><w:p><w:r><w:t>Value</w:t></w:r></w:p></w:tc>
      </w:tr>
      <w:tr>
        <w:tc><w:p><w:r><w:t>Latency</w:t></w:r></w:p></w:tc>
        <w:tc><w:p><w:r><w:t>12ms</w:t></w:r></w:p></w:tc>
      </w:tr>
    </w:tbl>
    <w:p>
      <w:r><w:drawing><wp:inline><wp:docPr id="1" name="chart" descr="Chart"/><a:graphic><a:graphicData><a:blip r:embed="rIdImgOk"/></a:graphicData></a:graphic></wp:inline></w:drawing></w:r>
      <w:r><w:drawing><wp:inline><wp:docPr id="2" name="bad" descr="Bad"/><a:graphic><a:graphicData><a:blip r:embed="rIdImgBad"/></a:graphicData></a:graphic></wp:inline></w:drawing></w:r>
      <w:r><w:drawing><wp:inline><wp:docPr id="3" name="ext" descr="Ext"/><a:graphic><a:graphicData><a:blip r:link="rIdExtImg"/></a:graphicData></a:graphic></wp:inline></w:drawing></w:r>
    </w:p>
  </w:body>
</w:document>"#;
    let doc_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rIdLink" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.com/docs" TargetMode="External"/>
  <Relationship Id="rIdImgOk" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/ok.png"/>
  <Relationship Id="rIdImgBad" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/bad.emf"/>
  <Relationship Id="rIdExtImg" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="file:///etc/passwd" TargetMode="External"/>
</Relationships>"#;
    let styles = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:style w:type="paragraph" w:styleId="Heading1"><w:name w:val="heading 1"/></w:style>
</w:styles>"#;
    let numbering = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:numbering xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:abstractNum w:abstractNumId="0"><w:lvl w:ilvl="0"><w:numFmt w:val="bullet"/></w:lvl></w:abstractNum>
  <w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num>
</w:numbering>"#;
    let footnotes = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:footnotes xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:footnote w:id="1"><w:p><w:r><w:t>Measured locally.</w:t></w:r></w:p></w:footnote>
</w:footnotes>"#;
    let comments = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:comments xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:comment w:id="0"><w:p><w:r><w:t>Looks good</w:t></w:r></w:p></w:comment>
</w:comments>"#;
    let header = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><w:r><w:t>Header</w:t></w:r></w:p></w:hdr>"#;

    build_raw_zip(&[
        ("word/document.xml", doc_xml.as_bytes(), None),
        ("word/_rels/document.xml.rels", doc_rels.as_bytes(), None),
        ("word/styles.xml", styles.as_bytes(), None),
        ("word/numbering.xml", numbering.as_bytes(), None),
        ("word/footnotes.xml", footnotes.as_bytes(), None),
        ("word/comments.xml", comments.as_bytes(), None),
        ("word/header1.xml", header.as_bytes(), None),
        ("word/media/ok.png", png, None),
        ("word/media/bad.emf", b"NOT_AN_IMAGE", None),
    ])
}

fn build_pptx_with_chart_and_notes(png: &[u8]) -> Vec<u8> {
    let pres = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
  xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <p:sldIdLst>
    <p:sldId id="256" r:id="rId1"/>
    <p:sldId id="257" r:id="rId2"/>
  </p:sldIdLst>
  <p:sldSz cx="9144000" cy="5143500" type="screen16x9"/>
</p:presentation>"#;
    let pres_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide1.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide2.xml"/>
</Relationships>"#;
    let slide1 = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
  xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
  xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <p:cSld>
    <p:spTree>
      <p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr>
      <p:grpSpPr/>
      <p:sp>
        <p:nvSpPr><p:cNvPr id="2" name="Title 1"/><p:cNvSpPr txBox="1"/><p:nvPr/></p:nvSpPr>
        <p:spPr><a:xfrm><a:off x="457200" y="300000"/><a:ext cx="6000000" cy="800000"/></a:xfrm></p:spPr>
        <p:txBody><a:bodyPr/><a:p><a:r><a:rPr sz="3200" b="1"/><a:t>Quarterly Review</a:t></a:r></a:p></p:txBody>
      </p:sp>
      <p:pic>
        <p:nvPicPr><p:cNvPr id="3" name="Logo"/><p:cNvPicPr/><p:nvPr/></p:nvPicPr>
        <p:blipFill><a:blip r:embed="rIdImg"/></p:blipFill>
        <p:spPr><a:xfrm><a:off x="457200" y="1400000"/><a:ext cx="2000000" cy="1200000"/></a:xfrm></p:spPr>
      </p:pic>
      <p:pic>
        <p:nvPicPr><p:cNvPr id="4" name="Clip"/><p:cNvPicPr/><p:nvPr><a:videoFile r:link="rIdVid"/></p:nvPr></p:nvPicPr>
        <p:blipFill><a:blip r:embed="rIdImg"/></p:blipFill>
        <p:spPr><a:xfrm><a:off x="3000000" y="1400000"/><a:ext cx="1000000" cy="1000000"/></a:xfrm></p:spPr>
      </p:pic>
    </p:spTree>
  </p:cSld>
</p:sld>"#;
    let slide1_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rIdImg" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="../media/logo.png"/>
  <Relationship Id="rIdNotes" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesSlide" Target="../notesSlides/notesSlide1.xml"/>
</Relationships>"#;
    let notes1 = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:notes xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
  xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
  <p:cSld><p:spTree>
    <p:sp><p:nvSpPr><p:cNvPr id="2" name="Notes"/><p:cNvSpPr/><p:nvPr><p:ph type="body"/></p:nvPr></p:nvSpPr>
    <p:txBody><a:bodyPr/><a:p><a:r><a:t>Keep pacing crisp.</a:t></a:r></a:p></p:txBody></p:sp>
  </p:spTree></p:cSld>
</p:notes>"#;
    let slide2 = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
  xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
  xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart"
  xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <p:cSld>
    <p:spTree>
      <p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr>
      <p:grpSpPr/>
      <p:graphicFrame>
        <p:nvGraphicFramePr><p:cNvPr id="5" name="Chart 1"/><p:cNvGraphicFramePr/><p:nvPr/></p:nvGraphicFramePr>
        <p:xfrm><a:off x="500000" y="500000"/><a:ext cx="5000000" cy="3000000"/></p:xfrm>
        <a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/chart">
          <c:chart r:id="rIdChart"/>
        </a:graphicData></a:graphic>
      </p:graphicFrame>
    </p:spTree>
  </p:cSld>
</p:sld>"#;
    let slide2_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rIdChart" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/chart" Target="../charts/chart1.xml"/>
</Relationships>"#;
    let chart1 = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<c:chartSpace xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart">
  <c:chart><c:plotArea><c:barChart>
    <c:ser>
      <c:tx><c:strRef><c:strCache><c:pt idx="0"><c:v>Revenue</c:v></c:pt></c:strCache></c:strRef></c:tx>
      <c:cat><c:multiLvlStrRef><c:multiLvlStrCache><c:lvl>
        <c:pt idx="0"><c:v>Q1</c:v></c:pt>
        <c:pt idx="1"><c:v>Q2</c:v></c:pt>
      </c:lvl></c:multiLvlStrCache></c:multiLvlStrRef></c:cat>
      <c:val><c:numRef><c:numCache>
        <c:pt idx="0"><c:v>10</c:v></c:pt>
        <c:pt idx="1"><c:v>25</c:v></c:pt>
      </c:numCache></c:numRef></c:val>
    </c:ser>
  </c:barChart></c:plotArea></c:chart>
</c:chartSpace>"#;

    build_raw_zip(&[
        ("ppt/presentation.xml", pres.as_bytes(), None),
        (
            "ppt/_rels/presentation.xml.rels",
            pres_rels.as_bytes(),
            None,
        ),
        ("ppt/slides/slide1.xml", slide1.as_bytes(), None),
        (
            "ppt/slides/_rels/slide1.xml.rels",
            slide1_rels.as_bytes(),
            None,
        ),
        ("ppt/notesSlides/notesSlide1.xml", notes1.as_bytes(), None),
        ("ppt/slides/slide2.xml", slide2.as_bytes(), None),
        (
            "ppt/slides/_rels/slide2.xml.rels",
            slide2_rels.as_bytes(),
            None,
        ),
        ("ppt/charts/chart1.xml", chart1.as_bytes(), None),
        ("ppt/media/logo.png", png, None),
    ])
}

#[test]
fn xlsx_summary_open_import_export_and_save_back_round_trip() {
    let dir = tempdir().unwrap();
    let profile = dir.path().join("profile");
    let project = dir.path().join("proj");
    fs::create_dir_all(project.join("sheets")).unwrap();
    init_profile(&profile);

    let initial_book = sample_workbook_json();
    let xlsx_bytes = export_xlsx_bytes("Q1 Budget", &initial_book, 6 * 1024 * 1024).unwrap();
    let xlsx_path = project.join("sheets").join("budget.xlsx");
    fs::write(&xlsx_path, &xlsx_bytes).unwrap();

    let proj_str = project.to_string_lossy().to_string();
    let projects = vec![(proj_str.clone(), "p1".to_owned())];

    // 1. officeSummary on XLSX.
    let summary = service(
        &profile,
        &json!({ "action": "officeSummary", "projectPath": proj_str, "path": "sheets/budget.xlsx" }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(summary["summary"]["format"], "xlsx");
    assert_eq!(summary["summary"]["sheets"], 2);
    assert_eq!(summary["summary"]["formulas"], 1);
    assert_eq!(summary["summary"]["merges"], 1);
    assert_eq!(summary["summary"]["charts"], 1);
    assert_eq!(summary["summary"]["droppedCharts"], 0);
    assert_eq!(summary["summary"]["droppedPictures"], 0);

    // 2. openOfficeFile links XLSX with sync=true when lossless.
    let (opened, ev_open) = service_with_events(
        &profile,
        &json!({ "action": "openOfficeFile", "projectPath": proj_str, "path": "sheets/budget.xlsx", "sync": true }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(opened["action"], "openOfficeFile");
    assert_eq!(ev_open, vec![json!({ "event": "changed" })]);
    let sheet_id = opened["id"].as_str().unwrap().to_owned();
    assert_eq!(opened["items"][0]["officeFile"]["format"], "xlsx");
    assert_eq!(opened["items"][0]["officeFile"]["sync"], true);

    // 3. export(format: "xlsx") returns a valid base64 XLSX archive that round-trips.
    let exported = service(
        &profile,
        &json!({ "action": "export", "id": sheet_id, "version": 1, "format": "xlsx" }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(exported["status"], "ready");
    assert_eq!(exported["extension"], "xlsx");
    let exp_bytes = STANDARD
        .decode(exported["base64"].as_str().unwrap())
        .unwrap();
    let re_read = read_xlsx_workbook(&exp_bytes).unwrap();
    assert!(re_read.lost.is_empty());
    assert_eq!(re_read.book["sheets"][0]["name"], "Summary");
    assert_eq!(re_read.book["sheets"][0]["cells"]["B4"]["f"], "=SUM(B2:B3)");
    assert_eq!(re_read.book["sheets"][0]["merges"][0], "C1:D1");
    assert_eq!(re_read.book["sheets"][0]["charts"][0]["title"], "Spend");
    assert_eq!(re_read.book["sheets"][1]["hidden"], true);

    // 4. stopSync, edit to v2, saveBack updates file on disk and enforces conflict check.
    service(
        &profile,
        &json!({ "action": "stopSync", "id": sheet_id }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    service(
        &profile,
        &json!({
            "action": "writeContent",
            "id": sheet_id,
            "baseVersion": 1,
            "text": r#"{"sheets":[{"name":"Summary","cells":{"A1":"Category","B1":"Amount","A2":"Infra","B2":500,"A3":"Total","B3":{"f":"=B2","v":500}}}]}"#,
        }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    let saved = service(
        &profile,
        &json!({ "action": "saveBack", "id": sheet_id, "version": 2, "sync": false, "ask": false }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(saved["path"], "sheets/budget.xlsx");
    let disk_after = fs::read(&xlsx_path).unwrap();
    let parsed_after = read_xlsx_workbook(&disk_after).unwrap();
    assert_eq!(parsed_after.book["sheets"][0]["cells"]["B2"], 500);

    // External modification triggers conflict unless replace=true.
    fs::write(&xlsx_path, &xlsx_bytes).unwrap();
    assert_eq!(
        service(
            &profile,
            &json!({ "action": "saveBack", "id": sheet_id, "version": 2, "replace": false }),
            None,
            &projects,
            &[],
        ),
        Err("conflict")
    );
    let replaced = service(
        &profile,
        &json!({ "action": "saveBack", "id": sheet_id, "version": 2, "replace": true }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(replaced["path"], "sheets/budget.xlsx");

    // 5. import of .xlsx works natively.
    let imported = service(
        &profile,
        &json!({ "action": "import", "path": xlsx_path.to_string_lossy(), "project": proj_str }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(imported["status"], "imported");
    assert!(imported["id"].as_str().unwrap().starts_with("art_"));
}

#[test]
fn xlsx_macros_and_losses_disable_sync_and_refuse_save_back() {
    let dir = tempdir().unwrap();
    let profile = dir.path().join("profile");
    let project = dir.path().join("proj");
    fs::create_dir_all(&project).unwrap();
    init_profile(&profile);

    let wb_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
  xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets><sheet name="Main" sheetId="1" r:id="rId1"/></sheets>
  <definedNames><definedName name="TaxRate">Main!$A$1</definedName></definedNames>
</workbook>"#;
    let wb_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
</Relationships>"#;
    let sheet1 = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData><row r="1"><c r="A1"><v>42</v></c></row></sheetData>
</worksheet>"#;
    let comments = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<comments xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <commentList><comment ref="A1"><text><t>Keep this</t></text></comment></commentList>
</comments>"#;

    let macro_xlsx = build_raw_zip(&[
        ("xl/workbook.xml", wb_xml.as_bytes(), None),
        ("xl/_rels/workbook.xml.rels", wb_rels.as_bytes(), None),
        ("xl/worksheets/sheet1.xml", sheet1.as_bytes(), None),
        ("xl/vbaProject.bin", b"VBA_BINARY_PAYLOAD", None),
        ("xl/comments1.xml", comments.as_bytes(), None),
    ]);
    let file_path = project.join("macros.xlsx");
    fs::write(&file_path, &macro_xlsx).unwrap();

    let proj_str = project.to_string_lossy().to_string();
    let projects = vec![(proj_str.clone(), "p1".to_owned())];

    let lost = xlsx_file_lost(&macro_xlsx, false).unwrap();
    assert!(lost.iter().any(|(k, c)| k == "macros" && *c == 1));
    assert!(lost.iter().any(|(k, c)| k == "comments" && *c == 1));
    assert!(lost.iter().any(|(k, c)| k == "names" && *c == 1));

    // officeSummary exposes the same losses for UI warnings.
    let summary = xlsx_summary(&macro_xlsx).unwrap();
    let sum_lost = summary["lost"].as_array().unwrap();
    assert!(
        sum_lost
            .iter()
            .any(|v| v["kind"] == "comments" && v["count"] == 1)
    );
    assert!(
        sum_lost
            .iter()
            .any(|v| v["kind"] == "macros" && v["count"] == 1)
    );
    assert!(
        sum_lost
            .iter()
            .any(|v| v["kind"] == "names" && v["count"] == 1)
    );

    // Both openpyxl-style `xl/comments/comment1.xml` and `xl/threadedComments/` count properly
    // without double-counting when legacy comments exist.
    let threaded = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<ThreadedComments xmlns="http://schemas.microsoft.com/office/spreadsheetml/2018/threadedcomments">
  <threadedComment ref="A1" id="{1}"><text>Reply</text></threadedComment>
</ThreadedComments>"#;
    let openpyxl_comments_xlsx = build_raw_zip(&[
        ("xl/workbook.xml", wb_xml.as_bytes(), None),
        ("xl/_rels/workbook.xml.rels", wb_rels.as_bytes(), None),
        ("xl/worksheets/sheet1.xml", sheet1.as_bytes(), None),
        ("xl/comments/comment1.xml", comments.as_bytes(), None),
        (
            "xl/threadedComments/threadedComment1.xml",
            threaded.as_bytes(),
            None,
        ),
    ]);
    let openpyxl_lost = xlsx_file_lost(&openpyxl_comments_xlsx, false).unwrap();
    assert!(
        openpyxl_lost
            .iter()
            .any(|(k, c)| k == "comments" && *c == 1)
    );

    let threaded_only_xlsx = build_raw_zip(&[
        ("xl/workbook.xml", wb_xml.as_bytes(), None),
        ("xl/_rels/workbook.xml.rels", wb_rels.as_bytes(), None),
        ("xl/worksheets/sheet1.xml", sheet1.as_bytes(), None),
        (
            "xl/threadedComments/threadedComment1.xml",
            threaded.as_bytes(),
            None,
        ),
    ]);
    let threaded_lost = xlsx_file_lost(&threaded_only_xlsx, false).unwrap();
    assert!(
        threaded_lost
            .iter()
            .any(|(k, c)| k == "comments" && *c == 1)
    );

    // openOfficeFile forces sync=false because file has losses.
    let opened = service(
        &profile,
        &json!({ "action": "openOfficeFile", "projectPath": proj_str, "path": "macros.xlsx", "sync": true }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    let id = opened["id"].as_str().unwrap().to_owned();
    assert_eq!(opened["items"][0]["officeFile"]["sync"], false);

    // saveBack refuses to overwrite incomplete/macro file even with replace=true.
    assert_eq!(
        service(
            &profile,
            &json!({ "action": "saveBack", "id": id, "version": 1, "replace": true }),
            None,
            &projects,
            &[],
        ),
        Err("invalid_request")
    );
    assert_eq!(fs::read(&file_path).unwrap(), macro_xlsx);
}

#[test]
fn xlsx_shared_formulas_resolve_natively_and_orphans_delegate_without_side_effects() {
    let dir = tempdir().unwrap();
    let profile = dir.path().join("profile");
    let project = dir.path().join("proj");
    fs::create_dir_all(&project).unwrap();
    init_profile(&profile);

    let wb_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
  xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets>
    <sheet name="S1" sheetId="1" r:id="rId1"/>
    <sheet name="Rates 2026" sheetId="2" r:id="rId2"/>
  </sheets>
</workbook>"#;
    let wb_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet2.xml"/>
</Relationships>"#;
    let sheet1 = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1">
      <c r="A1"><v>10</v></c>
      <c r="B1"><f t="shared" ref="B1:B2" si="0">A1+$C$1+LOG10(A1)+'Rates 2026'!A$1+1E2</f><v>112</v></c>
      <c r="C1"><v>1</v></c>
      <c r="D1" t="str"><f t="shared" ref="D1:E2" si="1">SUM($A1:A1)&amp;"A1"</f><v>10A1</v></c>
      <c r="E1" t="str"><f t="shared" si="1"/><v>122A1</v></c>
    </row>
    <row r="2">
      <c r="A2"><v>100</v></c>
      <c r="B2"><f t="shared" si="0"/><v>203</v></c>
      <c r="D2" t="str"><f t="shared" si="1"/><v>100A1</v></c>
      <c r="E2" t="str"><f t="shared" si="1"/><v>303A1</v></c>
    </row>
  </sheetData>
</worksheet>"#;
    let sheet2 = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData><row r="1"><c r="A1"><v>0</v></c></row></sheetData>
</worksheet>"#;
    let bytes = build_raw_zip(&[
        ("xl/workbook.xml", wb_xml.as_bytes(), None),
        ("xl/_rels/workbook.xml.rels", wb_rels.as_bytes(), None),
        ("xl/worksheets/sheet1.xml", sheet1.as_bytes(), None),
        ("xl/worksheets/sheet2.xml", sheet2.as_bytes(), None),
    ]);
    let fpath = project.join("shared.xlsx");
    fs::write(&fpath, &bytes).unwrap();
    let proj_str = project.to_string_lossy().to_string();
    let projects = vec![(proj_str.clone(), "p1".to_owned())];

    // 1. Valid shared formulas resolve cleanly with exact shifted references.
    let read = read_xlsx_workbook(&bytes).unwrap();
    assert!(read.lost.is_empty());
    let cells = &read.book["sheets"][0]["cells"];
    assert_eq!(cells["B1"]["f"], "=A1+$C$1+LOG10(A1)+'Rates 2026'!A$1+1E2");
    assert_eq!(cells["B2"]["f"], "=A2+$C$1+LOG10(A2)+'Rates 2026'!A$1+1E2");
    assert_eq!(cells["D1"]["f"], "=SUM($A1:A1)&\"A1\"");
    assert_eq!(cells["D1"]["v"], "10A1");
    assert_eq!(cells["E1"]["f"], "=SUM($A1:B1)&\"A1\"");
    assert_eq!(cells["D2"]["f"], "=SUM($A2:A2)&\"A1\"");
    assert_eq!(cells["E2"]["f"], "=SUM($A2:B2)&\"A1\"");
    assert_eq!(cells["E2"]["v"], "303A1");

    let summary = service(
        &profile,
        &json!({ "action": "officeSummary", "projectPath": proj_str, "path": "shared.xlsx" }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(summary["summary"]["formulas"], 6);

    let opened = service(
        &profile,
        &json!({ "action": "openOfficeFile", "projectPath": proj_str, "path": "shared.xlsx", "sync": true }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(opened["items"][0]["officeFile"]["sync"], true);

    // Export and re-read round-trip preserves all resolved formulas.
    let exported = export_xlsx_bytes("Shared", &read.book, 6 * 1024 * 1024).unwrap();
    let again = read_xlsx_workbook(&exported).unwrap();
    assert!(again.lost.is_empty());
    assert_eq!(
        again.book["sheets"][0]["cells"]["B2"]["f"],
        cells["B2"]["f"]
    );
    assert_eq!(
        again.book["sheets"][0]["cells"]["E2"]["f"],
        cells["E2"]["f"]
    );

    // 2. Orphan shared formula follower (missing master si) fails closed before any writes.
    let orphan_sheet = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1"><c r="A1"><f t="shared" si="99"/><v>6</v></c></row>
  </sheetData>
</worksheet>"#;
    let orphan_bytes = build_raw_zip(&[
        ("xl/workbook.xml", wb_xml.as_bytes(), None),
        ("xl/_rels/workbook.xml.rels", wb_rels.as_bytes(), None),
        ("xl/worksheets/sheet1.xml", orphan_sheet.as_bytes(), None),
        ("xl/worksheets/sheet2.xml", sheet2.as_bytes(), None),
    ]);
    fs::write(project.join("orphan.xlsx"), &orphan_bytes).unwrap();
    assert_eq!(
        service(
            &profile,
            &json!({ "action": "officeSummary", "projectPath": proj_str, "path": "orphan.xlsx" }),
            None,
            &projects,
            &[],
        ),
        Err("invalid_request")
    );
    assert_eq!(
        service(
            &profile,
            &json!({ "action": "openOfficeFile", "projectPath": proj_str, "path": "orphan.xlsx", "sync": false }),
            None,
            &projects,
            &[],
        ),
        Err("invalid_request")
    );
    // Only the valid shared.xlsx artifact exists; orphan.xlsx created nothing.
    let list = service(&profile, &json!({ "action": "list" }), None, &projects, &[]).unwrap();
    assert_eq!(list["items"].as_array().unwrap().len(), 1);
}

#[test]
fn xlsx_date_extraction_iso_timezones_1904_system_and_hidden_to_end() {
    let wb_1904 = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
  xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <workbookPr date1904="1"/>
  <sheets><sheet name="Dates" sheetId="1" r:id="rId1"/></sheets>
</workbook>"#;
    let wb_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
</Relationships>"#;
    let styles = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <numFmts count="2">
    <numFmt numFmtId="164" formatCode="yyyy-mm-dd"/>
    <numFmt numFmtId="165" formatCode="&quot;USD&quot; #,##0"/>
  </numFmts>
  <fonts count="1"><font><sz val="11"/><name val="Calibri"/></font></fonts>
  <fills count="1"><fill><patternFill patternType="none"/></fill></fills>
  <borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders>
  <cellXfs count="4">
    <xf numFmtId="0" fontId="0" fillId="0" borderId="0"/>
    <xf numFmtId="14" fontId="0" fillId="0" borderId="0" applyNumberFormat="1"/>
    <xf numFmtId="164" fontId="0" fillId="0" borderId="0" applyNumberFormat="1"/>
    <xf numFmtId="165" fontId="0" fillId="0" borderId="0" applyNumberFormat="1"/>
  </cellXfs>
</styleSheet>"#;
    let sheet = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1">
      <c r="A1" t="d"><v>2024-01-01</v></c>
      <c r="B1" t="d"><v>2024-01-01T14:00:00+02:00</v></c>
      <c r="C1" t="d"><v>2024-02-29</v></c>
      <c r="D1" t="d"><v>2023-02-29</v></c>
    </row>
    <row r="2">
      <c r="A2" s="1"><v>43830</v></c>
      <c r="B2" s="2"><v>43830</v></c>
      <c r="C2" s="3"><v>100</v></c>
      <c r="D2"><v>50</v></c>
    </row>
  </sheetData>
</worksheet>"#;
    let bytes = build_raw_zip(&[
        ("xl/workbook.xml", wb_1904.as_bytes(), None),
        ("xl/_rels/workbook.xml.rels", wb_rels.as_bytes(), None),
        ("xl/styles.xml", styles.as_bytes(), None),
        ("xl/worksheets/sheet1.xml", sheet.as_bytes(), None),
    ]);

    let read = read_xlsx_workbook(&bytes).unwrap();
    assert!(read.lost.is_empty());
    let cells = &read.book["sheets"][0]["cells"];
    // ISO calendar dates map directly to 1900 serial without double-adding 1462.
    assert_eq!(cells["A1"], 45292);
    assert_eq!(cells["B1"], 45292.5);
    assert_eq!(cells["C1"], 45351);
    assert!(cells.get("D1").is_none()); // invalid leap day 2023-02-29 yields null
    // Numeric date cells in date1904 workbook add 1462; non-date numeric cells stay untouched.
    assert_eq!(cells["A2"]["v"], 45292);
    assert_eq!(cells["B2"]["v"], 45292);
    assert_eq!(cells["C2"]["v"], 100);
    assert_eq!(cells["D2"], 50);

    // Exported workbook uses 1900 epoch and round-trips to the exact same serials.
    let exp = export_xlsx_bytes("Dates", &read.book, 6 * 1024 * 1024).unwrap();
    let again = read_xlsx_workbook(&exp).unwrap();
    assert_eq!(again.book["sheets"][0]["cells"]["A1"], 45292);
    assert_eq!(again.book["sheets"][0]["cells"]["A2"]["v"], 45292);
    assert_eq!(again.book["sheets"][0]["cells"]["B2"]["v"], 45292);

    // Hidden-to-end range ("20:500000") uses zeroHeight="1" instead of writing 10,000 empty rows.
    let hidden_book = json!({
        "sheets": [{
            "name": "Data",
            "cells": { "A1": "x", "A3": "y" },
            "hiddenRows": ["20:500000"]
        }]
    });
    let hidden_bytes = export_xlsx_bytes("Hidden", &hidden_book, 6 * 1024 * 1024).unwrap();
    let hidden_arch = OfficeArchive::open(&hidden_bytes).unwrap();
    let ws_xml = hidden_arch
        .read_utf8("xl/worksheets/sheet1.xml")
        .unwrap()
        .unwrap();
    assert!(ws_xml.contains("zeroHeight=\"1\""));
    assert!(ws_xml.matches("<row ").count() <= 19);
    let hidden_again = read_xlsx_workbook(&hidden_bytes).unwrap();
    assert_eq!(
        hidden_again.book["sheets"][0]["hiddenRows"],
        json!(["20:1048576"])
    );
}

#[test]
fn docx_summary_open_export_save_back_and_diagram_delegation() {
    let dir = tempdir().unwrap();
    let profile = dir.path().join("profile");
    let project = dir.path().join("proj");
    fs::create_dir_all(project.join("docs")).unwrap();
    init_profile(&profile);

    let png = tiny_png(80, 40);
    let docx_bytes = build_docx_with_extras(&png);
    let docx_path = project.join("docs").join("plan.docx");
    fs::write(&docx_path, &docx_bytes).unwrap();

    let proj_str = project.to_string_lossy().to_string();
    let projects = vec![(proj_str.clone(), "p1".to_owned())];

    // 1. officeSummary counts headings, tables, valid & dropped pictures, headers, comments, changes.
    let summary = service(
        &profile,
        &json!({ "action": "officeSummary", "projectPath": proj_str, "path": "docs/plan.docx" }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(summary["summary"]["format"], "docx");
    assert_eq!(summary["summary"]["headings"], 1);
    assert_eq!(summary["summary"]["tables"], 1);
    assert_eq!(summary["summary"]["pictures"], 1);
    assert_eq!(summary["summary"]["droppedPictures"], 2); // bad.emf + external file:// link
    assert_eq!(summary["summary"]["headers"], true);
    assert_eq!(summary["summary"]["comments"], 1);
    assert_eq!(summary["summary"]["changes"], true);

    // 2. openOfficeFile creates a document artifact with Markdown + valid PNG.
    let initial_read = read_docx_document(&docx_bytes).unwrap();
    assert!(initial_read.markdown.contains("| Metric | Value |"));
    assert!(initial_read.markdown.contains("| Latency | 12ms |"));
    assert!(initial_read.markdown.contains("[^1]: Measured locally."));

    let opened = service(
        &profile,
        &json!({ "action": "openOfficeFile", "projectPath": proj_str, "path": "docs/plan.docx", "sync": false }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    let doc_id = opened["id"].as_str().unwrap().to_owned();
    assert_eq!(opened["items"][0]["kind"], "document");
    assert_eq!(opened["items"][0]["officeFile"]["format"], "docx");

    // 3. export(format: "docx") produces a valid .docx that round-trips cleanly.
    // Header cells are exported bold + shaded (matching docx.ts) and re-imported bold (docx-import.ts).
    let exported = service(
        &profile,
        &json!({ "action": "export", "id": doc_id, "version": 1, "format": "docx" }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(exported["status"], "ready");
    assert_eq!(exported["extension"], "docx");
    let exp_bytes = STANDARD
        .decode(exported["base64"].as_str().unwrap())
        .unwrap();
    let exp_arch = OfficeArchive::open(&exp_bytes).unwrap();
    let exp_xml = exp_arch.read_utf8("word/document.xml").unwrap().unwrap();
    assert!(exp_xml.contains("<w:tblHeader/>"));
    assert!(exp_xml.contains("<w:b/>"));

    let re_read = read_docx_document(&exp_bytes).unwrap();
    assert!(re_read.markdown.contains("# Release Plan"));
    assert!(re_read.markdown.contains("**Core**"));
    assert!(
        re_read
            .markdown
            .contains("[Docs](https://example.com/docs)")
    );
    assert!(re_read.markdown.contains("| **Metric** | **Value** |"));
    assert!(re_read.markdown.contains("| --- | --- |"));
    assert!(re_read.markdown.contains("| Latency | 12ms |"));
    assert_eq!(re_read.images.len(), 1);

    // 4. saveBack succeeds, and external change triggers conflict.
    let saved = service(
        &profile,
        &json!({ "action": "saveBack", "id": doc_id, "version": 1, "sync": false, "ask": false }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(saved["path"], "docs/plan.docx");
    let disk_sum = docx_summary(&fs::read(&docx_path).unwrap()).unwrap();
    assert_eq!(disk_sum["headings"], 1);
    assert_eq!(disk_sum["tables"], 1);
    assert_eq!(disk_sum["pictures"], 1);

    // 5. Document with kettu:// diagram ref rejects DOCX export and saveBack with zero writes.
    add_version_raw(
        &profile,
        &doc_id,
        2,
        "document",
        &[(
            "document.md",
            b"# Arch\n\n![Flow](kettu://diagram/art_01J9Z3K4V5W6X7Y8Z9A0B1C2D8)\n",
        )],
        1,
    );
    let before_bytes = fs::read(&docx_path).unwrap();
    assert_eq!(
        service(
            &profile,
            &json!({ "action": "export", "id": doc_id, "version": 2, "format": "docx" }),
            None,
            &projects,
            &[],
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        service(
            &profile,
            &json!({ "action": "saveBack", "id": doc_id, "version": 2, "replace": true }),
            None,
            &projects,
            &[],
        ),
        Err("operation_restricted")
    );
    assert_eq!(fs::read(&docx_path).unwrap(), before_bytes);

    // 6. altChunk in DOCX fails cleanly with invalid_request before writes.
    let alt_docx = build_raw_zip(&[(
        "word/document.xml",
        br#"<?xml version="1.0"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:altChunk r:id="rId1" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"/></w:body></w:document>"#,
        None,
    )]);
    fs::write(project.join("docs").join("alt.docx"), &alt_docx).unwrap();
    assert_eq!(
        service(
            &profile,
            &json!({ "action": "officeSummary", "projectPath": proj_str, "path": "docs/alt.docx" }),
            None,
            &projects,
            &[],
        ),
        Err("invalid_request")
    );
}

#[test]
fn docx_tables_blank_cells_escaped_pipes_unpiped_blockquotes_and_merges_roundtrip() {
    let md = [
        "| Item | Paid | Due |",
        "| --- | --- | --- |",
        "| x \\| y | | `a | b` |",
        "| | 20 | 60 |",
        "",
        "ColA | ColB",
        "--- | ---",
        "1 | 2",
        "",
        "> | Q1 | Q2 |",
        "> | --- | --- |",
        "> | 10 | 20 |",
    ]
    .join("\n");
    let docx = export_docx_bytes("Tables", &md, &HashMap::new(), 6 * 1024 * 1024).unwrap();
    let sum = docx_summary(&docx).unwrap();
    assert_eq!(sum["tables"], 3);
    let back = read_docx_document(&docx).unwrap();
    assert!(back.markdown.contains("| **Item** | **Paid** | **Due** |"));
    assert!(back.markdown.contains("| x \\| y |  | a \\| b |"));
    assert!(back.markdown.contains("|  | 20 | 60 |"));
    assert!(back.markdown.contains("| **ColA** | **ColB** |"));
    assert!(back.markdown.contains("| **Q1** | **Q2** |"));
    assert!(back.markdown.contains("| 10 | 20 |"));

    // Vertically and horizontally merged DOCX table cells stay aligned in their columns.
    let merged_doc = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:tbl>
      <w:tr>
        <w:tc><w:p><w:r><w:t>A</w:t></w:r></w:p></w:tc>
        <w:tc><w:p><w:r><w:t>B</w:t></w:r></w:p></w:tc>
        <w:tc><w:p><w:r><w:t>C</w:t></w:r></w:p></w:tc>
      </w:tr>
      <w:tr>
        <w:tc><w:tcPr><w:vMerge w:val="restart"/></w:tcPr><w:p><w:r><w:t>West</w:t></w:r></w:p></w:tc>
        <w:tc><w:tcPr><w:gridSpan w:val="2"/></w:tcPr><w:p><w:r><w:t>Wide</w:t></w:r></w:p></w:tc>
      </w:tr>
      <w:tr>
        <w:tc><w:tcPr><w:vMerge/></w:tcPr><w:p/></w:tc>
        <w:tc><w:p><w:r><w:t>200</w:t></w:r></w:p></w:tc>
        <w:tc><w:p><w:r><w:t>300</w:t></w:r></w:p></w:tc>
      </w:tr>
    </w:tbl>
  </w:body>
</w:document>"#;
    let merged_zip = build_raw_zip(&[("word/document.xml", merged_doc.as_bytes(), None)]);
    let merged_md = read_docx_document(&merged_zip).unwrap().markdown;
    assert_eq!(
        merged_md,
        "| A | B | C |\n| --- | --- | --- |\n| West | Wide |  |\n|  | 200 | 300 |\n"
    );
}

#[test]
fn pptx_summary_open_import_export_save_back_and_diagram_delegation() {
    let dir = tempdir().unwrap();
    let profile = dir.path().join("profile");
    let project = dir.path().join("proj");
    fs::create_dir_all(project.join("decks")).unwrap();
    init_profile(&profile);

    let png = tiny_png(120, 60);
    let pptx_bytes = build_pptx_with_chart_and_notes(&png);
    let pptx_path = project.join("decks").join("review.pptx");
    fs::write(&pptx_path, &pptx_bytes).unwrap();

    let proj_str = project.to_string_lossy().to_string();
    let projects = vec![(proj_str.clone(), "p1".to_owned())];

    // 1. officeSummary on PPTX.
    let summary = service(
        &profile,
        &json!({ "action": "officeSummary", "projectPath": proj_str, "path": "decks/review.pptx" }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(summary["summary"]["format"], "pptx");
    assert_eq!(summary["summary"]["slides"], 2);
    assert_eq!(summary["summary"]["pictures"], 1);
    assert_eq!(summary["summary"]["notes"], 1);
    assert_eq!(summary["summary"]["asTables"], 1);
    assert_eq!(summary["summary"]["dropped"], 1);

    // 2. openOfficeFile + import both work natively.
    let opened = service(
        &profile,
        &json!({ "action": "openOfficeFile", "projectPath": proj_str, "path": "decks/review.pptx", "sync": false }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    let deck_id = opened["id"].as_str().unwrap().to_owned();
    assert_eq!(opened["items"][0]["kind"], "slides");
    assert_eq!(opened["items"][0]["pages"], 2);

    let imported = service(
        &profile,
        &json!({ "action": "import", "path": pptx_path.to_string_lossy(), "project": proj_str }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(imported["status"], "imported");

    // 3. export(format: "pptx") on rich layouts round-trips cleanly.
    let rich_deck = json!({
        "title": "Launch Deck",
        "theme": "dark",
        "aspect": "16:9",
        "slides": [
            { "layout": "title", "title": "Oinas 2.0", "subtitle": "Native desktop", "notes": "Welcome everyone." },
            { "layout": "stats", "title": "Metrics", "stats": [{ "value": "12ms", "label": "P95" }] },
            { "layout": "table", "title": "Plan", "columns": ["Phase", "Owner"], "rows": [["Alpha", "Core"]] }
        ]
    });
    let rich_bytes =
        export_pptx_bytes("Launch Deck", &rich_deck, &HashMap::new(), 6 * 1024 * 1024).unwrap();
    let rich_sum = pptx_summary(&rich_bytes).unwrap();
    assert_eq!(rich_sum["slides"], 3);
    assert_eq!(rich_sum["notes"], 1);
    let rich_read = read_pptx_deck(&rich_bytes).unwrap();
    assert_eq!(rich_read.deck["slides"][0]["notes"], "Welcome everyone.");

    // 4. saveBack on deck succeeds, and adding an embedded diagram refuses PPTX export/saveBack.
    let saved = service(
        &profile,
        &json!({ "action": "saveBack", "id": deck_id, "version": 1, "sync": false, "ask": false }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(saved["path"], "decks/review.pptx");

    service(
        &profile,
        &json!({
            "action": "writeContent",
            "id": deck_id,
            "baseVersion": 1,
            "text": r#"{"slides":[{"layout":"diagram","title":"System","diagram":"art_01J9Z3K4V5W6X7Y8Z9A0B1C2D8"}]}"#,
        }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    let before = fs::read(&pptx_path).unwrap();
    assert_eq!(
        service(
            &profile,
            &json!({ "action": "export", "id": deck_id, "version": 2, "format": "pptx" }),
            None,
            &projects,
            &[],
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        service(
            &profile,
            &json!({ "action": "saveBack", "id": deck_id, "version": 2, "replace": true }),
            None,
            &projects,
            &[],
        ),
        Err("operation_restricted")
    );
    assert_eq!(fs::read(&pptx_path).unwrap(), before);
}

#[test]
fn pptx_smartart_diagram_import_and_embedded_diagram_delegation() {
    let pres = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
  xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <p:sldIdLst><p:sldId id="256" r:id="rId1"/></p:sldIdLst>
  <p:sldSz cx="9144000" cy="5143500" type="screen16x9"/>
</p:presentation>"#;
    let pres_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide1.xml"/>
</Relationships>"#;
    let slide1 = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
  xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
  xmlns:dgm="http://schemas.openxmlformats.org/drawingml/2006/diagram"
  xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <p:cSld><p:spTree>
    <p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr>
    <p:grpSpPr/>
    <p:graphicFrame>
      <p:nvGraphicFramePr><p:cNvPr id="2" name="SmartArt"/><p:cNvGraphicFramePr/><p:nvPr/></p:nvGraphicFramePr>
      <p:xfrm><a:off x="500000" y="500000"/><a:ext cx="6000000" cy="3000000"/></p:xfrm>
      <a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/diagram">
        <dgm:relIds r:dm="rIdData"/>
      </a:graphicData></a:graphic>
    </p:graphicFrame>
  </p:spTree></p:cSld>
</p:sld>"#;
    let slide1_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rIdData" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/diagramData" Target="../diagrams/data1.xml"/>
  <Relationship Id="rIdDraw" Type="http://schemas.microsoft.com/office/2007/relationships/diagramDrawing" Target="../diagrams/drawing1.xml"/>
</Relationships>"#;
    let data1 = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<dgm:dataModel xmlns:dgm="http://schemas.openxmlformats.org/drawingml/2006/diagram"
  xmlns:dsp="http://schemas.microsoft.com/office/drawing/2008/diagram">
  <dgm:extLst><dgm:ext uri="http://schemas.microsoft.com/office/drawing/2008/diagram">
    <dsp:dataModelExt relId="rIdDraw"/>
  </dgm:ext></dgm:extLst>
</dgm:dataModel>"#;
    let drawing1 = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<dsp:drawing xmlns:dsp="http://schemas.microsoft.com/office/drawing/2008/diagram"
  xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
  <dsp:spTree>
    <dsp:nvGrpSpPr><dsp:cNvPr id="0" name=""/><dsp:cNvGrpSpPr/></dsp:nvGrpSpPr>
    <dsp:grpSpPr/>
    <dsp:sp>
      <dsp:nvSpPr><dsp:cNvPr id="1" name="Step 1"/><dsp:cNvSpPr/></dsp:nvSpPr>
      <dsp:spPr>
        <a:xfrm><a:off x="0" y="0"/><a:ext cx="2000000" cy="800000"/></a:xfrm>
        <a:prstGeom prst="roundRect"><a:avLst/></a:prstGeom>
        <a:solidFill><a:srgbClr val="1F6FEB"/></a:solidFill>
      </dsp:spPr>
      <dsp:txBody><a:bodyPr/><a:p><a:r><a:t>Ingest</a:t></a:r></a:p></dsp:txBody>
    </dsp:sp>
  </dsp:spTree>
</dsp:drawing>"#;

    let pptx = build_raw_zip(&[
        ("ppt/presentation.xml", pres.as_bytes(), None),
        (
            "ppt/_rels/presentation.xml.rels",
            pres_rels.as_bytes(),
            None,
        ),
        ("ppt/slides/slide1.xml", slide1.as_bytes(), None),
        (
            "ppt/slides/_rels/slide1.xml.rels",
            slide1_rels.as_bytes(),
            None,
        ),
        ("ppt/diagrams/data1.xml", data1.as_bytes(), None),
        ("ppt/diagrams/drawing1.xml", drawing1.as_bytes(), None),
    ]);
    let imported = read_pptx_deck(&pptx).unwrap();
    assert_eq!(imported.report.dropped, 0);
    let els = imported.deck["slides"][0]["elements"].as_array().unwrap();
    assert_eq!(els.len(), 1);
    assert_eq!(els[0]["type"], "shape");
    assert_eq!(els[0]["shape"], "round-rect");
    assert_eq!(els[0]["text"], "Ingest");
    assert_eq!(els[0]["fill"], "#1f6feb");

    // Bullets slide with embedded Oinas diagram returns Unsupported cleanly.
    let bullets_with_diagram = json!({
        "slides": [{
            "layout": "bullets",
            "title": "Overview",
            "bullets": ["Fast"],
            "diagram": "art_01J9Z3K4V5W6X7Y8Z9A0B1C2D8"
        }]
    });
    assert_eq!(
        export_pptx_bytes(
            "Deck",
            &bullets_with_diagram,
            &HashMap::new(),
            6 * 1024 * 1024
        ),
        Err(OfficeError::Unsupported)
    );
    let element_diagram = json!({
        "slides": [{
            "layout": "blank",
            "elements": [{
                "type": "diagram",
                "x": 20, "y": 20, "w": 400, "h": 300,
                "diagram": "art_01J9Z3K4V5W6X7Y8Z9A0B1C2D8"
            }]
        }]
    });
    assert_eq!(
        export_pptx_bytes("Deck", &element_diagram, &HashMap::new(), 6 * 1024 * 1024),
        Err(OfficeError::Unsupported)
    );
}

#[test]
fn security_rejects_unsafe_zip_paths_symlinks_duplicates_bombs_and_xxe() {
    // 1. Path traversal, leading slash, backslash, drive letter, and control-byte paths rejected.
    let traversal = build_raw_zip(&[("../evil.xml", b"<a/>", None)]);
    assert_eq!(
        OfficeArchive::open(&traversal).err(),
        Some(ArchiveError::Unsafe)
    );

    let nested_traversal = build_raw_zip(&[("word/../evil.xml", b"<a/>", None)]);
    assert_eq!(
        OfficeArchive::open(&nested_traversal).err(),
        Some(ArchiveError::Unsafe)
    );

    let abs_path = build_raw_zip(&[("/etc/passwd", b"root", None)]);
    assert_eq!(
        OfficeArchive::open(&abs_path).err(),
        Some(ArchiveError::Unsafe)
    );

    let backslash = build_raw_zip(&[("word\\document.xml", b"<a/>", None)]);
    assert_eq!(
        OfficeArchive::open(&backslash).err(),
        Some(ArchiveError::Unsafe)
    );

    let drive_path = build_raw_zip(&[("C:evil.xml", b"<a/>", None)]);
    assert_eq!(
        OfficeArchive::open(&drive_path).err(),
        Some(ArchiveError::Unsafe)
    );

    let control_path = build_raw_zip(&[("word/bad\x00.xml", b"<a/>", None)]);
    assert_eq!(
        OfficeArchive::open(&control_path).err(),
        Some(ArchiveError::Unsafe)
    );

    // 2. Real Unix symlink (0o120777), FIFO (0o010644), char device (0o020600), and dir-mode
    //    mismatch rejected; regular file (0o100644) from the same raw builder succeeds.
    assert_eq!(ieee_crc32(b"123456789"), 0xcbf4_3926);
    let regular_raw = build_stored_zip_raw(&[RawZipSpec {
        name: "word/document.xml",
        data: b"<a/>",
        unix_mode: 0o100_644,
        method: 0,
        declared_size: None,
    }]);
    let opened_raw = OfficeArchive::open(&regular_raw).unwrap();
    assert_eq!(
        opened_raw.get("word/document.xml"),
        Some(b"<a/>".as_slice())
    );

    let symlink = build_stored_zip_raw(&[RawZipSpec {
        name: "word/link.xml",
        data: b"/etc/passwd",
        unix_mode: 0o120_777,
        method: 0,
        declared_size: None,
    }]);
    assert_eq!(
        OfficeArchive::open(&symlink).err(),
        Some(ArchiveError::Unsafe)
    );

    let fifo = build_stored_zip_raw(&[RawZipSpec {
        name: "word/pipe.xml",
        data: b"",
        unix_mode: 0o010_644,
        method: 0,
        declared_size: None,
    }]);
    assert_eq!(OfficeArchive::open(&fifo).err(), Some(ArchiveError::Unsafe));

    let char_dev = build_stored_zip_raw(&[RawZipSpec {
        name: "word/dev.xml",
        data: b"",
        unix_mode: 0o020_600,
        method: 0,
        declared_size: None,
    }]);
    assert_eq!(
        OfficeArchive::open(&char_dev).err(),
        Some(ArchiveError::Unsafe)
    );

    let dir_without_slash = build_stored_zip_raw(&[RawZipSpec {
        name: "word/sub",
        data: b"",
        unix_mode: 0o040_755,
        method: 0,
        declared_size: None,
    }]);
    assert_eq!(
        OfficeArchive::open(&dir_without_slash).err(),
        Some(ArchiveError::Unsafe)
    );

    let dir_with_payload = build_stored_zip_raw(&[RawZipSpec {
        name: "word/sub/",
        data: b"hidden",
        unix_mode: 0o040_755,
        method: 0,
        declared_size: None,
    }]);
    assert_eq!(
        OfficeArchive::open(&dir_with_payload).err(),
        Some(ArchiveError::Unsafe)
    );

    let forged_oversized = build_stored_zip_raw(&[RawZipSpec {
        name: "word/document.xml",
        data: b"<w:document/>",
        unix_mode: 0o100_644,
        method: 8,
        declared_size: Some(200 * 1024 * 1024),
    }]);
    assert_eq!(
        OfficeArchive::open(&forged_oversized).err(),
        Some(ArchiveError::TooLarge)
    );

    let unsupported_method = build_stored_zip_raw(&[RawZipSpec {
        name: "word/document.xml",
        data: b"<w:document/>",
        unix_mode: 0o100_644,
        method: 12,
        declared_size: None,
    }]);
    assert_eq!(
        OfficeArchive::open(&unsupported_method).err(),
        Some(ArchiveError::Unsupported)
    );

    // 3. Case-insensitive duplicate entries rejected.
    let dup = build_raw_zip(&[
        ("word/document.xml", b"<document/>", None),
        ("word/Document.xml", b"<document/>", None),
    ]);
    assert_eq!(OfficeArchive::open(&dup).err(), Some(ArchiveError::Unsafe));

    // 4. Zip bomb (high-ratio compressed zero payload > 16 MiB) rejected without OOM.
    let big_zeros = vec![b'A'; 17 * 1024 * 1024];
    let bomb = build_raw_zip(&[("xl/workbook.xml", &big_zeros, None)]);
    assert!(bomb.len() < 100 * 1024); // compresses tiny
    assert_eq!(
        OfficeArchive::open(&bomb).err(),
        Some(ArchiveError::TooLarge)
    );

    // 5. XML DOCTYPE / XXE and unknown entity declarations rejected.
    let xxe = r#"<?xml version="1.0"?>
<!DOCTYPE foo [<!ENTITY xxe SYSTEM "file:///etc/passwd">]>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>&xxe;</w:t></w:r></w:p></w:body></w:document>"#;
    assert_eq!(parse_xml(xxe).err(), Some(XmlError::Unsafe));
    assert_eq!(
        parse_xml("<root>&custom;</root>").err(),
        Some(XmlError::Unsafe)
    );

    let xxe_docx = build_raw_zip(&[("word/document.xml", xxe.as_bytes(), None)]);
    assert!(docx_summary(&xxe_docx).is_err());

    // 6. Corrupt XLSX in import returns failed/unreadable rather than false success.
    let dir = tempdir().unwrap();
    let profile = dir.path().join("profile");
    let project = dir.path().join("proj");
    fs::create_dir_all(&project).unwrap();
    init_profile(&profile);
    let corrupt = project.join("broken.xlsx");
    fs::write(&corrupt, b"PK\x03\x04not-a-valid-zip").unwrap();
    let proj_str = project.to_string_lossy().to_string();
    let projects = vec![(proj_str.clone(), "p1".to_owned())];
    let res = service(
        &profile,
        &json!({ "action": "import", "path": corrupt.to_string_lossy(), "project": proj_str }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(res["status"], "failed");
    assert_eq!(res["reason"], "unreadable");

    // 7. DOCX export also rejects oversized output cleanly.
    let huge_md = "hello ".repeat(1_000);
    assert!(export_docx_bytes("Doc", &huge_md, &HashMap::new(), 64).is_err());
    assert!(xlsx_summary(&bomb).is_err());
}
