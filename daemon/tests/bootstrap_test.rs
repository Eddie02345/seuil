//! Hermetic acceptance tests for the release bootstrap desktop entry.
//!
//! [AC-4 | SPEC-001 | FR-048 | FR-055 | NFR-012 | UR-014 | BR-002 | BR-010]
//! [AC-1 | SPEC-001 | FR-002 | UR-001]
//! Runs the fixed static `sh -c` script from `seuil-setup-bootstrap.desktop`
//! with a fake `HOME`, fake tools, and no network. No live Steam Deck or
//! SteamOS check is claimed.

#![allow(dead_code)]
#![allow(unused_imports)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

const TAG: &str = "v9.9.9";
const ASSET: &str = "seuil-x86_64-unknown-linux-gnu.tar.gz";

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
        "seuil-bootstrap-{tag}-{}-{token}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).expect("create temp dir");
    fs::canonicalize(&path).unwrap_or(path)
}

fn unquote_bootstrap_exec(contents: &str) -> String {
    let exec_line = contents
        .lines()
        .find(|line| line.starts_with("Exec="))
        .expect("bootstrap entry has an Exec= line");
    let prefix = "Exec=sh -c \"";
    assert!(
        exec_line.starts_with(prefix),
        "unexpected Exec=: {exec_line}"
    );
    assert!(
        exec_line.ends_with('"'),
        "unterminated Exec= quote: {exec_line}"
    );
    let escaped = &exec_line[prefix.len()..exec_line.len() - 1];
    let chars: Vec<char> = escaped.chars().collect();
    let mut script = String::new();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '\\' {
            assert!(i + 2 < chars.len() && chars[i + 1] == '\\');
            let nxt = chars[i + 2];
            if nxt == '\\' {
                assert!(i + 3 < chars.len() && chars[i + 3] == '\\');
                script.push('\\');
                i += 4;
            } else if nxt == '"' || nxt == '$' || nxt == '`' {
                script.push(nxt);
                i += 3;
            } else {
                panic!("invalid Exec escape at {i}");
            }
        } else if ch == '%' {
            assert!(
                i + 1 < chars.len() && chars[i + 1] == '%',
                "single % in Exec="
            );
            script.push('%');
            i += 2;
        } else if ch == '"' || ch == '$' || ch == '`' {
            panic!("unescaped reserved Exec character {ch}");
        } else {
            script.push(ch);
            i += 1;
        }
    }
    script
}

fn rendered_script() -> String {
    let entry = fs::read_to_string(repo_root().join("seuil-setup-bootstrap.desktop"))
        .expect("read bootstrap entry");
    unquote_bootstrap_exec(&entry.replace("__SEUIL_RELEASE_TAG__", TAG))
}

fn system_tool(name: &str) -> PathBuf {
    for dir in ["/usr/bin", "/bin", "/usr/local/bin"] {
        let candidate = Path::new(dir).join(name);
        if candidate.is_file() {
            return candidate;
        }
    }
    panic!("system tool not found: {name}");
}

fn link_tools(bin: &Path, tools: &[&str]) {
    fs::create_dir_all(bin).expect("create fake bin");
    for tool in tools {
        let target = bin.join(tool);
        if target.exists() {
            continue;
        }
        std::os::unix::fs::symlink(system_tool(tool), &target).expect("symlink system tool");
    }
}

fn write_executable(path: &Path, contents: &str) {
    fs::write(path, contents).expect("write script");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("chmod script");
}

