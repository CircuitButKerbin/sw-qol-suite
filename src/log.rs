//! The suite's log files, in the game's folder next to `swQolSuite.toml`: what happened while
//! the suite started, for when it can't show it (no overlay, no console).
//!
//! - `swQolSuite.log`, always: the suite's own [`line`]s, and every `tracing` event at INFO or
//!   above, which is how hudhook reports errors (e.g. "Render error" from its
//!   `wglSwapBuffers` hook).
//! - `swqol-opengl-debug.txt`, only if that file already exists when the suite starts (the
//!   user creates it to ask for it): the overlay's OpenGL diagnostics, [`gl_line`]s and
//!   `tracing` events with the target [`GL_DEBUG_TARGET`] (the vendored hudhook's per-step GL
//!   error checks). Without the file, none of those diagnostics run.
//!
//! Both are started afresh each time the suite loads; the main log of the run before is kept as
//! `swQolSuite.log.1`, so it is still there after a crash and a restart. A line repeated straight after itself,
//! as a per-frame error is, is written once with a count, and a file stops growing at
//! [`MAX_BYTES`].

use std::fmt::Write as _;
use std::fs::File;
use std::io::Write as _;
use std::path::Path;
use std::sync::Mutex;
use std::time::Instant;

use hudhook::tracing::field::{Field, Visit};
use hudhook::tracing::span::{Attributes, Id, Record};
use hudhook::tracing::{self, Event, Level, Metadata, Subscriber};

const FILE: &str = "swQolSuite.log";
/// The previous run's `swQolSuite.log`.
const PREVIOUS_FILE: &str = "swQolSuite.log.1";
const GL_DEBUG_FILE: &str = "swqol-opengl-debug.txt";
/// The `tracing` target of events meant for the OpenGL debug file. Spelled out in the
/// vendored hudhook too (`vendor/hudhook/src/renderer/backend/opengl3.rs`).
pub const GL_DEBUG_TARGET: &str = "swqols_opengl_debug";
const MAX_BYTES: usize = 1 << 20;

/// One log file.
struct Sink {
    file: File,
    written: usize,
    /// The last line, and how many times since it was written it came again.
    last: String,
    repeats: u32,
}

static MAIN: Mutex<Option<Sink>> = Mutex::new(None);
static GL_DEBUG: Mutex<Option<Sink>> = Mutex::new(None);
static START: Mutex<Option<Instant>> = Mutex::new(None);

/// Starts the logs, and sends `tracing` events (hudhook's) to them. Errors are ignored:
/// without a log the suite works as before.
pub fn init() {
    if let Ok(mut start) = START.lock() {
        *start = Some(Instant::now());
    }
    // replaces the older one; fails harmlessly when there is no log yet
    let _ = std::fs::rename(FILE, PREVIOUS_FILE);
    open(&MAIN, FILE);
    let gl_debug = Path::new(GL_DEBUG_FILE).exists() && open(&GL_DEBUG, GL_DEBUG_FILE);
    // fails if a subscriber is already set, e.g. by a second copy of the suite
    let _ = tracing::subscriber::set_global_default(LogSubscriber);
    let version = format!("swQolSuite {}", env!("SWQOLS_VERSION"));
    line(&version);
    if gl_debug {
        line(&format!("OpenGL debugging is on ({GL_DEBUG_FILE} exists): diagnostics go there"));
        gl_line(&version);
    }
}

/// Creates (or empties) `path` as `sink`. Whether that worked.
fn open(sink: &Mutex<Option<Sink>>, path: &str) -> bool {
    let Ok(file) = File::create(path) else { return false };
    let Ok(mut sink) = sink.lock() else { return false };
    *sink = Some(Sink { file, written: 0, last: String::new(), repeats: 0 });
    true
}

/// Writes `text` as a line of `swQolSuite.log`.
pub fn line(text: &str) {
    write(&MAIN, text);
}

