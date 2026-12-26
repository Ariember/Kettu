use std::io::Write;

use flate2::{Compression, write::ZlibEncoder};

use super::*;

#[test]
fn header_checks_the_prefix_and_latin1_word_boundaries() {
    for invalid in ["%PDF-1.", "%PDF-.7", "%PDF-1x7", " %PDF-1.7"] {
        assert!(header(invalid.as_bytes()).is_none());
    }
    let info = header(
        b"%PDF-12.003\n/Encrypt1 /Encrypt_ /Encrypted /Type/Page_ /Type/Page2 \
          /Type/PagesExtra /Type/Page\xff /Type\x0b/Page\n",
    )
    .unwrap();
    assert_eq!(info.version, "12.003");
    assert!(!info.encrypted);
    assert_eq!(info.page_count, 2);
    assert!(header(b"%PDF-1.7 /Encrypt\xff").unwrap().encrypted);
}

#[test]
fn page_tree_uses_the_largest_valid_count_then_falls_back_to_page_objects() {
    let info = header(
        b"%PDF-1.7 /Type/Pages /Count 0007 /Type\xa0/Pages /Count\xa042 \
          /Type/Pages /Count 100001 /Count 99999 /Type/Pages /Count 4 /Type/Page",
    )
    .unwrap();
    assert_eq!(info.page_count, 42);
    for (gap, expected) in [(400, 100_000), (401, 1)] {
        let bytes = format!(
            "%PDF-2.0 /Type/Pages{}/Count 100000 /Type/Pages /Count 9999999999999 /Type/Page",
            " ".repeat(gap)
        );
        assert_eq!(header(bytes.as_bytes()).unwrap().page_count, expected);
    }
}

#[test]
fn streams_trim_one_line_ending_and_borrow_unfiltered_bytes() {
    let input = b"<< /FilterX /Subtype/Image_ >>\x0bstream\r\nBT (a) Tj ET\r\nendstream\n\
                  <<>>stream\n\nendstream\n<<>> stream\nBT (b) Tj ET\n\nendstream\n\
                  <<>>stream\nunterminated";
    let mut found = streams(input);
    let first = found.next().unwrap().decode().unwrap().unwrap();
    assert!(matches!(first, Cow::Borrowed(_)));
    assert_eq!(first.as_ref(), b"BT (a) Tj ET");
    assert_eq!(found.next().unwrap().decode(), Ok(None));
    let last = found.next().unwrap().decode().unwrap().unwrap();
    assert_eq!(last.as_ref(), b"BT (b) Tj ET\n");
    assert!(found.next().is_none());
}

#[test]
fn dictionary_scan_respects_the_window_and_recovers_after_failed_markers() {
    let object = |len| format!("<<{}>>stream\nBT\nendstream\n", " ".repeat(len));
    let bytes = object(MAX_DICT_BODY + 1) + &">>stream\n".repeat(200) + &object(MAX_DICT_BODY);
    assert_eq!(streams(bytes.as_bytes()).count(), 1);
}

#[test]
fn images_fonts_and_unknown_filters_are_skipped_before_inflation() {
    for dict in [
        "/Filter/FlateDecode /Subtype /Image",
        "/Subtype/Type1C /Filter/FlateDecode",
        "/Filter [/ASCII85Decode /FlateDecode]",
        "/Filter/FlateDecodeExtra",
    ] {
        let stream = Stream {
            dict: dict.as_bytes(),
            raw: b"not zlib",
        };
        assert_eq!(stream.decode(), Ok(None));
    }
}

fn compress(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}

fn decode_flate(raw: &[u8]) -> Result<Option<Cow<'_, [u8]>>, ()> {
    Stream {
        dict: b"/Filter [ /FlateDecode ]",
        raw,
    }
    .decode()
}

#[test]
fn flate_requires_a_complete_stream_and_valid_checksum() {
    let body = b"BT (hello) Tj ET";
    let mut raw = compress(body);
    let decoded = decode_flate(&raw).unwrap().unwrap();
    assert!(matches!(decoded, Cow::Owned(_)));
    assert_eq!(decoded.as_ref(), body);
    assert_eq!(decode_flate(&raw[..raw.len() - 1]), Err(()));
    *raw.last_mut().unwrap() ^= 1;
    assert_eq!(decode_flate(&raw), Err(()));
    assert_eq!(decode_flate(b"garbage"), Err(()));
}

#[test]
fn stream_limits_distinguish_skipped_inputs_from_failed_inflates() {
    let body = vec![b'a'; MAX_STREAM_BYTES + 1];
    assert_eq!(decode_flate(&body), Ok(None));
    let exact = compress(&body[..MAX_STREAM_BYTES]);
    assert_eq!(
        decode_flate(&exact).unwrap().unwrap().len(),
        MAX_STREAM_BYTES
    );
    assert_eq!(decode_flate(&compress(&body)), Err(()));
}
