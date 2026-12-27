//! Repeat-launch desktop entry owned by `seuil gui`.
//!
//! [FR-047|FR-055] `seuil gui` writes
//! `~/.local/share/applications/seuil-setup.desktop` atomically when it is
//! absent. The file is distinct from the release bootstrap asset
//! `seuil-setup-bootstrap.desktop`.

use std::io::Write;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result};
use rand::RngCore;

/// Filename of the repeat-launch entry under `~/.local/share/applications`.
pub const REPEAT_LAUNCHER_FILE: &str = "seuil-setup.desktop";

/// Quotes one argument for a desktop-entry `Exec=` line and applies the
/// required escaping: `"`, backtick, `$`, and `\` are backslash-escaped and
/// every `%` is doubled. [FR-047]
pub fn desktop_entry_quote_argument(argument: &str) -> String {
    let mut quoted = String::with_capacity(argument.len() + 2);
    quoted.push('"');
    for character in argument.chars() {
        match character {
            // One layer for the desktop-entry string escape and one for the
            // Exec quoting rules; a literal backslash needs four in the file.
            '"' => quoted.push_str("\\\\\""),
            '`' => quoted.push_str("\\\\`"),
            '$' => quoted.push_str("\\\\$"),
            '\\' => quoted.push_str("\\\\\\\\"),
            '%' => quoted.push_str("%%"),
            other => quoted.push(other),
        }
    }
    quoted.push('"');
    quoted
}

/// Renders the repeat-launch entry for the absolute executable path.
pub fn render_launcher_entry(executable: &Path) -> String {
    let quoted = desktop_entry_quote_argument(&executable.to_string_lossy());
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=Seuil Setup\n\
         Exec={quoted} gui\n\
         Terminal=false\n\
         Icon=bluetooth\n\
         Categories=Utility;Settings;\n"
    )
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

fn resolve_path(path: &Path) -> PathBuf {
    let mut missing = Vec::new();
    let mut current = path.to_path_buf();
    loop {
        if let Ok(canonical) = std::fs::canonicalize(&current) {
            let mut resolved = canonical;
            for part in missing.iter().rev() {
                resolved.push(part);
            }
            return normalize_lexical(&resolved);
        }
        match current.file_name() {
            Some(name) => {
                missing.push(name.to_os_string());
                if !current.pop() {
                    return normalize_lexical(path);
                }
            }
            None => return normalize_lexical(path),
        }
    }
}

fn home_dir_resolved() -> Result<PathBuf> {
    let home = std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .context("HOME is not set; cannot locate the applications directory")?;
    let path = PathBuf::from(home);
    let absolute = if path.is_absolute() {
        path
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(&path))
            .context("resolve a relative HOME")?
    };
    Ok(resolve_path(&absolute))
}

fn verify_or_create_component(path: &Path, home: &Path, create: bool) -> Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            anyhow::bail!("refusing to use symlinked launcher path {}", path.display())
        }
        Ok(metadata) if !metadata.file_type().is_dir() => {
            anyhow::bail!("{} is not a directory", path.display())
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let resolved = resolve_path(path);
            if !resolved.starts_with(home) {
                anyhow::bail!("refusing launcher path {} outside $HOME", path.display());
            }
            if create {
                match std::fs::create_dir(path) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(error) => {
                        return Err(error).with_context(|| format!("create {}", path.display()));
                    }
                }
                let metadata = std::fs::symlink_metadata(path)
                    .with_context(|| format!("inspect {}", path.display()))?;
                if metadata.file_type().is_symlink() || !metadata.file_type().is_dir() {
                    anyhow::bail!("refusing launcher path {}", path.display());
                }
            }
        }
        Err(error) => return Err(error.into()),
    }
    let resolved = resolve_path(path);
    if !resolved.starts_with(home) {
        anyhow::bail!("refusing launcher path {} outside $HOME", path.display());
    }
    Ok(())
}

fn applications_dir_checked(create: bool) -> Result<PathBuf> {
    let home = home_dir_resolved()?;
    let mut current = home.clone();
    for component in [".local", "share", "applications"] {
        current.push(component);
        verify_or_create_component(&current, &home, create)?;
    }
    Ok(current)
}

