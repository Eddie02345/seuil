//! Dialog backend seam for the Desktop Mode GUI.
//!
//! [FR-047|NFR-012|NFR-013] Real backends run `kdialog` (preferred) or
//! `zenity` with argument vectors only, never through a shell. Selecting a
//! backend writes no file. Tests drive the same trait with scripted replies and
//! no display.

use std::io::Read;
use std::process::{Child, ChildStdout, Command, Stdio};
#[cfg(test)]
use std::sync::Condvar;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};

use crate::cache;

/// A dialog backend capable of rendering the GUI's dialog requests.
pub trait DialogBackend: Send + Sync {
    /// Modal informational message; waits for acknowledgment.
    fn message(&self, title: &str, text: &str) -> Result<()>;
    /// Modal error message; waits for acknowledgment.
    fn error(&self, title: &str, text: &str) -> Result<()>;
    /// Scrollable text result dialog; waits for acknowledgment.
    fn text_result(&self, title: &str, text: &str) -> Result<()>;
    /// Yes/no confirmation; returns `true` on explicit confirmation.
    fn confirm(&self, title: &str, text: &str) -> Result<bool>;
    /// Menu or list selection; returns the chosen index or `None` on cancel.
    fn select(
        &self,
        title: &str,
        text: &str,
        options: &[String],
        default: Option<usize>,
    ) -> Result<Option<usize>>;
    /// Starts a text input dialog so the caller can dismiss it without
    /// waiting for a pasted value.
    fn start_input(&self, title: &str, label: &str) -> Result<Arc<dyn InputDialog>>;
}

/// Handle to an open text input dialog.
pub trait InputDialog: Send + Sync {
    /// Waits for the user's text; returns `None` on cancel or dismissal.
    fn wait(&self) -> Result<Option<String>>;
    /// Closes the dialog if it is still open; safe to call more than once.
    fn dismiss(&self);
}

/// Returns whether `name` resolves to an executable file on `PATH`.
fn command_on_path(name: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| {
        let candidate = dir.join(name);
        std::fs::metadata(&candidate)
            .map(|metadata| {
                metadata.is_file() && {
                    use std::os::unix::fs::PermissionsExt;
                    metadata.permissions().mode() & 0o111 != 0
                }
            })
            .unwrap_or(false)
    })
}

/// Selects `kdialog` when present, otherwise `zenity`. Writes no file.
/// [FR-047] [FR-050]
pub fn select_backend() -> Result<Arc<dyn DialogBackend>> {
    if command_on_path("kdialog") {
        return Ok(Arc::new(KdialogBackend));
    }
    if command_on_path("zenity") {
        return Ok(Arc::new(ZenityBackend));
    }
    anyhow::bail!(
        "missing dialog backend: neither kdialog nor zenity is installed in a graphical Desktop \
         Mode session"
    )
}

struct ProcessInputDialog {
    child: Mutex<Option<Child>>,
    stdout: Mutex<Option<ChildStdout>>,
    dismissed: AtomicBool,
}

impl ProcessInputDialog {
    fn new(mut child: Child) -> Self {
        let stdout = child.stdout.take();
        Self {
            child: Mutex::new(Some(child)),
            stdout: Mutex::new(stdout),
            dismissed: AtomicBool::new(false),
        }
    }
}

impl InputDialog for ProcessInputDialog {
    fn wait(&self) -> Result<Option<String>> {
        let mut text = String::new();
        let active = self
            .child
            .lock()
            .map(|guard| guard.is_some())
            .unwrap_or(false);
        if !active && self.dismissed.load(Ordering::SeqCst) {
            return Ok(None);
        }
        let mut guard = self
            .stdout
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(mut output) = guard.take() {
            let _ = output.read_to_string(&mut text);
        }
        drop(guard);

        let mut child_guard = self
            .child
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(mut child) = child_guard.take() else {
            return Ok(None);
        };
        drop(child_guard);
        let status = child.wait().with_context(|| "wait for dialog input")?;
        if self.dismissed.load(Ordering::SeqCst) || !status.success() {
            return Ok(None);
        }
        Ok(Some(text.trim_end_matches(['\r', '\n']).to_string()))
    }

