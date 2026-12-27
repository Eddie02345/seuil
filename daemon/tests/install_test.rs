//! Black-box tests for the prebuilt install path failure contract.
//!
//! Covers FR-002 Scenario "Download failure": an unreachable release URL
//! exits non-zero with a clear message and leaves no partial executable in
//! `~/.local/bin`.

#![allow(dead_code)]

use std::path::PathBuf;
use std::process::Command;

fn temp_home(name: &str) -> PathBuf {
    let home = std::env::temp_dir().join(format!("seuil-install-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    home
}

// [FR-002 | FR-NFR 2.2 Scenario "Download failure"] GIVEN the release URL is
// unreachable, WHEN `install.sh --from-release` runs, THEN it exits non-zero
// with a clear message and leaves no partial executable.
#[test]
fn unreachable_release_url_exits_nonzero_without_partial_binary() {
    let home = temp_home("unreachable");
    let bin = home.join(".local/bin/seuil");
    let output = Command::new("bash")
        .arg(env!("CARGO_MANIFEST_DIR").to_string() + "/../install.sh")
        .arg("--from-release")
        .env("HOME", &home)
        .env("SEUIL_REPO", "no-such-org-6f3a/no-such-repo-6f3a")
        .env("SEUIL_VERSION", "v0.0.0-no-such-tag")
        .output()
        .expect("install.sh must be runnable");
    assert!(
        !output.status.success(),
        "an unreachable release must exit non-zero, got {:?}",
        output.status.code()
    );
    let message = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        message.contains("error") || message.contains("fail"),
        "the failure message must be clear, got: {message}"
    );
    assert!(
        !bin.exists(),
        "no partial executable may remain at {}",
        bin.display()
    );
}

// [FR-002 | FR-NFR 2.2 Scenario "Fresh Deck install"] The happy path needs a
// reachable release artifact on GitHub, so it is recorded but not asserted
// hermetically. Live run must observe: the binary lands at
// ~/.local/bin/seuil, is executable, and no compiler or package manager runs.
#[test]
#[ignore = "needs network access to the real release artifact"]
fn reachable_release_installs_the_binary_without_a_toolchain() {}

// [AC-4 | SPEC-001 | FR-048 | FR-002 | NFR-012 | BR-002]
// GIVEN XDG_CACHE_HOME and TMPDIR point outside the fake HOME, WHEN
// `install.sh --from-release` prepares its download scratch, THEN the scratch,
// TMPDIR, and download destination stay under HOME and no outside directory is
// created or written, even when the download then fails.
#[test]
fn install_from_release_keeps_cache_and_tmpdir_under_home() {
    use std::os::unix::fs::PermissionsExt;

    let root = std::env::temp_dir().join(format!(
        "seuil-install-containment-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let home = root.join("home");
    let bin = root.join("bin");
    let outside_cache = root.join("outside-cache");
    let outside_tmp = root.join("outside-tmp");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&bin).unwrap();
    let record = root.join("curl-record.txt");

    for tool in [
        "rm",
        "mkdir",
        "dirname",
        "basename",
        "tar",
        "sha256sum",
        "install",
        "mktemp",
        "mv",
        "bash",
    ] {
        let source = ["/usr/bin", "/bin"]
            .iter()
            .map(|dir| PathBuf::from(dir).join(tool))
            .find(|path| path.is_file())
            .unwrap_or_else(|| panic!("missing system tool {tool}"));
        std::os::unix::fs::symlink(source, bin.join(tool)).unwrap();
    }
    let fake_curl = bin.join("curl");
    std::fs::write(
        &fake_curl,
        format!(
            "#!/bin/sh\nprintf 'ARGS=%s\\nTMPDIR=%s\\n' \"$*\" \"${{TMPDIR:-}}\" >> '{}'\nexit 1\n",
            record.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&fake_curl, std::fs::Permissions::from_mode(0o755)).unwrap();

    let output = Command::new("bash")
        .arg(env!("CARGO_MANIFEST_DIR").to_string() + "/../install.sh")
        .arg("--from-release")
        .env("HOME", &home)
        .env("PATH", &bin)
        .env("XDG_CACHE_HOME", &outside_cache)
        .env("TMPDIR", &outside_tmp)
        .env("SEUIL_VERSION", "v1.2.3")
        .output()
        .expect("install.sh must be runnable");
    assert!(
        !output.status.success(),
        "a failed download must exit non-zero, got {:?}",
        output.status.code()
    );
    assert!(
        !outside_cache.exists(),
        "an outside XDG_CACHE_HOME must not be created or written"
    );
    assert!(
        !outside_tmp.exists(),
        "an outside TMPDIR must not be created or written"
    );
    let recorded = std::fs::read_to_string(&record).expect("fake curl must have been invoked");
    assert!(
        recorded.contains(&format!("TMPDIR={}", home.display())),
        "TMPDIR passed to curl must be under HOME: {recorded}"
    );
    assert!(
        recorded.contains(&format!("{}/.cache/seuil-install.", home.display())),
        "download destination must be under HOME/.cache: {recorded}"
    );
    assert!(
        !recorded.contains("releases/latest"),
        "a pinned SEUIL_VERSION must never use releases/latest: {recorded}"
    );
    assert!(
        !home.join(".local/bin/seuil").exists(),
        "a failed download must leave no binary"
    );
    let _ = std::fs::remove_dir_all(&root);
}

// [AC-4 | SPEC-001 | FR-048 | FR-002] Boundary: a missing bootstrap tool is
// named and exits non-zero before any download or install.
#[test]
fn install_from_release_names_missing_tool() {
    use std::os::unix::fs::PermissionsExt;

    let root = std::env::temp_dir().join(format!(
        "seuil-install-tool-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let home = root.join("home");
    let bin = root.join("bin");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&bin).unwrap();
    // Provide only curl and bash; tar, sha256sum, install, and mktemp are missing.
    let source_bash = ["/usr/bin", "/bin"]
        .iter()
        .map(|dir| PathBuf::from(dir).join("bash"))
        .find(|path| path.is_file())
        .expect("system bash");
    std::os::unix::fs::symlink(source_bash, bin.join("bash")).unwrap();
    let source_dirname = ["/usr/bin", "/bin"]
        .iter()
        .map(|dir| PathBuf::from(dir).join("dirname"))
        .find(|path| path.is_file())
        .expect("system dirname");
    std::os::unix::fs::symlink(source_dirname, bin.join("dirname")).unwrap();
    let fake_curl = bin.join("curl");
    std::fs::write(&fake_curl, "#!/bin/sh\nexit 1\n").unwrap();
    std::fs::set_permissions(&fake_curl, std::fs::Permissions::from_mode(0o755)).unwrap();

    let output = Command::new("bash")
        .arg(env!("CARGO_MANIFEST_DIR").to_string() + "/../install.sh")
        .arg("--from-release")
        .env("HOME", &home)
        .env("PATH", &bin)
        .env("SEUIL_VERSION", "v1.2.3")
        .output()
        .expect("install.sh must be runnable");
    assert!(!output.status.success(), "missing tools must exit non-zero");
    let message = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        message.contains("Missing tools"),
        "missing tools must be named: {message}"
    );
    for tool in ["tar", "sha256sum", "install", "mktemp"] {
        assert!(
            message.contains(tool),
            "missing tool {tool} must be named: {message}"
        );
    }
    let _ = std::fs::remove_dir_all(&root);
}
