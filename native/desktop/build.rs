mod asset_build;

use std::{
    collections::BTreeSet,
    env, fs, io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

// (family, variable axes and style, output stem)
const FONTS: [(&str, &str, &str); 6] = [
    ("inter", "opsz-normal", "inter"),
    ("inter", "opsz-italic", "inter-italic"),
    ("manrope", "wght-normal", "manrope"),
    ("jetbrains-mono", "wght-normal", "jetbrains-mono"),
    ("source-serif-4", "opsz-normal", "source-serif-4"),
    ("source-serif-4", "opsz-italic", "source-serif-4-italic"),
];

fn font_path(name: &str, variant: &str) -> String {
    format!("../../node_modules/@fontsource-variable/{name}/files/{name}-latin-{variant}.woff2")
}

fn compile_assets(out: &Path, refs: &Path) -> io::Result<BTreeSet<PathBuf>> {
    for (name, variant, stem) in FONTS {
        let path = font_path(name, variant);
        let bytes = fs::read(&path).unwrap_or_else(|err| {
            panic!(
                "Cannot read {path}: {err}. Run pnpm install --frozen-lockfile at the repo root."
            )
        });
        let ttf = woff2_patched::convert_woff2_to_ttf(&mut bytes.as_slice())
            .unwrap_or_else(|err| panic!("Invalid {name} font: {err}"));
        fs::write(out.join(format!("{stem}.ttf")), ttf)?;
    }
    let result = Command::new("node")
        // The visual theme fixture builds the host kernel via Cargo. It must
        // not wait on the target directory currently locked by this build.
        .env_remove("CARGO_TARGET_DIR")
        .arg("assets.mjs")
        .arg(out)
        .arg(refs)
        .stderr(Stdio::inherit())
        .output()
        .expect("Node.js is required to compile desktop assets");
    assert!(result.status.success(), "Could not compile desktop assets");
    let mut dependencies = BTreeSet::new();
    for line in String::from_utf8(result.stdout)
        .map_err(io::Error::other)?
        .lines()
    {
        if let Some(path) = line.strip_prefix("cargo:rerun-if-changed=") {
            dependencies.insert(PathBuf::from(path));
        } else {
            println!("{line}");
        }
    }
    Ok(dependencies)
}

fn main() -> io::Result<()> {
    let package: serde_json::Value =
        serde_json::from_slice(&fs::read("../../package.json").expect("Oinas package manifest"))
            .expect("Invalid package.json");
    let version = package["version"].as_str().expect("Oinas version");
    assert!(!version.trim().is_empty() && !version.contains(['\r', '\n']));
    println!("cargo:rustc-env=KETTU_APP_VERSION={version}");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let visual = env::var_os("CARGO_FEATURE_VISUAL_TESTS").is_some();
    let mut inputs = vec![
        "build.rs",
        "asset_build.rs",
        "Cargo.lock",
        "../../package.json",
        "assets.mjs",
        "web-surface",
        "file-icons.mjs",
        "../../node_modules/material-icon-theme/dist/material-icons.json",
        "../../node_modules/material-icon-theme/icons",
        "badge-image.mjs",
        "settings-assets.mjs",
        "settings-rows.mjs",
        "preview/frame-theme.ts",
        "preview/host-setting-fields.ts",
        "../../src/shared/settings-catalog.ts",
        "../../pnpm-lock.yaml",
        "../../tools/lint/contrast.mjs",
        "../../src/shared/contrast-pairs.json",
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
    ];
    if visual {
        inputs.extend([
            "preview/themes-fixture.mjs",
            "preview/host-import.mjs",
            "preview/live-settings.ts",
            "../../src/shared/theme-fixtures",
            "../host-kernel/build.mjs",
            "../host-kernel/build.rs",
            "../host-kernel/Cargo.toml",
            "../host-kernel/Cargo.lock",
            "../host-kernel/src",
        ]);
    }
    let mut inputs: Vec<_> = inputs.into_iter().map(PathBuf::from).collect();
    inputs.extend(FONTS.map(|(name, variant, _)| PathBuf::from(font_path(name, variant))));
    println!("cargo:rerun-if-changed=src");
    let refs = asset_build::references(Path::new("src"), &env::var("TARGET").unwrap(), visual)?;
    // Replay Vite imports on a hit. Track generated files too, so a missing include
    // reruns this script instead of retrying rustc alone.
    let tracked = asset_build::generate(&out, &refs, &inputs, compile_assets)?;
    for path in inputs.into_iter().chain(tracked) {
        println!("cargo:rerun-if-changed={}", path.display());
    }
    // embed-resource mutates INCLUDE on MSVC. Run it after the nested Cargo
    // build so desktop fixtures and Node tests can reuse the same kernel.
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=kettu.rc");
        println!("cargo:rerun-if-changed=../../build/icon.ico");
        embed_resource::compile("kettu.rc", embed_resource::NONE)
            .manifest_required()
            .expect("Could not embed the Oinas window icon");
    }
    Ok(())
}
