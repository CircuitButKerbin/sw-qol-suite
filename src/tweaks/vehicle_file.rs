//! Editor tool: load a vehicle from an `.xml` anywhere on disk, either as the workbench's
//! vehicle ("Load File") or into the selection tool, like its LOAD CONTENT button ("Import
//! File").
//!
//! The game's own load menu ends in one editor UI event, "a file was chosen" (`0x11`, handled in
//! `c_game_state_vehicle_editor`'s UI event handler, `FUN_1407fdf70`, vtable slot 20). The
//! handler asks the load menu which entry is selected (`FUN_1406252d0`), and loads that entry's
//! path from that entry's file store: into the vehicle (`FUN_1407d4ac0`), or into the selection
//! (`FUN_1407d51d0`) if the menu was opened by LOAD CONTENT. Then it does everything that
//! follows a load: the UI state, the "too large"/"missing mods" dialogs, the camera, the
//! selection's placement.
//!
//! So this tool doesn't load anything itself. It raises that event with the entry replaced:
//! a hook on `FUN_1406252d0` hands the handler an entry of our own, naming the picked file with
//! the file store that takes paths as they are. The event is raised from the editor's per-frame
//! update, on the game's thread, where the game raises its own UI events.
//!
//! The file picker runs on a thread of its own (it blocks until the user is done).

use std::ffi::CString;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

use hudhook::imgui::Ui;
use retour::GenericDetour;
use super::editor_overlay::current_editor;
use super::{file_dialog, EditorTool, Tweak, TweakConfig};
use crate::i18n::{mark, tr};
use crate::internals::editor::{self, file_entry};
use crate::internals::aob;
use crate::mem::{ok, rd, vfunc, wr, FnSlot};

/// `selected_entry(load_menu) -> entry*`
type SelectedEntryFn = extern "system" fn(usize) -> usize;
static SELECTED_ENTRY_FN: FnSlot<SelectedEntryFn> = FnSlot::new();
/// `on_ui_event(editor, a2, a3, a4, a5, event)`: the editor update's own arguments, and the event.
type UiEventFn = extern "system" fn(usize, usize, usize, usize, usize, u32);

/// The entry the load menu is to report as selected; 0 for its own. Only set for the length of
/// our call into the game, on the game's thread.
static ENTRY_OVERRIDE: AtomicUsize = AtomicUsize::new(0);
/// A file picker is open.
static PICKING: AtomicBool = AtomicBool::new(false);
/// The file picked, until the editor's next update takes it.
static REQUEST: Mutex<Option<Request>> = Mutex::new(None);
/// Why the last request wasn't carried out, for the tool to show.
static PROBLEM: Mutex<Option<&'static str>> = Mutex::new(None);

struct Request {
    /// The file, as the game's C runtime wants it: in the system's code page, `/` separated.
    path: CString,
    /// What to call the vehicle: the file's name without `.xml`.
    name: CString,
    /// Into the selection tool, not as the vehicle.
    import: bool,
}

extern "system" fn selected_entry_hook(menu: usize) -> usize {
    match ENTRY_OVERRIDE.load(Ordering::Acquire) {
        0 => SELECTED_ENTRY_FN.get()(menu),
        entry => entry,
    }
}

/// Whether the editor can take a file as its vehicle right now.
unsafe fn can_load(editor: usize) -> bool {
    // in the microcontroller editor, UI events go to it instead
    editor::mode(editor) != editor::MODE_MICROCONTROLLER
}

/// Whether the editor can take a file into the selection right now: what the game asks before
/// it opens the load menu for LOAD CONTENT.
unsafe fn can_import(editor: usize) -> bool {
    editor::mode(editor) == editor::MODE_SELECT
        && rd::<i32>(editor + editor::off::ED_SELECT_STATE) == editor::SELECT_STATE_SELECTING
}

/// An `mm_string` header naming `text`. The game only reads it (it copies the text).
unsafe fn write_string(at: usize, text: &CString) {
    let len = u32::try_from(text.as_bytes().len()).unwrap_or(0);
    wr::<usize>(at, text.as_ptr() as usize);
    wr::<u32>(at + 8, len);
    wr::<u32>(at + 0xc, len + 1);
}

/// Called from the editor's per-frame update hook (in `paint_copy.rs`, which owns it), before
/// the game's update: carries out a pending request.
///
/// # Safety
/// The arguments must be the ones the game called the editor's update with.
pub(crate) unsafe fn on_editor_update(editor: usize, a2: usize, a3: usize, a4: usize, a5: usize) {
    // try_lock: never wait in the game's update for the picker thread
    let Some(request) = REQUEST.try_lock().ok().and_then(|mut r| r.take()) else { return };
    if !ok(editor) {
        return;
    }
    let allowed = if request.import { can_import(editor) } else { can_load(editor) };
    if !allowed {
        // the editor moved on while the picker was open
        let problem = if request.import {
            mark("The selection tool has to be active, with nothing picked up.")
        } else {
            mark("Leave the microcontroller editor first.")
        };
        *PROBLEM.lock().unwrap_or_else(PoisonError::into_inner) = Some(problem);
        return;
    }

    // the entry the load menu "has selected": the handler reads these three fields of it
    let mut entry = [0u64; file_entry::SIZE / 8];
    let base = entry.as_mut_ptr() as usize;
    wr::<u32>(base + file_entry::STORE, editor::FILE_STORE_AS_IS);
    write_string(base + file_entry::NAME, &request.name);
    write_string(base + file_entry::PATH, &request.path);

    // what LOAD and LOAD CONTENT set before they open the load menu
    wr::<u8>(editor + editor::off::ED_LOAD_CONTENT, u8::from(request.import));

    ENTRY_OVERRIDE.store(base, Ordering::Release);
    let on_ui_event: UiEventFn = vfunc(editor, editor::off::ED_VT_UI_EVENT);
    on_ui_event(editor, a2, a3, a4, a5, editor::UI_EVENT_FILE_CHOSEN);
    ENTRY_OVERRIDE.store(0, Ordering::Release);
}

