use super::{MAX_INFO_BYTES, info, visit_lines};

fn lines(content: &[u8]) -> Vec<String> {
    let mut lines = Vec::new();
    assert!(visit_lines(content, |line| {
        lines.push(line);
        true
    }));
    lines
}

#[test]
fn dictionary_prefers_first_literal_then_first_hex_in_any_order() {
    let bytes = b"/TitleMore(no) /Title <4869> /Title (a\\(b\\)\\040caf\xe9) /Title(later)
        /Title<41> /Author\x0b() /Author\xa0<FEFF 4F60 597D D83E DD8A>";
    assert_eq!(info(bytes, b"Title"), ["a(b) caf\u{e9}", "Hi"]);
    assert_eq!(info(bytes, b"Author"), ["", "你好🦊"]);
}

#[test]
fn dictionary_skips_invalid_and_oversized_candidates_without_returning_prefixes() {
    let mut bytes =
        b"/Title (nested (text)) /Title (bad\\\njoin) /Title <> /Title <00xx> /Title (".to_vec();
    bytes.extend(std::iter::repeat_n(b'a', MAX_INFO_BYTES + 1));
    bytes.extend_from_slice(b") /Title <");
    bytes.extend(std::iter::repeat_n(b'4', MAX_INFO_BYTES + 1));
    bytes.extend_from_slice(b"> /Title (ok) /Title <41>");
    assert_eq!(info(&bytes, b"Title"), ["ok", "A"]);
    assert!(info(&bytes, b"Author").is_empty());
}

#[test]
fn literals_preserve_nested_text_escapes_octal_and_latin1() {
    let content = b"BT (outer(inner)\\(x\\)\\\\) Tj (\\101\\777\\1x\\q\x80) ' \
        (a\\\r\nb\\\nc\\\rd\\n\\r\\t\\b\\f) \" ET";
    assert_eq!(
        lines(content),
        ["outer(inner)(x)\\ A\u{ff}\x01xq\u{80} abcd\n\r\t\x08\x0c"]
    );
}

#[test]
fn hex_decodes_bom_pairs_odd_digits_and_stops_on_invalid_input() {
    assert_eq!(
        lines(b"BT <FeFf 4F60 597D D83E DD8A 61> Tj <e9\xa04> ' <41xF42> \" ET"),
        ["你好🦊 \u{e9}@ A"]
    );
    assert_eq!(lines(b"BT <feffD8000041> Tj ET"), ["\u{fffd}A"]);
}

#[test]
fn arrays_join_mixed_parts_and_observe_the_negative_kerning_threshold() {
    let stream = br"BT [-200 (a) 100 (b) -179.99 (c) -180 <64> -180.5 (e)] TJ
        [() -181 (f)] TJ [(skip)] TJx (g) Tj ET";
    assert_eq!(lines(stream), ["abc d e  f g"]);
}

#[test]
fn block_boundaries_and_operator_lookahead_match_the_preview() {
    let content = b"_BT (no) Tj ET BT2 (no) Tj ET \xe9BT (yes) Tj ET_ (more) Tj ET
        BT (skip) Tx () Tj (kept) TjX ET BT (unfinished) Tj";
    assert_eq!(lines(content), ["yes more", " kept"]);
    let stream = format!(
        "BT (a){:14}Tj (b){:15}Tj <63>{:13}Tj <64>{:14}Tj [(e)]{:13}TJ [(f)]{:14}TJ ET",
        "", "", "", "", "", ""
    );
    assert_eq!(lines(stream.as_bytes()), ["a c e"]);
}

#[test]
fn malformed_arrays_fall_back_to_standalone_operators_and_stop_at_block_end() {
    let mut content = b"BT ".to_vec();
    content.extend(std::iter::repeat_n(b'[', 4096));
    content.extend_from_slice(b"(visible) Tj (unterminated ET BT <bad (ok) Tj ET");
    assert_eq!(lines(&content), ["visible", "ok"]);
}

#[test]
fn visitor_receives_raw_chunks_and_can_stop_before_the_next_block() {
    let mut visited = Vec::new();
    assert!(!visit_lines(
        b"BT () Tj ET BT (  raw  ) Tj ET BT (next) Tj ET",
        |line| {
            visited.push(line);
            false
        }
    ));
    assert_eq!(visited, ["  raw  "]);
}
