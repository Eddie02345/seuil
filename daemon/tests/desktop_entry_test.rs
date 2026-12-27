//! Black-box acceptance tests for the two desktop entries and their escaping.
//!
//! [AC-1 | SPEC-001 | FR-047 | FR-055 | NFR-012 | UR-014 | BR-002 | BR-010]
//! [AC-2 | SPEC-001 | FR-048 | UR-014 | BR-010]
//! Covers the repeat launcher rendered by `seuil gui` and the release bootstrap
//! asset `seuil-setup-bootstrap.desktop`. No live Steam Deck or SteamOS check
//! is claimed.

#![allow(dead_code)]
#![allow(unused_imports)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

// [SPEC-001 | FR-047 | FR-055]
#[path = "../src/gui/launcher.rs"]
mod launcher;

static ENV_LOCK: Mutex<()> = Mutex::new(());

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("daemon directory has a parent")
        .to_path_buf()
}

fn temp_dir(tag: &str) -> PathBuf {
    let token = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock after epoch")
        .as_nanos();
    let path = std::env::temp_dir().join(format!(
        "seuil-desktop-{tag}-{}-{token}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).expect("create temp dir");
    path
}

fn command_available(name: &str) -> bool {
    std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).any(|dir| dir.join(name).is_file()))
        .unwrap_or(false)
}

/// Desktop-entry unquoting of the single `Exec=sh -c "<script>"` argument.
/// The desktop-entry layer removes one escape layer (`\\` -> `\`) and the Exec
/// layer resolves reserved characters; `%%` yields one literal `%`.
fn unquote_bootstrap_exec(contents: &str) -> String {
    let exec_line = contents
        .lines()
        .find(|line| line.starts_with("Exec="))
        .expect("bootstrap entry has an Exec= line");
    let prefix = "Exec=sh -c \"";
    assert!(
        exec_line.starts_with(prefix),
        "bootstrap Exec= must be one desktop-entry double-quoted `sh -c` argument: {exec_line}"
    );
    assert!(
        exec_line.ends_with('"'),
        "bootstrap Exec= script must be double-quoted: {exec_line}"
    );
    let escaped = &exec_line[prefix.len()..exec_line.len() - 1];
    let chars: Vec<char> = escaped.chars().collect();
    let mut script = String::new();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '\\' {
            assert!(
                i + 2 < chars.len() && chars[i + 1] == '\\',
                "dangling desktop-entry escape in Exec at {i}"
            );
            let nxt = chars[i + 2];
            if nxt == '\\' {
                assert!(
                    i + 3 < chars.len() && chars[i + 3] == '\\',
                    "invalid Exec escape"
                );
                script.push('\\');
                i += 4;
            } else if nxt == '"' || nxt == '$' || nxt == '`' {
                script.push(nxt);
                i += 3;
            } else {
                panic!("invalid Exec escape sequence at {i}");
            }
        } else if ch == '%' {
            assert!(
                i + 1 < chars.len() && chars[i + 1] == '%',
                "single % in Exec= must be doubled as %%"
            );
            script.push('%');
            i += 2;
        } else if ch == '"' || ch == '$' || ch == '`' {
            panic!("unescaped reserved desktop-entry character {ch} in Exec=");
        } else {
            script.push(ch);
            i += 1;
        }
    }
    script
}

