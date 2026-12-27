//! Cache and scratch paths under `$HOME`.
//!
//! [FR-048|FR-047|NFR-012] `XDG_CACHE_HOME` is honoured only when it resolves
//! inside `$HOME`; otherwise the cache is `$HOME/.cache`. Scratch directories
//! and temporary files are owner-only and created with unpredictable names.

use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result};
use rand::RngCore;

/// Returns the user's home directory or an error when it is unset.
pub fn home_dir() -> Result<PathBuf> {
    let home = std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .context("HOME is not set; cannot resolve a cache directory under $HOME")?;
    let path = PathBuf::from(home);
    if path.is_absolute() {
        Ok(path)
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(&path))
            .context("resolve a relative HOME against the current directory")
    }
}

/// Lexically normalizes `.` and `..` without touching the filesystem.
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

/// Canonicalizes the deepest existing ancestor and reapplies the remainder, so
/// symlinked ancestors cannot make an in-`$HOME` cache resolve elsewhere.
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

fn resolved_inside(home_resolved: &Path, candidate: &Path) -> Option<PathBuf> {
    if !candidate.is_absolute() {
        return None;
    }
    let resolved = resolve_path(candidate);
    resolved.starts_with(home_resolved).then_some(resolved)
}

/// Resolves the cache root: `XDG_CACHE_HOME` only when set and resolves inside
/// `$HOME`, otherwise `$HOME/.cache`, verified to resolve inside `$HOME` as
/// well. [FR-048|NFR-012]
pub fn cache_root() -> Result<PathBuf> {
    let home = home_dir()?;
    let home_resolved = resolve_path(&home);
    if let Some(configured) = std::env::var_os("XDG_CACHE_HOME").filter(|value| !value.is_empty()) {
        let candidate = PathBuf::from(configured);
        let candidate = if candidate.is_absolute() {
            candidate
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(&candidate))
                .unwrap_or(candidate)
        };
        if let Some(resolved) = resolved_inside(&home_resolved, &candidate) {
            return Ok(resolved);
        }
    }
    let fallback = home.join(".cache");
    resolved_inside(&home_resolved, &fallback).ok_or_else(|| {
        anyhow::anyhow!(
            "refusing cache path {} because it resolves outside $HOME",
            fallback.display()
        )
    })
}

/// Validates a private result file path resolves inside the resolved cache
/// without symlinked components. Returns the resolved path for writing.
#[allow(dead_code)]
pub(crate) fn validate_contained_file_path(root: &Path, path: &Path) -> Result<PathBuf> {
    let root_resolved = resolve_path(root);
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .context("resolve result file path against the current directory")?
            .join(path)
    };
    let relative = absolute.strip_prefix(&root_resolved).map_err(|_| {
        anyhow::anyhow!(
            "refusing result file {} outside the resolved cache {}",
            path.display(),
            root_resolved.display()
        )
    })?;
    if relative.as_os_str().is_empty() {
        anyhow::bail!(
            "refusing result file {} because it equals the cache root",
            path.display()
        );
    }
    let mut current = root_resolved.clone();
    for component in relative.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(name) => {
                current.push(name);
                match std::fs::symlink_metadata(&current) {
                    Ok(metadata) if metadata.file_type().is_symlink() => {
                        anyhow::bail!("refusing symlinked result file path {}", current.display())
                    }
                    Ok(_) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error.into()),
                }
            }
            _ => anyhow::bail!("refusing result file path {}", path.display()),
        }
    }
    let resolved = resolve_path(&absolute);
    if resolved == root_resolved || !resolved.starts_with(&root_resolved) {
        anyhow::bail!(
            "refusing result file {} outside the resolved cache",
            path.display()
        );
    }
    if let Ok(metadata) = std::fs::symlink_metadata(&absolute)
        && metadata.is_dir()
    {
        anyhow::bail!(
            "refusing result file {} because it is a directory",
            path.display()
        );
    }
    Ok(resolved)
}

/// Seuil's own owner-only directory under the resolved cache.
pub fn seuil_cache_dir() -> Result<PathBuf> {
    let dir = cache_root()?.join("seuil");
    ensure_private_dir(&dir)?;
    Ok(dir)
}

fn reject_symlink(path: &Path) -> Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            anyhow::bail!("refusing to use symlinked cache path {}", path.display())
        }
        Ok(metadata) if !metadata.file_type().is_dir() => {
            anyhow::bail!("cache path {} is not a directory", path.display())
        }
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn ensure_private_dir(dir: &Path) -> Result<()> {
    reject_symlink(dir)?;
    std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    reject_symlink(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
        .with_context(|| format!("set permissions on {}", dir.display()))?;
    Ok(())
}

/// Creates an owner-only, unpredictable scratch directory under Seuil's cache.
pub fn create_scratch_dir() -> Result<PathBuf> {
    let parent = seuil_cache_dir()?;
    for _ in 0..16 {
        let suffix = random_suffix();
        let candidate = parent.join(format!("scratch-{suffix}"));
        match std::fs::DirBuilder::new().mode(0o700).create(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(error).with_context(|| format!("create {}", candidate.display()));
            }
        }
    }
    anyhow::bail!(
        "could not create a unique scratch directory under {}",
        parent.display()
    )
}

/// Removes a scratch directory created by [`create_scratch_dir`].
pub fn cleanup_scratch(path: &Path) {
    let _ = std::fs::remove_dir_all(path);
}

/// Creates an owner-only temporary file with `contents` under Seuil's cache.
pub fn write_private_temp_file(prefix: &str, contents: &str) -> Result<PathBuf> {
    let dir = seuil_cache_dir()?;
    for _ in 0..16 {
        let path = dir.join(format!("{prefix}-{}.tmp", random_suffix()));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
        {
            Ok(mut file) => {
                if let Err(error) = file
                    .write_all(contents.as_bytes())
                    .with_context(|| format!("write {}", path.display()))
                {
                    let _ = std::fs::remove_file(&path);
                    return Err(error);
                }
                return Ok(path);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(error).with_context(|| format!("create {}", path.display()));
            }
        }
    }
    anyhow::bail!(
        "could not create a unique temporary file under {}",
        dir.display()
    )
}

/// Removes a temporary file, ignoring an already-missing path.
pub fn cleanup_temp_file(path: &Path) {
    let _ = std::fs::remove_file(path);
}

fn random_suffix() -> String {
    let mut bytes = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lexical_normalization_removes_parent_segments() {
        assert_eq!(
            normalize_lexical(Path::new("/home/deck/.cache/../outside")),
            Path::new("/home/deck/outside")
        );
    }

    #[test]
    fn resolved_inside_rejects_sibling_prefixes() {
        let home = Path::new("/home/deck");
        let home_resolved = resolve_path(home);
        assert!(resolved_inside(&home_resolved, Path::new("/home/deck/.cache")).is_some());
        assert!(resolved_inside(&home_resolved, Path::new("/home/deck2/.cache")).is_none());
        assert!(resolved_inside(&home_resolved, Path::new("/tmp/outside")).is_none());
    }
}
