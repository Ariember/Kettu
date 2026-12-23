use std::{env, fs, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=../../package.json");
    let package: serde_json::Value =
        serde_json::from_slice(&fs::read("../../package.json").expect("Kettu package manifest"))
            .expect("Invalid package.json");
    let version = package["version"].as_str().expect("Kettu version");
    assert!(!version.trim().is_empty() && !version.contains(['\r', '\n']));
    println!("cargo:rustc-env=KETTU_APP_VERSION={version}");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    for name in ["inter", "manrope", "jetbrains-mono", "source-serif-4"] {
        let path = format!(
            "../../node_modules/@fontsource-variable/{name}/files/{name}-latin-wght-normal.woff2"
        );
        println!("cargo:rerun-if-changed={path}");
        let bytes = fs::read(&path).unwrap_or_else(|err| {
            panic!(
                "Cannot read {path}: {err}. Run pnpm install --frozen-lockfile at the repo root."
            )
        });
        let ttf = woff2_patched::convert_woff2_to_ttf(&mut bytes.as_slice())
            .unwrap_or_else(|err| panic!("Invalid {name} font: {err}"));
        fs::write(out.join(format!("{name}.ttf")), ttf).unwrap();
    }
    for path in [
        "src",
        "assets.mjs",
        "web-surface",
        "badge-image.mjs",
        "settings-assets.mjs",
        "settings-rows.mjs",
        "../../src/shared/settings-catalog.ts",
        "../../pnpm-lock.yaml",
        "../../tools/lint/contrast.mjs",
        "../../src/shared/shortcuts.ts",
        "../../src/shared/notification-sounds.ts",
        "../../src/shared/locales/en/common.json",
        "../../src/shared/locales/zh-CN/common.json",
        "../../src/shared/locales/en/settings.json",
        "../../src/shared/locales/zh-CN/settings.json",
        "../../src/shared/locales/en/marketplace.json",
        "../../src/shared/locales/zh-CN/marketplace.json",
        "../../src/shared/locales/en/report.json",
        "../../src/shared/locales/zh-CN/report.json",
        "../../src/shared/locales/en/updates.json",
        "../../src/shared/locales/zh-CN/updates.json",
        "../../src/shared/locales/en/usage.json",
        "../../src/shared/locales/zh-CN/usage.json",
        "../../src/shared/locales/en/session.json",
        "../../src/shared/locales/zh-CN/session.json",
        "../../src/shared/locales/en/shell.json",
        "../../src/shared/locales/zh-CN/shell.json",
        "assets",
    ] {
        println!("cargo:rerun-if-changed={path}");
    }
    if env::var_os("CARGO_FEATURE_VISUAL_TESTS").is_some() {
        // themes-fixture.mjs also reports each of its imported TS sources.
        println!("cargo:rerun-if-changed=preview/themes-fixture.mjs");
        println!("cargo:rerun-if-changed=preview/host-import.mjs");
        println!("cargo:rerun-if-changed=../../src/shared/theme-fixtures");
    }
    let status = Command::new("node")
        // The visual theme fixture builds the host kernel via Cargo. It must
        // not wait on the target directory currently locked by this build.
        .env_remove("CARGO_TARGET_DIR")
        .arg("assets.mjs")
        .arg(out)
        .status()
        .expect("Node.js is required to compile desktop assets");
    assert!(status.success(), "Could not compile desktop assets");
    // embed-resource mutates INCLUDE on MSVC. Run it after the nested Cargo
    // build so desktop fixtures and Node tests can reuse the same kernel.
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=kettu.rc");
        println!("cargo:rerun-if-changed=../../build/icon.ico");
        embed_resource::compile("kettu.rc", embed_resource::NONE)
            .manifest_required()
            .expect("Could not embed the Kettu window icon");
    }
}