/// Builds fixture files for the fake network: install.sh, tarball, checksum.
/// Returns the fixture directory.
fn network_fixtures(root: &Path, checksum: Option<&str>) -> PathBuf {
    let fixtures = root.join("fixtures");
    fs::create_dir_all(&fixtures).expect("fixture dir");
    fs::copy(repo_root().join("install.sh"), fixtures.join("install.sh"))
        .expect("copy install.sh fixture");

    let tar_source = fixtures.join("tar-source");
    fs::create_dir_all(&tar_source).expect("tar source dir");
    write_executable(
        &tar_source.join("seuil"),
        "#!/bin/sh\n\
         if [ -n \"${SEUIL_FAKE_RECORD:-}\" ]; then\n\
           printf 'args=%s\\n' \"$*\" >> \"$SEUIL_FAKE_RECORD\"\n\
           printf 'TMPDIR=%s\\n' \"${TMPDIR:-}\" >> \"$SEUIL_FAKE_RECORD\"\n\
         fi\n\
         exit 0\n",
    );
    let status = Command::new("tar")
        .arg("-czf")
        .arg(fixtures.join(ASSET))
        .arg("-C")
        .arg(&tar_source)
        .arg("seuil")
        .status()
        .expect("create fixture tarball");
    assert!(status.success(), "fixture tarball creation failed");

    let checksum_value = match checksum {
        Some(value) => value.to_string(),
        None => {
            let output = Command::new("sha256sum")
                .arg(fixtures.join(ASSET))
                .output()
                .expect("sha256sum fixture");
            String::from_utf8_lossy(&output.stdout)
                .split_whitespace()
                .next()
                .expect("sha256 output")
                .to_string()
        }
    };
    fs::write(
        fixtures.join("asset.sha256"),
        format!("{checksum_value}  {ASSET}\n"),
    )
    .expect("write checksum fixture");
    fixtures
}

struct FixtureEnv {
    root: PathBuf,
    home: PathBuf,
    outside_cache: PathBuf,
    bin: PathBuf,
    record: PathBuf,
    fixtures: PathBuf,
}

impl FixtureEnv {
    fn new(tag: &str) -> Self {
        let root = temp_dir(tag);
        let home = root.join("home");
        fs::create_dir_all(&home).expect("create HOME");
        let outside_cache = root.join("outside-cache");
        let bin = root.join("bin");
        let record = root.join("curl-record.txt");
        let fixtures = network_fixtures(&root, None);
        Self {
            root,
            home,
            outside_cache,
            bin,
            record,
            fixtures,
        }
    }

    fn install_fake_curl(&self) {
        link_tools(
            &self.bin,
            &[
                "sh",
                "bash",
                "rm",
                "mkdir",
                "chmod",
                "tar",
                "sha256sum",
                "install",
                "mktemp",
                "mv",
                "dirname",
                "basename",
                "cp",
                "gzip",
            ],
        );
        let script = format!(
            "#!/bin/sh\n\
             out=\"\"\n\
             url=\"\"\n\
             prev=\"\"\n\
             for arg in \"$@\"; do\n\
               [ \"$prev\" = \"-o\" ] && out=\"$arg\"\n\
               prev=\"$arg\"\n\
             done\n\
             for arg in \"$@\"; do\n\
               case \"$arg\" in http*) url=\"$arg\" ;; esac\n\
             done\n\
             printf 'URL=%s\\nOUT=%s\\nTMPDIR=%s\\n' \"$url\" \"$out\" \"${{TMPDIR:-}}\" >> '{record}'\n\
             case \"$url\" in\n\
               */install.sh)\n\
                 [ \"${{FAIL_INSTALL:-0}}\" = 1 ] && exit 1\n\
                 /bin/cp '{fixtures}/install.sh' \"$out\" || exit 1\n\
                 ;;\n\
               *.tar.gz.sha256)\n\
                 [ \"${{FAIL_CHECKSUM_DOWNLOAD:-0}}\" = 1 ] && exit 1\n\
                 /bin/cp '{fixtures}/asset.sha256' \"$out\" || exit 1\n\
                 ;;\n\
               *.tar.gz)\n\
                 [ \"${{FAIL_ARTIFACT:-0}}\" = 1 ] && exit 1\n\
                 /bin/cp '{fixtures}/{asset}' \"$out\" || exit 1\n\
                 ;;\n\
               *) exit 1 ;;\n\
             esac\n\
             exit 0\n",
            record = self.record.display(),
            fixtures = self.fixtures.display(),
            asset = ASSET,
        );
        write_executable(&self.bin.join("curl"), &script);
    }