    fn dismiss(&self) {
        self.dismissed.store(true, Ordering::SeqCst);
        let child = self
            .child
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(mut child) = child {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// `kdialog` backend. [FR-047]
pub struct KdialogBackend;

impl KdialogBackend {
    fn run_status(&self, args: &[&str]) -> Result<std::process::ExitStatus> {
        Command::new("kdialog")
            .args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .context("run kdialog")
    }
}

impl DialogBackend for KdialogBackend {
    fn message(&self, title: &str, text: &str) -> Result<()> {
        self.run_status(&["--title", title, "--msgbox", text])
            .map(drop)
    }

    fn error(&self, title: &str, text: &str) -> Result<()> {
        self.run_status(&["--title", title, "--error", text])
            .map(drop)
    }

    fn text_result(&self, title: &str, text: &str) -> Result<()> {
        let file = cache::write_private_temp_file("dialog", text)?;
        let result = Command::new("kdialog")
            .args(["--title", title, "--textbox"])
            .arg(&file)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .context("run kdialog");
        cache::cleanup_temp_file(&file);
        result.map(drop)
    }

    fn confirm(&self, title: &str, text: &str) -> Result<bool> {
        let status = self.run_status(&["--title", title, "--yesno", text])?;
        Ok(status.success())
    }

    fn select(
        &self,
        title: &str,
        text: &str,
        options: &[String],
        default: Option<usize>,
    ) -> Result<Option<usize>> {
        if options.is_empty() {
            return Ok(None);
        }
        let default_index = default.filter(|index| *index < options.len());
        let mut prompt = text.to_string();
        if let Some(index) = default_index {
            prompt.push_str(&format!("\n\nDefault: {}", options[index]));
        }
        let mut order: Vec<usize> = Vec::with_capacity(options.len());
        if let Some(index) = default_index {
            order.push(index);
        }
        for index in 0..options.len() {
            if Some(index) != default_index {
                order.push(index);
            }
        }
        let mut args: Vec<String> = vec!["--title".into(), title.into(), "--menu".into(), prompt];
        for index in order {
            args.push(index.to_string());
            args.push(options[index].clone());
        }
        let output = Command::new("kdialog")
            .args(&args)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output()
            .context("run kdialog")?;
        if !output.status.success() {
            return Ok(None);
        }
        let selected = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if selected.is_empty() {
            return Ok(None);
        }
        let index = selected
            .parse::<usize>()
            .map_err(|_| anyhow::anyhow!("kdialog returned an unexpected selection"))?;
        Ok(options.get(index).map(|_| index))
    }

    fn start_input(&self, title: &str, label: &str) -> Result<Arc<dyn InputDialog>> {
        let child = Command::new("kdialog")
            .args(["--title", title, "--inputbox", label])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("run kdialog")?;
        Ok(Arc::new(ProcessInputDialog::new(child)))
    }
}

/// `zenity` fallback backend. [FR-047]
pub struct ZenityBackend;

impl DialogBackend for ZenityBackend {
    fn message(&self, title: &str, text: &str) -> Result<()> {
        Command::new("zenity")
            .args(["--info", "--title", title, "--text", text, "--no-markup"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .context("run zenity")
            .map(drop)
    }

    fn error(&self, title: &str, text: &str) -> Result<()> {
        Command::new("zenity")
            .args(["--error", "--title", title, "--text", text, "--no-markup"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .context("run zenity")
            .map(drop)
    }

    fn text_result(&self, title: &str, text: &str) -> Result<()> {
        let file = cache::write_private_temp_file("dialog", text)?;
        let result = Command::new("zenity")
            .args(["--text-info", "--title", title, "--filename"])
            .arg(&file)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .context("run zenity");
        cache::cleanup_temp_file(&file);
        result.map(drop)
    }

    fn confirm(&self, title: &str, text: &str) -> Result<bool> {
        let status = Command::new("zenity")
            .args([
                "--question",
                "--title",
                title,
                "--text",
                text,
                "--no-markup",
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .context("run zenity")?;
        Ok(status.success())
    }

    fn select(
        &self,
        title: &str,
        text: &str,
        options: &[String],
        default: Option<usize>,
    ) -> Result<Option<usize>> {
        if options.is_empty() {
            return Ok(None);
        }
        let mut args: Vec<String> = vec![
            "--list".into(),
            "--radiolist".into(),
            "--title".into(),
            title.into(),
            "--text".into(),
            text.into(),
            "--column=Select".into(),
            "--column=Option".into(),
            "--print-column=2".into(),
        ];
        let selected = default.unwrap_or(0).min(options.len() - 1);
        for (index, option) in options.iter().enumerate() {
            args.push(if index == selected { "TRUE" } else { "FALSE" }.into());
            args.push(format!("{index}. {option}"));
        }
        let output = Command::new("zenity")
            .args(&args)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output()
            .context("run zenity")?;
        if !output.status.success() {
            return Ok(None);
        }
        let selected = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if selected.is_empty() {
            return Ok(None);
        }
        for (index, option) in options.iter().enumerate() {
            let label = format!("{index}. {option}");
            if selected == label || selected == *option {
                return Ok(Some(index));
            }
        }
        if let Some(prefix) = selected.split('.').next()
            && let Ok(index) = prefix.trim().parse::<usize>()
            && options.get(index).is_some()
        {
            return Ok(Some(index));
        }
        Ok(None)
    }

    fn start_input(&self, title: &str, label: &str) -> Result<Arc<dyn InputDialog>> {
        let child = Command::new("zenity")
            .args(["--entry", "--title", title, "--text", label])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("run zenity")?;
        Ok(Arc::new(ProcessInputDialog::new(child)))
    }
}

/// Scripted input dialog used by the dialog-backend tests.
#[cfg(test)]
#[allow(dead_code)]
pub struct ScriptedInput {
    state: Arc<(Mutex<ScriptedInputState>, Condvar)>,
}

#[cfg(test)]
#[allow(dead_code)]
#[derive(Clone)]
enum ScriptedInputState {
    Pending,
    Value(Option<String>),
    Dismissed,
}

#[cfg(test)]
#[allow(dead_code)]
impl ScriptedInput {
    fn pending() -> Self {
        Self {
            state: Arc::new((Mutex::new(ScriptedInputState::Pending), Condvar::new())),
        }
    }

    /// Resolves a pending prompt with `value` (`None` means cancel).
    pub fn resolve(&self, value: Option<String>) {
        let (lock, condvar) = &*self.state;
        let mut state = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if matches!(*state, ScriptedInputState::Pending) {
            *state = ScriptedInputState::Value(value);
            condvar.notify_all();
        }
    }

    /// Reports whether the prompt was dismissed by the flow.
    pub fn was_dismissed(&self) -> bool {
        let (lock, _) = &*self.state;
        matches!(
            *lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner()),
            ScriptedInputState::Dismissed
        )
    }
}

#[cfg(test)]
#[allow(dead_code)]
impl InputDialog for ScriptedInput {
    fn wait(&self) -> Result<Option<String>> {
        let (lock, condvar) = &*self.state;
        let mut state = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        loop {
            match &*state {
                ScriptedInputState::Pending => {
                    state = condvar
                        .wait(state)
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                }
                ScriptedInputState::Value(value) => return Ok(value.clone()),
                ScriptedInputState::Dismissed => return Ok(None),
            }
        }
    }

    fn dismiss(&self) {
        let (lock, condvar) = &*self.state;
        let mut state = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if matches!(*state, ScriptedInputState::Pending) {
            *state = ScriptedInputState::Dismissed;
            condvar.notify_all();
        }
    }
}

/// A reply consumed by [`ScriptedBackend`].
#[cfg(test)]
#[allow(dead_code)]
#[derive(Clone, Debug)]
pub enum ScriptedReply {
    Message,
    Error,
    TextResult,
    Confirm(bool),
    Select(Option<usize>),
    Input(Option<String>),
    PendingInput,
}

/// One recorded dialog call.
#[cfg(test)]
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DialogCall {
    pub kind: &'static str,
    pub title: String,
    pub text: String,
    pub options: Vec<String>,
    pub default: Option<usize>,
}

/// Scripted test backend that requires no display. [NFR-013]
#[cfg(test)]
#[allow(dead_code)]
pub struct ScriptedBackend {
    replies: Mutex<std::collections::VecDeque<ScriptedReply>>,
    calls: Mutex<Vec<DialogCall>>,
    last_input: Mutex<Option<Arc<ScriptedInput>>>,
}

#[cfg(test)]
#[allow(dead_code)]
impl Default for ScriptedBackend {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
#[allow(dead_code)]
impl ScriptedBackend {
    /// Creates an empty scripted backend.
    pub fn new() -> Self {
        Self {
            replies: Mutex::new(std::collections::VecDeque::new()),
            calls: Mutex::new(Vec::new()),
            last_input: Mutex::new(None),
        }
    }

    /// Appends one scripted reply in call order.
    pub fn queue(&self, reply: ScriptedReply) {
        self.replies
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push_back(reply);
    }

    /// Returns the calls made so far.
    pub fn calls(&self) -> Vec<DialogCall> {
        self.calls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Returns the most recently started input prompt handle.
    pub fn last_input(&self) -> Option<Arc<ScriptedInput>> {
        self.last_input
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn next_reply(&self, expected: &str) -> ScriptedReply {
        self.replies
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .pop_front()
            .unwrap_or_else(|| panic!("scripted backend has no reply for {expected}"))
    }

    fn record(&self, call: DialogCall) {
        self.calls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(call);
    }
}

#[cfg(test)]
#[allow(dead_code)]
impl DialogBackend for ScriptedBackend {
    fn message(&self, title: &str, text: &str) -> Result<()> {
        assert!(
            matches!(self.next_reply("message"), ScriptedReply::Message),
            "scripted reply for message did not match"
        );
        self.record(DialogCall {
            kind: "message",
            title: title.into(),
            text: text.into(),
            options: Vec::new(),
            default: None,
        });
        Ok(())
    }

    fn error(&self, title: &str, text: &str) -> Result<()> {
        assert!(
            matches!(self.next_reply("error"), ScriptedReply::Error),
            "scripted reply for error did not match"
        );
        self.record(DialogCall {
            kind: "error",
            title: title.into(),
            text: text.into(),
            options: Vec::new(),
            default: None,
        });
        Ok(())
    }

    fn text_result(&self, title: &str, text: &str) -> Result<()> {
        assert!(
            matches!(self.next_reply("text_result"), ScriptedReply::TextResult),
            "scripted reply for text_result did not match"
        );
        self.record(DialogCall {
            kind: "text_result",
            title: title.into(),
            text: text.into(),
            options: Vec::new(),
            default: None,
        });
        Ok(())
    }

    fn confirm(&self, title: &str, text: &str) -> Result<bool> {
        let reply = self.next_reply("confirm");
        let ScriptedReply::Confirm(value) = reply else {
            panic!("scripted reply for confirm did not match");
        };
        self.record(DialogCall {
            kind: "confirm",
            title: title.into(),
            text: text.into(),
            options: Vec::new(),
            default: None,
        });
        Ok(value)
    }

    fn select(
        &self,
        title: &str,
        text: &str,
        options: &[String],
        default: Option<usize>,
    ) -> Result<Option<usize>> {
        let reply = self.next_reply("select");
        let ScriptedReply::Select(value) = reply else {
            panic!("scripted reply for select did not match");
        };
        self.record(DialogCall {
            kind: "select",
            title: title.into(),
            text: text.into(),
            options: options.to_vec(),
            default,
        });
        Ok(value)
    }

    fn start_input(&self, title: &str, label: &str) -> Result<Arc<dyn InputDialog>> {
        let reply = self.next_reply("start_input");
        self.record(DialogCall {
            kind: "start_input",
            title: title.into(),
            text: label.into(),
            options: Vec::new(),
            default: None,
        });
        match reply {
            ScriptedReply::Input(value) => Ok(Arc::new(ImmediateInput::new(value))),
            ScriptedReply::PendingInput => {
                let input = Arc::new(ScriptedInput::pending());
                *self
                    .last_input
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Arc::clone(&input));
                Ok(input)
            }
            _ => panic!("scripted reply for start_input did not match"),
        }
    }
}

#[cfg(test)]
#[allow(dead_code)]
struct ImmediateInput {
    value: Mutex<Option<String>>,
}

#[cfg(test)]
#[allow(dead_code)]
impl ImmediateInput {
    fn new(value: Option<String>) -> Self {
        Self {
            value: Mutex::new(value),
        }
    }
}

#[cfg(test)]
#[allow(dead_code)]
impl InputDialog for ImmediateInput {
    fn wait(&self) -> Result<Option<String>> {
        Ok(self
            .value
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take())
    }

    fn dismiss(&self) {
        *self
            .value
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    }
}