/// Shows the file picker (blocking) and leaves the chosen file as a request.
fn pick(import: bool, title: &str) {
    let filter = [("Vehicle (*.xml)", "*.xml"), ("All files (*.*)", "*.*")];
    let Some(wide) = file_dialog::pick(file_dialog::Kind::Open, title, &filter, None) else { return };
    let name = String::from_utf16_lossy(&wide);
    let name = Path::new(&name).file_stem().map_or_default(|s| s.to_string_lossy().into_owned());
    let name: Vec<u16> = name.encode_utf16().collect();
    match (file_dialog::to_code_page(&wide), file_dialog::to_code_page(&name)) {
        (Some(path), Some(name)) => {
            *REQUEST.lock().unwrap_or_else(PoisonError::into_inner) = Some(Request { path, name, import });
        },
        _ => {
            *PROBLEM.lock().unwrap_or_else(PoisonError::into_inner) =
                Some(mark("The game can't open that path: it has characters outside the system's code page."));
        },
    }
}

fn start_picking(import: bool, title: String) {
    if PICKING.swap(true, Ordering::AcqRel) {
        return;
    }
    *PROBLEM.lock().unwrap_or_else(PoisonError::into_inner) = None;
    let spawned = std::thread::Builder::new().name("swqols file picker".to_owned()).spawn(move || {
        pick(import, &title);
        PICKING.store(false, Ordering::Release);
    });
    if spawned.is_err() {
        PICKING.store(false, Ordering::Release);
    }
}

pub struct VehicleFileTweak {
    selected_entry: GenericDetour<SelectedEntryFn>,
}

impl TweakConfig for VehicleFileTweak {
    const CONFIG_ID: &'static str = "vehicle_file_tweak";
}

impl Tweak for VehicleFileTweak {
    fn new(builder: &mut super::TweakBuilder) -> anyhow::Result<Self>
    where
        Self: Sized,
    {
        builder.set_category(Some("Editor"));

        let addr = aob::LOAD_MENU_SELECTED_ENTRY.find(builder.region)?;
        // SAFETY: the pattern matches the entry of the load menu's selected-entry getter.
        let selected_entry = unsafe { SELECTED_ENTRY_FN.hook(addr, selected_entry_hook)? };

        Ok(Self { selected_entry })
    }

    fn uninit(&mut self) -> anyhow::Result<()> {
        *REQUEST.lock().unwrap_or_else(PoisonError::into_inner) = None;
        ENTRY_OVERRIDE.store(0, Ordering::Release);
        // SAFETY: the detour is ours; nothing else patches this function.
        unsafe { self.selected_entry.disable()? };
        Ok(())
    }

    fn render_tool(&mut self, ui: &Ui, tool: EditorTool) -> anyhow::Result<()> {
        if tool != EditorTool::VehicleFile {
            return Ok(());
        }
        let editor = current_editor();
        let picking = PICKING.load(Ordering::Acquire);
        // SAFETY: `current_editor` only gives a live editor.
        let (load, import) = editor.map_or((false, false), |e| unsafe { (can_load(e), can_import(e)) });

        ui.disabled(picking || !load, || {
            if ui.button(tr("Load File")) {
                start_picking(false, tr("Load vehicle").to_owned());
            }
        });
        if ui.is_item_hovered_with_flags(hudhook::imgui::ItemHoveredFlags::ALLOW_WHEN_DISABLED) {
            ui.tooltip_text(tr("Loads a vehicle .xml from anywhere on disk into the workbench."));
        }
        ui.same_line();
        ui.disabled(picking || !import, || {
            if ui.button(tr("Import File")) {
                start_picking(true, tr("Import vehicle").to_owned());
            }
        });
        if ui.is_item_hovered_with_flags(hudhook::imgui::ItemHoveredFlags::ALLOW_WHEN_DISABLED) {
            ui.tooltip_text(tr("Loads a vehicle .xml from anywhere on disk into the selection tool."));
        }

        if editor.is_none() {
            ui.text_disabled(tr("Open a workbench to use these."));
        } else if picking {
            ui.text_disabled(tr("Choose a file in the window that opened..."));
        } else if let Some(problem) = *PROBLEM.lock().unwrap_or_else(PoisonError::into_inner) {
            ui.text_colored([1.0, 0.6, 0.2, 1.0], tr(problem));
        }
        Ok(())
    }
}