    fn add_tool_recorder(&self, name: &str) {
        let log = self.root.join(format!("{name}-record.txt"));
        let script = format!(
            "#!/bin/sh\nprintf 'ARGS=%s\\n' \"$*\" >> '{}'\nexit 0\n",
            log.display()
        );
        write_executable(&self.bin.join(name), &script);
    }

    fn add_dialog_recorders(&self, kdialog: bool, zenity: bool) {
        if kdialog {
            self.add_tool_recorder("kdialog");
        }
        if zenity {
            self.add_tool_recorder("zenity");
        }
    }

    fn run(&self, envs: &[(&str, &str)]) -> std::process::Output {
        let script = rendered_script();
        let mut command = Command::new("/bin/sh");
        command
            .arg("-c")
            .arg(&script)
            .env("HOME", &self.home)
            .env("XDG_CACHE_HOME", &self.outside_cache)
            .env("PATH", &self.bin)
            .env("SEUIL_FAKE_RECORD", self.home.join("fake-seuil-record.txt"));
        for (key, value) in envs {
            command.env(key, value);
        }
        command.output().expect("run bootstrap script")
    }

    fn error_log(&self) -> PathBuf {
        self.home.join(".cache/seuil/bootstrap-error.log")
    }
}

impl Drop for FixtureEnv {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn combined(output: &std::process::Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn scratch_leftovers(home: &Path) -> Vec<String> {
    let cache = home.join(".cache/seuil");
    match fs::read_dir(&cache) {
        Ok(entries) => entries
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with("bootstrap.") || name == "scratch")
            .collect(),
        Err(_) => Vec::new(),
    }
}

// [AC-4 | SPEC-001 | FR-048 | FR-055 | UR-014 | BR-002]
// Valid: fresh Desktop Mode bootstrap install succeeds, installs checksum-
// verified `~/.local/bin/seuil`, starts `seuil gui`, pins both URLs to the tag,
// keeps scratch and TMPDIR under $HOME, and ignores an outside XDG_CACHE_HOME.
#[test]
fn fresh_bootstrap_installs_under_home_starts_gui_and_uses_tag_pinned_urls() {
    let env = FixtureEnv::new("success");
    env.install_fake_curl();
    let output = env.run(&[]);
    assert!(
        output.status.success(),
        "bootstrap must succeed: {} log={:?}",
        combined(&output),
        fs::read_to_string(env.error_log()).ok()
    );
    let installed = env.home.join(".local/bin/seuil");
    assert!(installed.is_file(), "installed binary must exist");
    let mode = fs::metadata(&installed)
        .expect("stat installed")
        .permissions()
        .mode();
    assert!(mode & 0o111 != 0, "installed binary must be executable");

    let record = fs::read_to_string(&env.record).expect("curl record");
    assert!(
        record.contains(&format!("/releases/download/{TAG}/install.sh")),
        "install.sh must be downloaded from the tag-pinned release: {record}"
    );
    assert!(
        record.contains(&format!("/releases/download/{TAG}/{ASSET}")),
        "artifact must be downloaded from the tag-pinned release: {record}"
    );
    assert!(
        record.contains(&format!("/releases/download/{TAG}/{ASSET}.sha256")),
        "checksum sidecar must be downloaded from the tag-pinned release: {record}"
    );
    assert!(
        !record.contains("releases/latest"),
        "no moving release URL may be requested: {record}"
    );
    for line in record.lines() {
        if let Some(out) = line.strip_prefix("OUT=") {
            assert!(
                Path::new(out).starts_with(&env.home),
                "every download destination must be under HOME: {out}"
            );
        }
    }
    assert!(
        !env.outside_cache.exists(),
        "XDG_CACHE_HOME outside HOME must not be created or written"
    );
    let seuil_record = fs::read_to_string(env.home.join("fake-seuil-record.txt"))
        .expect("installed binary must be started");
    assert!(
        seuil_record.contains("args=gui"),
        "bootstrap must start `seuil gui`: {seuil_record}"
    );
    for line in seuil_record.lines() {
        if let Some(tmpdir) = line.strip_prefix("TMPDIR=") {
            assert!(
                Path::new(tmpdir).starts_with(&env.home),
                "TMPDIR for start must be under HOME: {tmpdir}"
            );
        }
    }
    assert!(
        scratch_leftovers(&env.home).is_empty(),
        "bootstrap scratch must be cleaned: {:?}",
        scratch_leftovers(&env.home)
    );
}

// [AC-4 | SPEC-001 | FR-048 | NFR-012 | BR-010] Scratch stays under the fake
// HOME even when XDG_CACHE_HOME points outside it, and no path under /tmp is
// recorded from the outside cache.
#[test]
fn scratch_and_tmpdir_stay_under_home_when_xdg_cache_is_outside() {
    let env = FixtureEnv::new("scratch");
    env.install_fake_curl();
    let output = env.run(&[]);
    assert!(
        output.status.success(),
        "bootstrap must succeed: {} log={:?}",
        combined(&output),
        fs::read_to_string(env.error_log()).ok()
    );
    let record = fs::read_to_string(&env.record).expect("curl record");
    let mut saw_tmpdir = false;
    for line in record.lines() {
        if let Some(tmpdir) = line.strip_prefix("TMPDIR=") {
            saw_tmpdir = true;
            assert!(
                Path::new(tmpdir).starts_with(&env.home),
                "TMPDIR must resolve under HOME, got {tmpdir}"
            );
            assert!(
                tmpdir.contains(".cache/seuil/bootstrap."),
                "scratch must be a mktemp dir under HOME/.cache/seuil, got {tmpdir}"
            );
        }
    }
    assert!(
        saw_tmpdir,
        "recorded requests must include TMPDIR: {record}"
    );
    assert!(
        !env.outside_cache.exists(),
        "outside cache must not be used"
    );
}

// [AC-4 | SPEC-001 | FR-048 | FR-002 | UR-001] Invalid: install.sh download
// failure selects `kdialog --error` when present, cleans scratch, exits
// non-zero, and leaves no partial binary.
#[test]
fn bootstrap_download_failure_uses_kdialog_and_leaves_no_partial_binary() {
    let env = FixtureEnv::new("kdialog");
    env.install_fake_curl();
    env.add_dialog_recorders(true, false);
    let output = env.run(&[("FAIL_INSTALL", "1")]);
    assert!(
        !output.status.success(),
        "failed bootstrap must exit non-zero"
    );
    let kdialog = fs::read_to_string(env.root.join("kdialog-record.txt")).expect("kdialog called");
    assert!(
        kdialog.contains("--error"),
        "failure must use kdialog --error: {kdialog}"
    );
    assert!(
        kdialog.contains("download install.sh"),
        "dialog must name the failing stage: {kdialog}"
    );
    assert!(
        !env.home.join(".local/bin/seuil").exists(),
        "no partial binary"
    );
    assert!(
        !env.error_log().exists(),
        "no log fallback when kdialog exists"
    );
    assert!(
        scratch_leftovers(&env.home).is_empty(),
        "scratch must be removed"
    );
}

// [AC-4 | SPEC-001 | FR-048] Boundary: when kdialog is absent, failure falls
// back to `zenity --error` naming the failing stage.
#[test]
fn bootstrap_failure_falls_back_to_zenity() {
    let env = FixtureEnv::new("zenity");
    env.install_fake_curl();
    env.add_dialog_recorders(false, true);
    let output = env.run(&[("FAIL_INSTALL", "1")]);
    assert!(
        !output.status.success(),
        "failed bootstrap must exit non-zero"
    );
    let zenity = fs::read_to_string(env.root.join("zenity-record.txt")).expect("zenity called");
    assert!(
        zenity.contains("--error"),
        "failure must use zenity --error: {zenity}"
    );
    assert!(
        zenity.contains("download install.sh"),
        "zenity must name the failing stage: {zenity}"
    );
    assert!(
        !env.error_log().exists(),
        "no log fallback when zenity exists"
    );
    assert!(
        !env.home.join(".local/bin/seuil").exists(),
        "no partial binary"
    );
}

// [AC-4 | SPEC-001 | FR-048 | BR-010] Boundary: when neither dialog backend
// exists, bootstrap appends one redacted failing-stage line to mode 0600
// `$HOME/.cache/seuil/bootstrap-error.log` and exits non-zero.
#[test]
fn bootstrap_failure_without_dialogs_writes_mode_0600_error_log() {
    let env = FixtureEnv::new("log");
    env.install_fake_curl();
    env.add_dialog_recorders(false, false);
    let output = env.run(&[("FAIL_INSTALL", "1")]);
    assert!(
        !output.status.success(),
        "failed bootstrap must exit non-zero"
    );
    let log = env.error_log();
    assert!(
        log.is_file(),
        "fallback error log must be written at {}",
        log.display()
    );
    let mode = fs::metadata(&log)
        .expect("stat error log")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(
        mode, 0o600,
        "bootstrap error log must be mode 0600, got {:o}",
        mode
    );
    let contents = fs::read_to_string(&log).expect("read error log");
    let lines: Vec<&str> = contents.lines().filter(|line| !line.is_empty()).collect();
    assert_eq!(lines.len(), 1, "error log must hold one line: {contents}");
    assert!(
        lines[0].contains("download install.sh"),
        "error log must name the failing stage: {contents}"
    );
    assert!(
        !env.home.join(".local/bin/seuil").exists(),
        "no partial binary"
    );
    assert!(
        scratch_leftovers(&env.home).is_empty(),
        "scratch must be removed"
    );
}

// [AC-4 | SPEC-001 | FR-048 | FR-002] Invalid: checksum mismatch surfaces the
// install stage through the failure dialog, removes scratch, and leaves no
// partial executable.
#[test]
fn bootstrap_checksum_mismatch_surfaces_stage_and_leaves_no_binary() {
    let env = FixtureEnv::new("checksum");
    env.install_fake_curl();
    env.add_dialog_recorders(true, false);
    // Replace the checksum fixture with a mismatching digest.
    fs::write(
        env.fixtures.join("asset.sha256"),
        format!("{}  {ASSET}\n", "0".repeat(64)),
    )
    .expect("write bad checksum fixture");
    let output = env.run(&[]);
    assert!(
        !output.status.success(),
        "checksum mismatch must exit non-zero"
    );
    let kdialog = fs::read_to_string(env.root.join("kdialog-record.txt")).expect("kdialog called");
    assert!(
        kdialog.contains("--error"),
        "failure must use kdialog --error: {kdialog}"
    );
    assert!(
        kdialog.contains("run install.sh --from-release"),
        "dialog must name the failing install stage: {kdialog}"
    );
    assert!(
        !env.home.join(".local/bin/seuil").exists(),
        "no partial binary"
    );
    assert!(
        !env.home.join(".local/bin/seuil.new").exists(),
        "no staged partial binary"
    );
    assert!(
        scratch_leftovers(&env.home).is_empty(),
        "scratch must be removed"
    );
}

// [AC-4 | SPEC-001 | FR-048 | BR-010] Invalid: a missing required tool names
// the tool, exits non-zero, and writes nothing outside HOME.
#[test]
fn bootstrap_missing_tool_names_the_tool_and_exits_nonzero() {
    let env = FixtureEnv::new("missing-tool");
    env.install_fake_curl();
    // Remove tar from the fake PATH so the tool check fails first.
    let _ = fs::remove_file(env.bin.join("tar"));
    env.add_dialog_recorders(false, false);
    let output = env.run(&[]);
    assert!(!output.status.success(), "missing tool must exit non-zero");
    let log = env.error_log();
    assert!(
        log.is_file(),
        "fallback error log must record the missing tool"
    );
    let contents = fs::read_to_string(&log).expect("read error log");
    assert!(
        contents.contains("missing required tool: tar"),
        "log must name the missing tool: {contents}"
    );
    assert!(
        !env.home.join(".local/bin/seuil").exists(),
        "nothing installed"
    );
    assert!(!env.outside_cache.exists(), "nothing written outside HOME");
}
