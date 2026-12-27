use super::*;
use crate::base64::encode_base64;
use serde_json::json;

fn png() -> Vec<u8> {
    let mut encoded = Cursor::new(Vec::new());
    image::RgbaImage::new(30, 16)
        .write_to(&mut encoded, image::ImageFormat::Png)
        .unwrap();
    encoded.into_inner()
}

#[test]
fn media_checks_actual_format_size_dimensions_and_pixels() {
    let bytes = png();
    let valid = decode_raster("image/png", bytes.clone(), Some(30), Some(16)).unwrap();
    assert_eq!(valid.dimensions, (30, 16));
    assert_eq!(valid.original.unwrap().bytes().as_ref(), bytes);
    assert!(matches!(
        decode_raster("image/webp", bytes.clone(), None, None),
        Err(Problem::Invalid)
    ));
    assert!(matches!(
        decode_raster("image/png", bytes.clone(), Some(42), None),
        Err(Problem::Invalid)
    ));
    let mut value = json!({"status":"ready","mimeType":"image/png","size":bytes.len()+1,"base64":encode_base64(&bytes)});
    assert!(matches!(
        decode(serde_json::from_value(value.clone()).unwrap()),
        Err(Problem::Invalid)
    ));
    value["size"] = json!(MAX_BYTES + 1);
    assert!(matches!(
        decode(serde_json::from_value(value).unwrap()),
        Err(Problem::TooLarge)
    ));
    let mut wide = Cursor::new(Vec::new());
    image::RgbaImage::new(MAX_EDGE + 1, 1)
        .write_to(&mut wide, image::ImageFormat::Png)
        .unwrap();
    assert!(matches!(
        decode_raster("image/png", wide.into_inner(), None, None),
        Err(Problem::TooLarge)
    ));
}

#[test]
fn thumbnail_is_only_an_original_when_there_is_no_source() {
    for source in [
        json!({"kind":"thumb"}),
        json!({"kind":"file","path":"lake.png"}),
    ] {
        let picture: Picture = serde_json::from_value(json!({
            "source":source, "thumb":format!("data:image/png;base64,{}", encode_base64(&png()))
        }))
        .unwrap();
        let decoded = decode_thumb(&picture).unwrap();
        assert_eq!(decoded.original.is_some(), source["kind"] == "thumb");
    }
}

#[test]
fn folded_rows_keep_earlier_images_for_the_badge_and_viewer() {
    let mut cache = ThreadImages::default();
    let all: Vec<_> = (1..=14)
        .map(|i| Picture::file(format!("{i}.png")))
        .collect();
    cache.entries.insert(
        all[13].clone(),
        Cached {
            used: Cell::new(0),
            result: Err(Problem::Missing),
        },
    );
    let (pictures, first) = cache.strip_pictures(all.clone(), 3).unwrap();
    assert_eq!(pictures.len(), 13);
    assert_eq!(first, 10);
    assert_eq!(pictures[0], Picture::file("1.png".into()));
    assert_eq!(pictures[12], Picture::file("13.png".into()));
    for picture in &all[2..] {
        cache.entries.insert(
            picture.clone(),
            Cached {
                used: Cell::new(0),
                result: Err(Problem::Missing),
            },
        );
    }
    assert!(cache.strip_pictures(all, 3).is_none());
}