// [AC-2 | SPEC-001 | FR-047 | FR-055 | NFR-012 | UR-014 | BR-010]
// Valid + boundary: paths with spaces, quotes, backslashes, dollars, backticks,
// and `%` render one desktop-entry-quoted argument followed by `gui`, and
// `desktop-file-validate` accepts the rendered launcher.
#[test]
fn repeat_launcher_escapes_special_characters_and_validates() {
    let _guard = ENV_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let paths = [
        "/home/deck/.local/bin/seuil",
        "/home/deck/My Apps/seuil",
        "/home/deck/a\"b`c'd$e\\f%g/seuil",
        "/home/deck/100%/seuil",
        "/home/deck/$HOME/${USER}/seuil",
    ];
    for raw in paths {
        let entry = launcher::render_launcher_entry(Path::new(raw));
        let lines: Vec<&str> = entry.lines().collect();
        assert!(
            lines.contains(&"Type=Application"),
            "launcher must declare Type=Application: {entry}"
        );
        assert!(
            lines
                .iter()
                .any(|line| line.starts_with("Name=") && line.len() > "Name=".len()),
            "launcher must carry a non-empty Name=: {entry}"
        );
        assert!(
            lines.contains(&"Terminal=false"),
            "launcher must be Terminal=false: {entry}"
        );
        assert!(
            lines.contains(&"Icon=bluetooth"),
            "launcher must keep the bluetooth icon: {entry}"
        );
        assert!(
            lines.contains(&"Categories=Utility;Settings;"),
            "launcher must keep the categories: {entry}"
        );
        let exec_line = lines
            .iter()
            .find(|line| line.starts_with("Exec="))
            .expect("launcher has Exec=");
        assert!(
            exec_line.ends_with("\" gui"),
            "Exec= must be one quoted absolute path followed by the separate gui argument: {exec_line}"
        );
        assert!(
            exec_line.starts_with("Exec=\""),
            "Exec= path must be double-quoted: {exec_line}"
        );

        // Check exact per-character escaping rules from the desktop-entry spec.
        if raw.contains('"') {
            assert!(
                exec_line.contains("\\\\\""),
                "double quote must be backslash-escaped: {exec_line}"
            );
        }
        if raw.contains('`') {
            assert!(
                exec_line.contains("\\\\`"),
                "backtick must be backslash-escaped: {exec_line}"
            );
        }
        if raw.contains('$') {
            assert!(
                exec_line.contains("\\\\$"),
                "dollar must be backslash-escaped: {exec_line}"
            );
        }
        if raw.contains('\\') {
            assert!(
                exec_line.contains("\\\\\\\\"),
                "backslash must be escaped for both layers: {exec_line}"
            );
        }
        if raw.contains('%') {
            assert!(
                exec_line.contains("%%"),
                "every % must be doubled as %%: {exec_line}"
            );
        }

        // desktop-file-validate accepts the rendered launcher when available.
        if command_available("desktop-file-validate") {
            let dir = temp_dir("validate-launcher");
            let path = dir.join("seuil-setup.desktop");
            fs::write(&path, &entry).expect("write rendered launcher");
            let output = Command::new("desktop-file-validate")
                .arg(&path)
                .output()
                .expect("run desktop-file-validate");
            assert!(
                output.status.success(),
                "desktop-file-validate must accept rendered launcher for {raw}: {}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            let _ = fs::remove_dir_all(&dir);
        }
    }
}

// [AC-2 | SPEC-001 | FR-047 | NFR-012] Boundary: the quoting function itself
// escapes `"`, backtick, `$`, and `\` and doubles `%` without altering other
// characters.
#[test]
fn desktop_entry_quote_argument_escapes_reserved_characters_exactly() {
    let _guard = ENV_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let quoted = launcher::desktop_entry_quote_argument("x \"`$\\% y");
    assert!(quoted.starts_with('"') && quoted.ends_with('"'));
    let inner = &quoted[1..quoted.len() - 1];
    assert!(
        !inner.contains("\"`"),
        "reserved characters must be escaped: {quoted}"
    );
    assert!(inner.contains("%%"), "percent must be doubled: {quoted}");
    assert!(
        inner.contains("x "),
        "ordinary characters stay readable: {quoted}"
    );
    assert!(
        inner.contains("%% y"),
        "string tail must survive quoting: {quoted}"
    );
}

// [AC-1 | SPEC-001 | FR-047 | NFR-012 | UR-014 | BR-002]
// Repeat launcher self-install writes the file atomically under `$HOME` and
// refreshes the desktop database when available.
#[test]
fn repeat_launcher_self_installs_under_home_and_refreshes_database() {
    let _guard = ENV_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let home = temp_dir("home");
    let bin = home.join("bin");
    fs::create_dir_all(&bin).expect("fake bin");
    let record = home.join("update-record.txt");
    let tool = bin.join("update-desktop-database");
    fs::write(
        &tool,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" >> '{}'\nexit 0\n",
            record.display()
        ),
    )
    .expect("write fake update-desktop-database");
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).expect("chmod fake tool");

    let previous_home = std::env::var_os("HOME");
    let previous_path = std::env::var_os("PATH");
    // SAFETY: serialized by ENV_LOCK.
    unsafe {
        std::env::set_var("HOME", &home);
        std::env::set_var("PATH", &bin);
    }
    let result = launcher::ensure_repeat_launcher();
    let path = match result {
        Ok(path) => path,
        Err(error) => panic!("ensure_repeat_launcher failed: {error:#}"),
    };
    let expected = home.join(".local/share/applications/seuil-setup.desktop");
    assert_eq!(path, expected, "repeat launcher path must be under $HOME");
    assert_eq!(
        path.file_name().and_then(|name| name.to_str()),
        Some("seuil-setup.desktop")
    );
    assert_ne!(
        path.file_name().and_then(|name| name.to_str()),
        Some("seuil-setup-bootstrap.desktop"),
        "repeat launcher name must differ from the release bootstrap asset"
    );
    let contents = fs::read_to_string(&path).expect("read repeat launcher");
    assert!(
        contents.contains("Terminal=false\n"),
        "launcher must be Terminal=false"
    );
    let exe = std::env::current_exe().expect("current exe");
    let expected_exec = format!(
        "Exec={} gui",
        launcher::desktop_entry_quote_argument(&exe.to_string_lossy())
    );
    assert!(
        contents.contains(&expected_exec),
        "launcher Exec= must reference the running executable: {contents}"
    );
    assert!(
        record.exists(),
        "update-desktop-database must be invoked when available"
    );
    let recorded = fs::read_to_string(&record).expect("read update record");
    assert!(
        recorded.trim() == home.join(".local/share/applications").to_string_lossy(),
        "desktop database refresh must name the applications directory, got {recorded}"
    );

    // A second call with the file present leaves the file unchanged.
    let before = fs::read(&path).expect("read before second call");
    let again = launcher::ensure_repeat_launcher();
    assert!(
        again.is_ok(),
        "existing launcher must be accepted: {again:?}"
    );
    assert_eq!(before, fs::read(&path).expect("read after second call"));

    // SAFETY: restore environment under the lock.
    unsafe {
        match previous_home {
            Some(value) => std::env::set_var("HOME", value),
            None => std::env::remove_var("HOME"),
        }
        match previous_path {
            Some(value) => std::env::set_var("PATH", value),
            None => std::env::remove_var("PATH"),
        }
    }
    let _ = fs::remove_dir_all(&home);
}

