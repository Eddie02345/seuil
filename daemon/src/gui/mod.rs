//! Desktop Mode GUI, session gate, and dialog backend selection.
//!
//! [FR-047|NFR-013] `seuil gui` runs only inside a graphical Desktop Mode
//! session. GUI-driven child phases inherit an internal marker and refuse
//! outside a graphical session as well; direct terminal `seuil setup` sets no
//! marker and keeps its existing behavior.

pub mod dialog;
pub mod flow;
pub mod launcher;

use anyhow::Result;

/// Internal marker set only on child processes spawned by `seuil gui`.
pub const GUI_CHILD_MARKER: &str = "SEUIL_GUI_CHILD";

/// Returns whether the process was spawned as a GUI-driven child phase.
pub fn is_gui_child() -> bool {
    std::env::var(GUI_CHILD_MARKER).is_ok_and(|value| value == "1")
}

/// Returns whether a graphical desktop session variable is present.
pub fn graphical_session_available() -> bool {
    ["DISPLAY", "WAYLAND_DISPLAY"].iter().any(|name| {
        std::env::var_os(name)
            .map(|value| !value.is_empty())
            .unwrap_or(false)
    })
}

/// Refuses outside a graphical session with a message naming Desktop Mode.
/// [FR-047]
pub fn ensure_graphical_session() -> Result<()> {
    if graphical_session_available() {
        return Ok(());
    }
    anyhow::bail!(
        "Seuil Setup requires a graphical session. Switch this Steam Deck to Desktop Mode and \
         launch Seuil Setup again."
    )
}

/// Refuses GUI-driven child phases when no graphical session is available.
/// Direct terminal `seuil setup` (no marker) is a no-op. [FR-047]
pub fn ensure_gui_child_session() -> Result<()> {
    if is_gui_child() {
        ensure_graphical_session()?;
    }
    Ok(())
}

/// Runs the Desktop Mode GUI: session gate, backend selection, launcher
/// self-install, and the setup/doctor/BlueZ flow. [FR-047]
pub fn run(adapter: &str) -> Result<()> {
    flow::run(adapter)
}
