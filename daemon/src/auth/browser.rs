//! Linux desktop integration for the Samsung `ms-app://` OAuth redirect.
//!
//! Samsung's PC SDK hands the authorization code back through a custom
//! `ms-app://` URI. Linux browsers have no handler for it, so the page can sit
//! on a loading spinner after sign-in. `seuil setup` temporarily registers this
//! binary as that handler, receives the redirect over a local Unix socket, and
//! removes the registration when the login ends.

use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tracing::debug;

use super::normalize_callback_input;

const DESKTOP_FILE: &str = "seuil-auth.desktop";
const SCHEME: &str = "x-scheme-handler/ms-app";
const MAX_CALLBACK_BYTES: usize = 256 * 1024;

/// Socket the browser callback helper writes to.
///
/// Prefers the user runtime directory, falls back to the Seuil config directory
/// when `XDG_RUNTIME_DIR` is unset. `MCFDS_AUTH_SOCKET` overrides both.
pub fn socket_path() -> PathBuf {
    if let Some(path) = std::env::var_os("MCFDS_AUTH_SOCKET") {
        return PathBuf::from(path);
    }
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") {
        return PathBuf::from(dir).join("seuil-auth.sock");
    }
    crate::config::config_dir().join("auth.sock")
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
        if let Ok(canonical) = fs::canonicalize(&current) {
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
        .context("HOME is not set; cannot locate the callback desktop entry")?;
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

fn data_home_contained(home: &Path) -> PathBuf {
    if let Some(base) = std::env::var_os("XDG_DATA_HOME").filter(|value| !value.is_empty()) {
        let path = PathBuf::from(base);
        let absolute = if path.is_absolute() {
            path
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(&path))
                .unwrap_or(path)
        };
        let resolved = resolve_path(&absolute);
        if resolved.starts_with(home) {
            return resolved;
        }
    }
    home.join(".local/share")
}

fn reject_symlink(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            anyhow::bail!("refusing to use symlinked callback path {}", path.display())
        }
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn current_uid() -> u32 {
    fs::metadata("/proc/self")
        .map(|metadata| metadata.uid())
        .unwrap_or(0)
}

fn verify_or_create_component(path: &Path, home: &Path, create: bool) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            anyhow::bail!("refusing to use symlinked callback path {}", path.display())
        }
        Ok(metadata) if !metadata.file_type().is_dir() => {
            anyhow::bail!("{} is not a directory", path.display())
        }
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let resolved = resolve_path(path);
            if !resolved.starts_with(home) {
                anyhow::bail!("refusing callback path {} outside $HOME", path.display());
            }
            if create {
                match fs::create_dir(path) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(error) => {
                        return Err(error).with_context(|| format!("create {}", path.display()));
                    }
                }
                let metadata = fs::symlink_metadata(path)
                    .with_context(|| format!("inspect {}", path.display()))?;
                if metadata.file_type().is_symlink() || !metadata.file_type().is_dir() {
                    anyhow::bail!("refusing callback path {}", path.display());
                }
            }
        }
        Err(error) => return Err(error.into()),
    }
    let resolved = resolve_path(path);
    if !resolved.starts_with(home) {
        anyhow::bail!("refusing callback path {} outside $HOME", path.display());
    }
    Ok(())
}

fn contained_applications_dir(create: bool) -> Result<PathBuf> {
    let home = home_dir_resolved()?;
    let base = data_home_contained(&home);
    let resolved_base = resolve_path(&base);
    let base = if resolved_base.starts_with(&home) {
        resolved_base
    } else {
        home.join(".local/share")
    };
    let applications = base.join("applications");
    let relative = applications
        .strip_prefix(&home)
        .map_err(|_| anyhow::anyhow!("refusing callback path outside $HOME"))?;
    let mut current = home.clone();
    for component in relative.components() {
        match component {
            Component::Normal(name) => {
                current.push(name);
                verify_or_create_component(&current, &home, create)?;
            }
            Component::CurDir => {}
            _ => anyhow::bail!("refusing callback path {}", applications.display()),
        }
    }
    Ok(current)
}

