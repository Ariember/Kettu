#[path = "../asset_build.rs"]
mod asset_build;

use asset_build::{generate, references};
use std::{cell::Cell, collections::BTreeSet, ffi::OsStr, fs, io, process::Command};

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

#[cfg(unix)]
#[test]
fn generated_asset_preserves_unix_permissions() -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir()?;
    let name = "generated-asset";
    generate(dir.path(), b"asset", &[], |stage, _| {
        let asset = stage.join(name);
        fs::write(&asset, b"fixture")?;
        fs::set_permissions(asset, fs::Permissions::from_mode(0o755))?;
        Ok(BTreeSet::new())
    })?;
    let mode = fs::metadata(dir.path().join(name))?.permissions().mode();
    assert_eq!(mode & 0o777, 0o755);
    Ok(())
}

#[test]
fn icon_cache_follows_esm_exports_and_relinked_packages() -> io::Result<()> {
    fn node(args: &[&OsStr]) -> io::Result<String> {
        let mut command = Command::new("node");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000); // CREATE_NO_WINDOW
        }
        let result = command
            .env_remove("CARGO_FEATURE_VISUAL_TESTS")
            .args(args)
            .output()?;
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        String::from_utf8(result.stdout).map_err(io::Error::other)
    }

    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let out = root.join("out");
    fs::create_dir(&out)?;
    // Run the real compiler against a private package, without starting Vite.
    for path in [
        "native/desktop/assets.mjs",
        "native/desktop/badge-image.mjs",
        "native/desktop/preview/frame-theme.ts",
        "src/shared/shortcuts.ts",
        "src/shared/notification-sounds.ts",
        "src/shared/contrast-pairs.json",
        "tools/lint/contrast.mjs",
    ] {
        let dest = root.join(path);
        fs::create_dir_all(dest.parent().unwrap())?;
        fs::copy(format!("../../{path}"), dest)?;
    }
    fs::write(
        root.join("native/desktop/settings-assets.mjs"),
        "export function compileSettings() {}",
    )?;
    fs::write(
        root.join("native/desktop/file-icons.mjs"),
        "export function compileFileIcons() {}",
    )?;
    let package = root.join("node_modules/@hugeicons/core-free-icons");
    fs::create_dir_all(package.parent().unwrap())?;
    let exports = r#"{
        "exports": {
            "./FixtureIcon": {"import": "./first.mjs"},
            "./Folder01Icon": "./folder.mjs"
        }
    }"#;
    let glyph = |id: &str| format!(r#"export default [["path", {{"id":"{id}"}}]]"#);
    let install = |version: &str| -> io::Result<()> {
        let store = root.join(version);
        fs::create_dir(&store)?;
        fs::write(store.join("package.json"), exports)?;
        fs::write(store.join("first.mjs"), glyph(version))?;
        fs::write(store.join("other.mjs"), glyph("alternate"))?;
        fs::write(store.join("folder.mjs"), glyph("implicit-folder"))?;
        node(&[
            "-e".as_ref(),
            "require('node:fs').symlinkSync(process.argv[1], process.argv[2], 'junction')".as_ref(),
            store.as_os_str(),
            package.as_os_str(),
        ])?;
        Ok(())
    };
    install("original")?;
    let manifest = br#"{"icons":["FixtureIcon"],"colors":[],"settings":[]}"#;
    let compiler = root.join("native/desktop/assets.mjs");
    let build = || {
        generate(&out, manifest, &[], |stage, refs| {
            let stdout = node(&[compiler.as_os_str(), stage.as_os_str(), refs.as_os_str()])?;
            Ok(stdout
                .lines()
                .filter_map(|line| line.strip_prefix("cargo:rerun-if-changed="))
                .map(Into::into)
                .collect())
        })
    };
    let icons = || fs::read_to_string(out.join("icons.rs"));
    let tracked = build()?;
    for name in ["package.json", "first.mjs", "folder.mjs"] {
        assert!(tracked.contains(&package.join(name)));
    }
    assert!(icons()?.contains(r#"id="original""#));
    assert!(icons()?.contains(r#"id="implicit-folder""#));
    fs::write(package.join("other.mjs"), glyph("unreferenced"))?;
    let hit = generate(&out, manifest, &[], |_, _| panic!("unused icon ran Node"))?;
    assert_eq!(hit, tracked);

    fs::write(package.join("first.mjs"), glyph("edited"))?;
    build()?;
    assert!(icons()?.contains(r#"id="edited""#));

    // Keep the old store intact and the manifest identical across the relink.
    fs::rename(&package, root.join("old-link"))?;
    install("replacement")?;
    assert_eq!(build()?, tracked);
    assert!(icons()?.contains(r#"id="replacement""#));

    fs::write(
        package.join("package.json"),
        exports.replace("first", "other"),
    )?;
    let updated = build()?;
    assert!(!updated.contains(&package.join("first.mjs")));
    assert!(updated.contains(&package.join("other.mjs")));
    assert!(icons()?.contains(r#"id="alternate""#));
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