/// Path of the repeat launcher under `$HOME`.
pub fn repeat_launcher_path() -> Result<PathBuf> {
    Ok(applications_dir_checked(false)?.join(REPEAT_LAUNCHER_FILE))
}

fn reject_symlink(path: &Path) -> Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            anyhow::bail!("refusing to use symlinked launcher path {}", path.display())
        }
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn current_uid() -> u32 {
    std::fs::metadata("/proc/self")
        .map(|metadata| metadata.uid())
        .unwrap_or(0)
}

/// Writes the repeat launcher atomically when absent and refreshes the desktop
/// database when `update-desktop-database` is available. [FR-047]
pub fn ensure_repeat_launcher() -> Result<PathBuf> {
    applications_dir_checked(true)?;
    let path = repeat_launcher_path()?;
    reject_symlink(&path)?;
    if let Ok(metadata) = std::fs::metadata(&path) {
        if !metadata.is_file() {
            anyhow::bail!("{} is not a regular file", path.display());
        }
        if metadata.uid() != current_uid() {
            anyhow::bail!("{} is not owned by the current user", path.display());
        }
        refresh_desktop_database(path.parent());
        return Ok(path);
    }

    let executable = std::env::current_exe().context("locate the running seuil executable")?;
    let contents = render_launcher_entry(&executable);
    write_atomic_owned(&path, contents.as_bytes(), 0o644)?;
    refresh_desktop_database(path.parent());
    Ok(path)
}

fn write_atomic_owned(path: &Path, contents: &[u8], mode: u32) -> Result<()> {
    reject_symlink(path)?;
    let parent = path
        .parent()
        .with_context(|| format!("{} has no parent directory", path.display()))?;
    let home = home_dir_resolved()?;
    let resolved_parent = resolve_path(parent);
    if !resolved_parent.starts_with(&home) || resolved_parent.as_path() != parent {
        anyhow::bail!(
            "refusing to write launcher outside $HOME: {}",
            path.display()
        );
    }
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .with_context(|| format!("{} has no file name", path.display()))?;
    let mut random = [0u8; 8];
    rand::thread_rng().fill_bytes(&mut random);
    let unique = hex::encode(random);
    let temp = parent.join(format!(".{name}.{}.{unique}.tmp", std::process::id()));
    reject_symlink(&temp)?;

    let result = (|| -> Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&temp)
            .with_context(|| format!("create {}", temp.display()))?;
        file.set_permissions(std::fs::Permissions::from_mode(mode))
            .with_context(|| format!("set permissions on {}", temp.display()))?;
        file.write_all(contents)
            .with_context(|| format!("write {}", temp.display()))?;
        file.sync_all()
            .with_context(|| format!("sync {}", temp.display()))?;
        if let Ok(metadata) = std::fs::symlink_metadata(&temp)
            && metadata.uid() != current_uid()
        {
            anyhow::bail!("{} is not owned by the current user", temp.display());
        }
        std::fs::rename(&temp, path)
            .with_context(|| format!("rename {} to {}", temp.display(), path.display()))?;
        Ok(())
    })();

    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

fn refresh_desktop_database(dir: Option<&Path>) {
    let Some(dir) = dir else {
        return;
    };
    let _ = Command::new("update-desktop-database")
        .arg(dir)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_reserved_characters_and_doubles_percent() {
        let quoted = desktop_entry_quote_argument("a b\"`$\\%c");
        assert_eq!(quoted, "\"a b\\\\\"\\\\`\\\\$\\\\\\\\%%c\"");
    }

    #[test]
    fn renders_application_entry_with_gui_argument() {
        let entry = render_launcher_entry(Path::new("/home/deck/My Apps/seuil"));
        assert!(entry.contains("Type=Application\n"));
        assert!(entry.contains("Name=Seuil Setup\n"));
        assert!(entry.contains("Exec=\"/home/deck/My Apps/seuil\" gui\n"));
        assert!(entry.contains("Terminal=false\n"));
        assert!(entry.contains("Categories=Utility;Settings;\n"));
    }
}