/// Hidden `seuil auth-callback <URL>` entry point: forwards the browser redirect
/// to the waiting `seuil setup` process and exits.
pub async fn send_callback(raw: &str) -> Result<()> {
    let url = normalize_callback_input(raw);
    if !url.starts_with("ms-app://") {
        anyhow::bail!("expected an ms-app:// callback URL");
    }
    let socket = socket_path();
    let mut stream = UnixStream::connect(&socket).await.with_context(|| {
        format!(
            "connect to {} (is `seuil setup` waiting for the browser?)",
            socket.display()
        )
    })?;
    stream.write_all(url.as_bytes()).await?;
    stream.shutdown().await?;
    Ok(())
}

/// Temporary registration of Seuil as the `ms-app://` handler.
///
/// Dropping it removes the socket, deletes the desktop entry, and restores the
/// handler that was registered before setup started.
pub struct CallbackRegistration {
    listener: UnixListener,
    socket: PathBuf,
    desktop: Option<PathBuf>,
    previous_handler: Option<String>,
}

impl CallbackRegistration {
    /// Binds the callback socket and installs the desktop entry.
    pub fn install() -> Result<Self> {
        let socket = socket_path();
        if let Some(parent) = socket.parent() {
            fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
        }
        remove_stale_socket(&socket)?;
        let listener =
            UnixListener::bind(&socket).with_context(|| format!("bind {}", socket.display()))?;
        let _ = fs::set_permissions(&socket, fs::Permissions::from_mode(0o600));

        let previous_handler = query_default_handler();
        let desktop = match write_desktop_entry() {
            Ok(desktop) => Some(desktop),
            Err(error) => {
                if !super::json_output_enabled() {
                    eprintln!("warning: could not install the ms-app:// callback entry: {error}");
                }
                None
            }
        };
        if desktop.is_some() && !register_handler() && !super::json_output_enabled() {
            eprintln!(
                "warning: the browser cannot open Seuil automatically; paste the ms-app:// \
                 URL from the browser console when setup asks for it"
            );
        }

        Ok(Self {
            listener,
            socket,
            desktop,
            previous_handler,
        })
    }

    /// Waits for one connection and returns the URL it carried.
    pub async fn receive(&self) -> Result<String> {
        let (mut stream, _) = self
            .listener
            .accept()
            .await
            .context("accept the browser callback")?;
        let mut raw = Vec::new();
        let mut buffer = [0u8; 8192];
        loop {
            let count = stream.read(&mut buffer).await?;
            if count == 0 {
                break;
            }
            raw.extend_from_slice(&buffer[..count]);
            if raw.len() >= MAX_CALLBACK_BYTES {
                break;
            }
        }
        Ok(normalize_callback_input(&String::from_utf8_lossy(&raw)))
    }
}

impl Drop for CallbackRegistration {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.socket);
        if let Some(desktop) = &self.desktop {
            let _ = fs::remove_file(desktop);
            refresh_desktop_database(desktop.parent());
            restore_handler(self.previous_handler.as_deref());
        }
    }
}

fn remove_stale_socket(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_socket() => {
            fs::remove_file(path).with_context(|| format!("remove stale {}", path.display()))?;
        }
        Ok(_) => anyhow::bail!(
            "{} exists and is not a socket; remove it and retry",
            path.display()
        ),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(error).with_context(|| format!("inspect {}", path.display()));
        }
    }
    Ok(())
}

