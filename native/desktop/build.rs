use std::{env, fs, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=../../package.json");
    let package: serde_json::Value =
        serde_json::from_slice(&fs::read("../../package.json").expect("Kettu package manifest"))
            .expect("Invalid package.json");
    let version = package["version"].as_str().expect("Kettu version");
    assert!(!version.trim().is_empty() && !version.contains(['\r', '\n']));
    println!("cargo:rustc-env=KETTU_APP_VERSION={version}");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=kettu.rc");
        println!("cargo:rerun-if-changed=../../build/icon.ico");
        embed_resource::compile("kettu.rc", embed_resource::NONE)
            .manifest_required()
            .expect("Could not embed the Kettu window icon");
    }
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
        "../../pnpm-lock.yaml",
        "../../tools/lint/contrast.mjs",
        "../../src/shared/shortcuts.ts",
        "../../src/shared/locales/en/settings.json",
        "../../src/shared/locales/zh-CN/settings.json",
        "../../src/shared/locales/en/session.json",
        "../../src/shared/locales/zh-CN/session.json",
        "../../src/shared/locales/en/shell.json",
        "../../src/shared/locales/zh-CN/shell.json",
        "../../src/renderer/src/styles/tokens.css",
        "../../src/renderer/src/assets/kettu-fox.svg",
        "../../src/renderer/src/components/agents/marks",
        "../../src/renderer/src/components/system-logo.tsx",
        "../../src/renderer/src/features/shell/project-icon.tsx",
        "../../src/renderer/src/features/shell/no-project-icon.ts",
    ] {
        println!("cargo:rerun-if-changed={path}");
    }
    let status = Command::new("node")
        .arg("assets.mjs")
        .arg(out)
        .status()
        .expect("Node.js is required to compile the renderer assets");
    assert!(status.success(), "Could not compile the renderer assets");
}
