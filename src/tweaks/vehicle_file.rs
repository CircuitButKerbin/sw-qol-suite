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
//!
//! "Recentre" moves the vehicle so its parts sit around the middle of the voxel grid (which
//! runs from -256 to 255 on each axis): it has the game write the vehicle as it saves it
//! ([`vehicle_xml`]), moves every voxel position in that text, and loads the result the same
//! way, from a file in the temp folder.

use std::ffi::CString;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

use hudhook::imgui::Ui;
use super::editor_overlay::current_editor;
use super::{file_dialog, EditorTool, Tweak, TweakConfig};
use crate::i18n::{mark, tr};
use crate::internals::editor::{self, file_entry};
use crate::internals::{aob, mm_string, vehicle_xml};
use crate::mem::{ok, rd, vfunc, wr, FnSlot};

/// `selected_entry(load_menu) -> entry*`
type SelectedEntryFn = extern "system" fn(usize) -> usize;
static SELECTED_ENTRY_FN: FnSlot<SelectedEntryFn> = FnSlot::new();
/// `on_ui_event(editor, a2, a3, a4, a5, event)`: the editor update's own arguments, and the event.
type UiEventFn = extern "system" fn(usize, usize, usize, usize, usize, u32);

/// The vehicle-to-XML writer: `(vehicle, scene_a, scene_b, &text)`.
type ToXmlFn = extern "system" fn(usize, usize, usize, usize);
static TO_XML_FN: FnSlot<ToXmlFn> = FnSlot::new();
/// The game's `free` for the text's buffer.
type FreeFn = extern "system" fn(usize);
static FREE_FN: FnSlot<FreeFn> = FnSlot::new();
/// "Recentre" was pressed, until the editor's next update carries it out.
static RECENTRE: AtomicBool = AtomicBool::new(false);
/// What the last recentre did, for the tool to show.
static RECENTRED: Mutex<Option<String>> = Mutex::new(None);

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
    if !ok(editor) {
        return;
    }
    if RECENTRE.swap(false, Ordering::AcqRel) {
        if !can_load(editor) {
            set_problem(mark("Leave the microcontroller editor first."));
            return;
        }
        // SAFETY: on the game's thread, in the editor's update (our contract).
        match unsafe { recentre(editor) } {
            Ok(Some(request)) => unsafe { load(editor, a2, a3, a4, a5, &request) },
            Ok(None) => {},
            Err(problem) => set_problem(problem),
        }
        return;
    }
    // try_lock: never wait in the game's update for the picker thread
    let Some(request) = REQUEST.try_lock().ok().and_then(|mut r| r.take()) else { return };
    let allowed = if request.import { can_import(editor) } else { can_load(editor) };
    if !allowed {
        // the editor moved on while the picker was open
        let problem = if request.import {
            mark("The selection tool has to be active, with nothing picked up.")
        } else {
            mark("Leave the microcontroller editor first.")
        };
        set_problem(problem);
        return;
    }
    // SAFETY: our contract.
    unsafe { load(editor, a2, a3, a4, a5, &request) };
}

fn set_problem(problem: &'static str) {
    *PROBLEM.lock().unwrap_or_else(PoisonError::into_inner) = Some(problem);
}