fn write_desktop_entry() -> Result<PathBuf> {
    let dir = contained_applications_dir(true)?;
    let exe = std::env::current_exe().context("locate the running seuil executable")?;
    let path = dir.join(DESKTOP_FILE);
    let entry = format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=Seuil Auth Callback\n\
         Comment=Receive the Samsung ms-app:// sign-in redirect\n\
         Exec={} auth-callback %u\n\
         MimeType={SCHEME};\n\
         NoDisplay=true\n\
         Terminal=false\n",
        exec_quote(&exe)
    );
    write_atomic_owned(&path, entry.as_bytes(), 0o644)?;
    refresh_desktop_database(Some(&dir));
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
        anyhow::bail!("refusing to write callback entry outside $HOME");
    }
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .with_context(|| format!("{} has no file name", path.display()))?;
    let unique = hex::encode(super::crypto::random_bytes(8));
    let temp = parent.join(format!(".{name}.{}.{unique}.tmp", std::process::id()));
    reject_symlink(&temp)?;

    let result = (|| -> Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&temp)
            .with_context(|| format!("create {}", temp.display()))?;
        file.set_permissions(fs::Permissions::from_mode(mode))
            .with_context(|| format!("set permissions on {}", temp.display()))?;
        file.write_all(contents)
            .with_context(|| format!("write {}", temp.display()))?;
        file.sync_all()
            .with_context(|| format!("sync {}", temp.display()))?;
        if let Ok(metadata) = fs::symlink_metadata(&temp)
            && metadata.uid() != current_uid()
        {
            anyhow::bail!("{} is not owned by the current user", temp.display());
        }
        fs::rename(&temp, path)
            .with_context(|| format!("rename {} to {}", temp.display(), path.display()))?;
        Ok(())
    })();

    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn exec_quote(path: &Path) -> String {
    let text = path.to_string_lossy();
    if text
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '"' | '\'' | '\\' | '$' | '`'))
    {
        format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        text.into_owned()
    }
}

fn xdg_mime_command() -> Command {
    let mut command = Command::new("xdg-mime");
    if super::json_output_enabled() {
        command.stdout(Stdio::null()).stderr(Stdio::null());
    }
    command
}

fn register_handler() -> bool {
    match xdg_mime_command()
        .args(["default", DESKTOP_FILE, SCHEME])
        .status()
    {
        Ok(status) if status.success() => match query_default_handler() {
            Some(handler) if handler == DESKTOP_FILE => true,
            Some(handler) => {
                if !super::json_output_enabled() {
                    eprintln!(
                        "warning: xdg-mime registered {handler}, not {DESKTOP_FILE}, for {SCHEME}"
                    );
                }
                false
            }
            None => {
                if !super::json_output_enabled() {
                    eprintln!("warning: xdg-mime could not confirm the {SCHEME} handler");
                }
                false
            }
        },
        Ok(status) => {
            if !super::json_output_enabled() {
                eprintln!("warning: xdg-mime failed to register the {SCHEME} handler: {status}");
            }
            false
        }
        Err(error) => {
            if !super::json_output_enabled() {
                eprintln!(
                    "warning: xdg-mime is unavailable ({error}); install xdg-utils or paste the URL"
                );
            }
            false
        }
    }
}

fn query_default_handler() -> Option<String> {
    let output = Command::new("xdg-mime")
        .args(["query", "default", SCHEME])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let value = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (!value.is_empty()).then_some(value)
}

fn restore_handler(previous: Option<&str>) {
    let Some(previous) = previous.filter(|name| *name != DESKTOP_FILE) else {
        return;
    };
    match xdg_mime_command()
        .args(["default", previous, SCHEME])
        .status()
    {
        Ok(status) if status.success() => {}
        Ok(status) => {
            debug!(%status, handler = previous, "Could not restore the previous ms-app:// handler")
        }
        Err(error) => debug!(error = %error, "Could not restore the previous ms-app:// handler"),
    }
}

/// Removes the temporary callback socket and desktop entry left behind if a
/// GUI-driven enrollment child had to be terminated. [FR-049]
pub fn cleanup_registration_artifacts() {
    let socket = socket_path();
    let _ = fs::remove_file(&socket);
    if let Ok(dir) = contained_applications_dir(false) {
        let desktop = dir.join(DESKTOP_FILE);
        if fs::symlink_metadata(&desktop).is_ok() {
            let _ = fs::remove_file(&desktop);
            refresh_desktop_database(Some(&dir));
        }
    }
}

fn refresh_desktop_database(dir: Option<&Path>) {
    let Some(dir) = dir else {
        return;
    };
    match Command::new("update-desktop-database")
        .arg(dir)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
    {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            debug!("update-desktop-database is not installed");
        }
        Err(error) => debug!(error = %error, "update-desktop-database failed"),
    }
}