/// Whether the OpenGL diagnostics are asked for (`swqol-opengl-debug.txt` was there).
pub fn gl_debug() -> bool {
    GL_DEBUG.lock().is_ok_and(|sink| sink.is_some())
}

/// Writes `text` as a line of the OpenGL debug file, if there is one.
pub fn gl_line(text: &str) {
    write(&GL_DEBUG, text);
}

fn write(sink: &Mutex<Option<Sink>>, text: &str) {
    let secs = START.lock().ok().and_then(|s| *s).map_or(0.0, |s| s.elapsed().as_secs_f64());
    let Ok(mut guard) = sink.lock() else { return };
    let Some(sink) = guard.as_mut() else { return };
    if text == sink.last {
        sink.repeats = sink.repeats.saturating_add(1);
        return;
    }
    let mut out = String::new();
    if sink.repeats > 0 {
        let _ = writeln!(out, "         (repeated {} more times)", sink.repeats);
    }
    let _ = writeln!(out, "{secs:8.3} {text}");
    text.clone_into(&mut sink.last);
    sink.repeats = 0;

    if sink.written >= MAX_BYTES {
        return;
    }
    if sink.written + out.len() >= MAX_BYTES {
        out = format!("(log full: {MAX_BYTES} bytes)\n");
    }
    sink.written += out.len();
    let _ = sink.file.write_all(out.as_bytes());
    let _ = sink.file.flush();
}

/// Writes events to the log; spans are ignored.
struct LogSubscriber;

impl Subscriber for LogSubscriber {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        if metadata.target() == GL_DEBUG_TARGET {
            gl_debug()
        } else {
            *metadata.level() <= Level::INFO
        }
    }

    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }

    fn record(&self, _: &Id, _: &Record<'_>) {}

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, event: &Event<'_>) {
        let meta = event.metadata();
        if meta.target() == GL_DEBUG_TARGET {
            let mut text = String::from("hudhook:");
            event.record(&mut Fields(&mut text));
            gl_line(&text);
        } else {
            let mut text = format!("{} {}:", meta.level(), meta.target());
            event.record(&mut Fields(&mut text));
            line(&text);
        }
    }

    fn enter(&self, _: &Id) {}

    fn exit(&self, _: &Id) {}
}

/// Appends an event's fields to a line.
struct Fields<'a>(&'a mut String);

impl Visit for Fields<'_> {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            let _ = write!(self.0, " {value:?}");
        } else {
            let _ = write!(self.0, " {}={value:?}", field.name());
        }
    }
}

/// `addr` as `module+offset`, followed by the first bytes there, e.g. to see where a hooked
/// function really is and whether something has already patched it.
#[must_use]
pub fn describe(addr: usize) -> String {
    use hudhook::windows::core::PCWSTR;
    use hudhook::windows::Win32::Foundation::HMODULE;
    use hudhook::windows::Win32::System::LibraryLoader::{
        GetModuleFileNameW, GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
        GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    };

    let mut module = HMODULE::default();
    let flags = GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
    // SAFETY: a lookup by address; nothing is dereferenced.
    let found = unsafe { GetModuleHandleExW(flags, PCWSTR(addr as *const u16), &raw mut module) }.is_ok();
    let mut text = if found {
        let mut buf = [0u16; 260];
        // SAFETY: `buf` lives for the call, and its length is passed with it.
        let len = unsafe { GetModuleFileNameW(module, &mut buf) } as usize;
        let path = String::from_utf16_lossy(buf.get(..len).unwrap_or_default());
        let name = path.rsplit(['\\', '/']).next().unwrap_or_default().to_owned();
        format!("{name}+{:#x}", addr.wrapping_sub(module.0.cast_unsigned()))
    } else {
        format!("{addr:#x} (in no module)")
    };
    if crate::mem::readable(addr, 16) {
        // SAFETY: just checked that the 16 bytes are readable.
        let bytes: [u8; 16] = unsafe { crate::mem::rd(addr) };
        let _ = write!(text, " [{}]", bytes.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" "));
    }
    text
}