/// Raises the editor's "file chosen" event for `request`'s file.
///
/// # Safety
/// As [`on_editor_update`].
unsafe fn load(editor: usize, a2: usize, a3: usize, a4: usize, a5: usize, request: &Request) {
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

/// Longest vehicle name read.
const MAX_NAME: u32 = 256;

/// The editor's vehicle as the game writes it to a file.
///
/// # Safety
/// `editor` must be a live editor, on the game's thread.
unsafe fn vehicle_xml_of(editor: usize) -> Option<(String, String)> {
    use vehicle_xml::off;
    let vehicle: usize = rd(editor + editor::off::ED_VEHICLE);
    let scene: usize = rd(editor + editor::off::ED_SCENE);
    if !ok(vehicle) || !ok(scene) {
        return None;
    }
    let (Some(to_xml), Some(free)) = (TO_XML_FN.try_get(), FREE_FN.try_get()) else { return None };
    // the game's growable string, empty
    let mut text = [0u64; off::TEXT_LEN / 8];
    let at = text.as_mut_ptr() as usize;
    to_xml(vehicle, scene + off::SCENE_WRITE_A, scene + off::SCENE_WRITE_B, at);
    let data: usize = rd(at + off::TEXT_DATA);
    let size: u32 = rd(at + off::TEXT_SIZE);
    let xml = (ok(data) && size > 0)
        .then(|| String::from_utf8_lossy(std::slice::from_raw_parts(data as *const u8, size as usize)).into_owned());
    if data != 0 {
        free(data);
    }
    let name = mm_string::read(vehicle + off::VEHICLE_NAME, MAX_NAME).filter(|n| !n.is_empty());
    Some((xml?, name.unwrap_or_else(|| "vehicle".to_owned())))
}

/// Writes the editor's vehicle, moved to the middle of the grid, to a temp file; the request
/// that loads it, or `None` when there is nothing to move.
///
/// # Safety
/// As [`vehicle_xml_of`].
unsafe fn recentre(editor: usize) -> Result<Option<Request>, &'static str> {
    let Some((xml, name)) = vehicle_xml_of(editor) else {
        return Err(mark("Couldn't get the vehicle from the game."));
    };
    let Some((lo, hi)) = vehicle_xml::bounds(&xml) else {
        return Err(mark("The vehicle has no parts."));
    };
    let by = vehicle_xml::recentre_by(lo, hi);
    let report = |text: String| *RECENTRED.lock().unwrap_or_else(PoisonError::into_inner) = Some(text);
    if by == [0, 0, 0] {
        report(tr("Already centred.").to_owned());
        return Ok(None);
    }
    let dir = std::env::temp_dir().join("swqols");
    let file = dir.join("recentre.xml");
    if std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&file, vehicle_xml::shift(&xml, by))).is_err() {
        return Err(mark("Couldn't write the moved vehicle to the temp folder."));
    }
    let wide: Vec<u16> = file.to_string_lossy().encode_utf16().collect();
    let name16: Vec<u16> = name.encode_utf16().collect();
    let (Some(path), Some(name)) = (file_dialog::to_code_page(&wide), file_dialog::to_code_page(&name16)) else {
        return Err(mark("The game can't open that path: it has characters outside the system's code page."));
    };
    report(format!("{} {}, {}, {}", tr("Moved by"), by[0], by[1], by[2]));
    Ok(Some(Request { path, name, import: false }))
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
    let spawned = crate::unload::spawn("swqols file picker", move || {
        pick(import, &title);
        PICKING.store(false, Ordering::Release);
    });
    if spawned.is_err() {
        PICKING.store(false, Ordering::Release);
    }
}

pub struct VehicleFileTweak {
    selected_entry: crate::mem::Hook<SelectedEntryFn>,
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

        let to_xml = aob::VEHICLE_TO_XML.find(builder.region)?;
        let free = aob::GAME_ALIGNED_FREE.find(builder.region)?;
        // SAFETY: the patterns match the entries of the writer `(ptr, ptr, ptr, ptr)` and of the
        // game's aligned `free(ptr)`.
        unsafe {
            TO_XML_FN.set(to_xml);
            FREE_FN.set(free);
        }

        let addr = aob::LOAD_MENU_SELECTED_ENTRY.find(builder.region)?;
        // SAFETY: the pattern matches the entry of the load menu's selected-entry getter.
        let selected_entry = unsafe { SELECTED_ENTRY_FN.hook(addr, selected_entry_hook)? };

        Ok(Self { selected_entry })
    }

    fn uninit(&mut self) -> anyhow::Result<()> {
        *REQUEST.lock().unwrap_or_else(PoisonError::into_inner) = None;
        RECENTRE.store(false, Ordering::Release);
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
        ui.same_line();
        ui.disabled(picking || !load, || {
            if ui.button(tr("Recentre")) {
                *PROBLEM.lock().unwrap_or_else(PoisonError::into_inner) = None;
                RECENTRE.store(true, Ordering::Release);
            }
        });
        if ui.is_item_hovered_with_flags(hudhook::imgui::ItemHoveredFlags::ALLOW_WHEN_DISABLED) {
            ui.tooltip_text(tr(
                "Moves the vehicle so its parts sit around the middle of the voxel grid (-256 to 255 on\n\
                 each axis), making room to build on every side. Reloads the vehicle the way Load File does.",
            ));
        }
        super::vehicle_properties::button(ui);

        if editor.is_none() {
            ui.text_disabled(tr("Open a workbench to use these."));
        } else if picking {
            ui.text_disabled(tr("Choose a file in the window that opened..."));
        } else if let Some(problem) = *PROBLEM.lock().unwrap_or_else(PoisonError::into_inner) {
            ui.text_colored([1.0, 0.6, 0.2, 1.0], tr(problem));
        } else if let Some(done) = RECENTRED.lock().unwrap_or_else(PoisonError::into_inner).as_deref() {
            ui.text_disabled(done);
        }
        Ok(())
    }
}