// [AC-1 | SPEC-001 | FR-055 | UR-014 | BR-010] Static bootstrap entry validates,
// pins the tag placeholder in both the install.sh URL and SEUIL_VERSION, holds
// one `sh -c` script argument, passes `sh -n`, and keeps the names distinct.
#[test]
fn bootstrap_entry_is_valid_tag_pinned_and_escaped_as_one_script_argument() {
    let _guard = ENV_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let root = repo_root();
    let bootstrap = root.join("seuil-setup-bootstrap.desktop");
    assert!(
        bootstrap.is_file(),
        "release bootstrap asset must exist at {}",
        bootstrap.display()
    );
    let contents = fs::read_to_string(&bootstrap).expect("read bootstrap entry");
    assert!(
        contents.contains("Type=Application\n"),
        "bootstrap needs Type=Application"
    );
    assert!(contents.contains("Name="), "bootstrap needs Name=");
    assert!(
        contents.contains("Terminal=false\n"),
        "bootstrap needs Terminal=false"
    );
    assert_eq!(
        contents.matches("__SEUIL_RELEASE_TAG__").count(),
        2,
        "bootstrap must carry the tag placeholder exactly in the URL and SEUIL_VERSION"
    );
    assert!(
        contents.contains("releases/download/__SEUIL_RELEASE_TAG__/install.sh"),
        "download URL must be tag-pinned, not a moving branch"
    );
    assert!(
        contents.contains("SEUIL_VERSION='__SEUIL_RELEASE_TAG__'"),
        "SEUIL_VERSION must be pinned to the same release tag"
    );
    assert!(
        !contents.contains("releases/latest"),
        "bootstrap must never point at releases/latest"
    );
    assert!(
        !contents.contains("__SEUIL_RELEASE_TAG__/__SEUIL_RELEASE_TAG__"),
        "no doubled placeholder"
    );

    let script = unquote_bootstrap_exec(&contents);
    assert!(
        !script.is_empty(),
        "unquoted bootstrap script must not be empty"
    );
    assert!(
        script.contains("https://github.com/"),
        "bootstrap script must download over HTTPS"
    );
    assert!(
        script.contains("install.sh"),
        "bootstrap script must download install.sh"
    );
    assert!(
        script.contains("mktemp -d"),
        "bootstrap script must create unpredictable scratch with mktemp -d"
    );
    assert!(
        !script.contains("eval "),
        "bootstrap script must not use eval"
    );
    assert!(
        script.starts_with("set -u;"),
        "bootstrap script must be the fixed static script"
    );
    assert!(
        !script.contains("releases/latest"),
        "extracted script must not use releases/latest"
    );

    let dir = temp_dir("bootstrap-script");
    let script_path = dir.join("bootstrap.sh");
    fs::write(&script_path, &script).expect("write extracted script");
    let syntax = Command::new("sh")
        .arg("-n")
        .arg(&script_path)
        .output()
        .expect("run sh -n on bootstrap script");
    assert!(
        syntax.status.success(),
        "sh -n must accept the extracted bootstrap script: {}",
        String::from_utf8_lossy(&syntax.stderr)
    );

    if command_available("desktop-file-validate") {
        let output = Command::new("desktop-file-validate")
            .arg(&bootstrap)
            .output()
            .expect("run desktop-file-validate");
        assert!(
            output.status.success(),
            "desktop-file-validate must accept the bootstrap entry: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

// [AC-2 | SPEC-001 | FR-055 | UR-014] Boundary: `bash -n install.sh` passes.
#[test]
fn install_script_has_valid_bash_syntax() {
    let _guard = ENV_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let script = repo_root().join("install.sh");
    let output = Command::new("bash")
        .arg("-n")
        .arg(&script)
        .output()
        .expect("run bash -n install.sh");
    assert!(
        output.status.success(),
        "bash -n install.sh must pass: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

// [AC-1 | SPEC-001 | FR-055 | UR-014] The two desktop entries use distinct
// names and paths; the repeat launcher does not carry network URLs.
#[test]
fn bootstrap_and_repeat_launcher_are_distinct_names_and_owners() {
    let _guard = ENV_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let root = repo_root();
    let bootstrap = root.join("seuil-setup-bootstrap.desktop");
    assert!(bootstrap.is_file());
    let bootstrap_name = bootstrap
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap();
    assert_eq!(bootstrap_name, "seuil-setup-bootstrap.desktop");
    let repeat_name = launcher::REPEAT_LAUNCHER_FILE;
    assert_eq!(repeat_name, "seuil-setup.desktop");
    assert_ne!(bootstrap_name, repeat_name);

    let rendered = launcher::render_launcher_entry(Path::new("/home/deck/.local/bin/seuil"));
    assert!(
        !rendered.contains("https://") && !rendered.contains("http://"),
        "repeat launcher must not contain network URLs: {rendered}"
    );
    assert!(
        !rendered.contains("install.sh"),
        "repeat launcher must not perform bootstrap download"
    );
}
