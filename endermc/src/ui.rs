//! UI logging sink: all user-facing output goes through this module. In CLI mode
//! output goes to the console, in GUI mode it is routed to a callback provided by
//! the GUI (which queues lines and wakes the UI thread).

use std::sync::{Arc, Mutex};

/// A GUI output sink: receives every log line (including raw chunks).
pub type Sink = Arc<dyn Fn(&str) + Send + Sync>;

static SINK: Mutex<Option<Sink>> = Mutex::new(None);

/// Install a sink that captures all subsequent log output (used by the GUI).
pub fn set_sink(sink: Sink) {
    *SINK.lock().unwrap() = Some(sink);
}

/// Remove the sink (output back to console).
pub fn clear_sink() {
    *SINK.lock().unwrap() = None;
}

/// True when a GUI sink is installed (CLI progress bars should be suppressed).
pub fn is_gui() -> bool {
    SINK.lock().unwrap().is_some()
}

/// Log an informational line (replaces println!).
pub fn log(msg: impl AsRef<str>) {
    let msg = msg.as_ref();
    let sink = SINK.lock().unwrap().clone();
    if let Some(f) = sink {
        f(msg);
    } else {
        println!("{msg}");
    }
}

/// Log an error line (replaces eprintln!).
pub fn log_err(msg: impl AsRef<str>) {
    let msg = msg.as_ref();
    let sink = SINK.lock().unwrap().clone();
    if let Some(f) = sink {
        f(&format!("[错误] {msg}"));
    } else {
        eprintln!("{msg}");
    }
}

/// Append a raw chunk without newline handling (for progress bars and game output).
pub fn log_raw(msg: &str) {
    let sink = SINK.lock().unwrap().clone();
    if let Some(f) = sink {
        f(msg);
    } else {
        print!("{msg}");
        use std::io::Write;
        let _ = std::io::stdout().flush();
    }
}

/// Convenience alias used by entry points.
pub fn ui_log(msg: impl AsRef<str>) {
    log(msg);
}
