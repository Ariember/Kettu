use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

use kettu_protocol_bridge::BRIDGE_VERSION;
use serde_json::Value;

fn read_version_json() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("version.json");
    let raw = fs::read_to_string(&path).expect("native/bridge/version.json should be readable");
    let parsed: Value = serde_json::from_str(&raw).expect("version.json should be valid JSON");
    parsed
        .get("version")
        .and_then(Value::as_str)
        .expect("version.json should have a string version field")
        .to_owned()
}

fn is_semver_xyz(value: &str) -> bool {
    let mut parts = value.split('.');
    let Some(a) = parts.next() else { return false };
    let Some(b) = parts.next() else { return false };
    let Some(c) = parts.next() else { return false };
    if parts.next().is_some() {
        return false;
    }
    [a, b, c]
        .iter()
        .all(|p| !p.is_empty() && p.bytes().all(|byte| byte.is_ascii_digit()))
}

#[test]
fn version_json_matches_cargo_package_version() {
    let expected = read_version_json();
    assert!(
        is_semver_xyz(&expected),
        "version.json must hold an X.Y.Z version, got {expected:?}"
    );
    assert_eq!(BRIDGE_VERSION, expected);
    assert_eq!(env!("CARGO_PKG_VERSION"), expected);
}

#[test]
fn licenses_attribution_file_exists_and_is_nonempty() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("LICENSES.txt");
    let text = fs::read_to_string(&path).expect("native/bridge/LICENSES.txt should be readable");
    assert!(
        !text.trim().is_empty(),
        "native/bridge/LICENSES.txt must not be empty"
    );
}

#[test]
fn compiled_binary_reports_pinned_version_and_platform_contract() {
    let bin = Path::new(env!("CARGO_BIN_EXE_kettu-protocol-bridge"));
    assert!(bin.is_file(), "compiled bridge binary should exist");

    #[cfg(unix)]
    {
        let mode = fs::metadata(bin)
            .expect("binary metadata should be readable")
            .permissions()
            .mode();
        assert_ne!(
            mode & 0o111,
            0,
            "Unix bridge binary must have executable permission bits set (mode={mode:#o})"
        );
    }

    #[cfg(windows)]
    {
        assert_eq!(
            bin.extension().and_then(|ext| ext.to_str()),
            Some("exe"),
            "Windows bridge binary must end with .exe"
        );
    }

    let expected = read_version_json();
    for flag in ["--version", "-version", "--version=true"] {
        let out = Command::new(bin)
            .arg(flag)
            .output()
            .expect("running bridge binary with version flag should succeed");
        assert!(out.status.success(), "{flag} should exit 0");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            expected,
            "{flag} stdout must match version.json"
        );
    }

    for bad_flag in ["--version=invalid", "--unknown-flag"] {
        let out = Command::new(bin)
            .arg(bad_flag)
            .output()
            .expect("running bridge binary with invalid flag should spawn");
        assert_eq!(
            out.status.code(),
            Some(2),
            "{bad_flag} should exit with usage code 2"
        );
    }
}
