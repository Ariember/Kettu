#[path = "../asset_build.rs"]
mod asset_build;

use asset_build::{generate, references};
use std::{cell::Cell, collections::BTreeSet, fs, io};

#[test]
fn only_unique_asset_references_and_target_affect_the_manifest() -> io::Result<()> {
    let src = tempfile::tempdir()?;
    let nested = src.path().join("views");
    fs::create_dir(&nested)?;
    let view = nested.join("view.rs");
    fs::write(
        &view,
        r#"theme.c(
            "fg"
        ).setting( "general.title" ); icon("Folder01Icon");
        icon("lowerIcon"); icon("No-Icon"); theme.c(variable);"#,
    )?;
    let read = || references(src.path(), "windows", false);
    let expected = read()?;
    let manifest: serde_json::Value = serde_json::from_slice(&expected)?;
    assert_eq!(manifest["icons"], serde_json::json!(["Folder01Icon"]));
    assert_eq!(manifest["colors"], serde_json::json!(["fg"]));
    assert_eq!(manifest["settings"], serde_json::json!(["general.title"]));
    fs::write(src.path().join("main.rs"), r#"icon("Folder01Icon");"#)?;
    fs::write(src.path().join("ignored.txt"), r#"icon("TrashIcon");"#)?;
    assert_eq!(read()?, expected);
    assert_ne!(references(src.path(), "other", false)?, expected);
    assert_ne!(references(src.path(), "windows", true)?, expected);
    let extra = src.path().join("extra.rs");
    for source in [r#""Add01Icon""#, r#"t.c("new")"#, r#"t.setting("new")"#] {
        fs::write(&extra, source)?;
        assert_ne!(read()?, expected);
        fs::remove_file(&extra)?;
        assert_eq!(read()?, expected);
    }
    Ok(())
}

#[test]
fn cache_replays_imports_and_repairs_outputs_without_rewriting_other_files() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let out = root.join("out");
    let assets = root.join("assets");
    fs::create_dir(&assets)?;
    fs::create_dir(&out)?;
    let token = assets.join("tokens.css");
    let imported = root.join("imported.ts");
    let lock = root.join("lock");
    let generated = out.join("generated.rs");
    let stable = out.join("font.ttf");
    let calls = Cell::new(0);
    let build = |manifest: &[u8]| {
        generate(
            &out,
            manifest,
            &[assets.clone(), lock.clone()],
            |stage, refs| {
                calls.set(calls.get() + 1);
                assert_eq!(fs::read(refs)?, manifest);
                fs::write(stage.join("font.ttf"), "same")?;
                fs::write(stage.join("generated.rs"), manifest)?;
                Ok(BTreeSet::from([imported.clone()]))
            },
        )
    };
    for path in [&token, &imported, &lock] {
        fs::write(path, "old")?;
    }
    let tracked = build(b"first")?;
    assert!(tracked.contains(&imported));
    assert!(tracked.contains(&generated));
    assert_eq!(build(b"first")?, tracked);
    assert_eq!(calls.get(), 1);
    let original_time = fs::metadata(&stable)?.modified()?;
    for path in [&token, &imported, &lock, &generated] {
        fs::write(path, "new")?;
        build(b"first")?;
    }
    assert_eq!(calls.get(), 5);
    fs::remove_file(&generated)?;
    build(b"first")?;
    assert_eq!(fs::read(&generated)?, b"first");
    build(b"second")?;
    assert_eq!(calls.get(), 7);
    assert_eq!(fs::read(generated)?, b"second");
    assert_eq!(fs::metadata(stable)?.modified()?, original_time);
    Ok(())
}

#[test]
fn failed_compilation_never_publishes_partial_files_or_a_cache_hit() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let out = dir.path();
    let output = out.join("icons.rs");
    fs::write(&output, "previous")?;
    let failed = generate(out, b"icons", &[], |stage, _| {
        fs::write(stage.join("icons.rs"), "incomplete")?;
        fs::write(stage.join("obsolete"), "")?;
        Err(io::Error::other("unknown icon"))
    });
    assert_eq!(failed.unwrap_err().to_string(), "unknown icon");
    assert_eq!(fs::read_to_string(&output)?, "previous");
    generate(out, b"icons", &[], |stage, _| {
        fs::write(stage.join("icons.rs"), "complete")?;
        Ok(BTreeSet::new())
    })?;
    assert_eq!(fs::read_to_string(output)?, "complete");
    assert!(!out.join("obsolete").exists());
    Ok(())
}
