//! Floating window showing the properties of the component selected in the vehicle editor.
//!
//! A less invasive replacement for the SWRIPE property editor (which this suite used to carry): no
//! hardware breakpoints or exception handlers, only memory reads on the render thread.
//!
//! When a component is selected, `c_game_state_vehicle_editor` stores it at `+0x1550`
//! (`FUN_14080bb30`), then rebuilds its property panel at `+0x8f0`: `+0` = the component,
//! `+8` = ring of `c_ui_properties_element_*` widgets, filled by the component's virtual
//! slot 67 (`+0x218`). Every widget is bound straight to a field of the component: `+0x68`
//! points at the value, `+0x70` is the (localised) label. We read that list and show our own
//! editors for the same fields. Widget types are told apart by their RTTI class names.
//!
//! Every frame the editor calls `FUN_1408cacf0(panel)`, which runs each widget's "apply"
//! (slot 37, `+0x128`): it writes the widget's own UI state into the field. A value we write
//! would be overwritten one frame later (and the game slider can't hold out-of-range values),
//! so that loop is detoured: it still calls every apply, but for fields we set ("pins") it
//! puts our value back, until the game's own widget is moved (its apply output changes).
//! See `private/docs/component-properties.typ` (not public).
//!
//! Copy and Paste: Copy keeps every field of the selected component's widgets; Paste writes them
//! into another component of the same class, widget by widget (same position in the panel, same
//! widget class), through the same pins as an edit in the window.

use crate::i18n::{mark, tr, tr1, trf};
use crate::keybinds::{self, Chord, Keybind};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use hudhook::imgui::{Condition, Drag, MouseButton, SliderFlags, StyleColor, TreeNodeFlags, Ui, WindowHoveredFlags};
use crate::internals::aob;

use super::editor_overlay::current_editor;
use super::{Defaults, Tweak, TweakConfig, OVERLAY_WANTS_INPUT, EditSection};
use crate::internals::properties::{classify, fields, flag_mask, off, value_addr, Field, Kind};
use crate::internals::ring::Ring;
use crate::internals::rtti::{self, demangle, rtti_name};
use crate::internals::vehicle::{self, radar, rocket};
use crate::internals::{editor, mm_string};
use crate::mem::{ok, rd, read_bits, vfunc, write_bits, FnSlot};

const SHOW_DEFAULTS: Defaults<bool> = Defaults::new(true, false);
const UNLIMITED_DEFAULTS: Defaults<bool> = Defaults::new(true, false);

static SHOW: AtomicBool = AtomicBool::new(SHOW_DEFAULTS.default);
static UNLIMITED: AtomicBool = AtomicBool::new(UNLIMITED_DEFAULTS.default);

const KEY_GROUP: &str = mark("Component Properties");
/// Unbound by default: the workbench has Ctrl+C/Ctrl+V of its own.
static COPY_KEY: Keybind = Keybind::press("component_properties_copy", KEY_GROUP, mark("Copy Properties"), Chord::NONE);
static PASTE_KEY: Keybind = Keybind::press("component_properties_paste", KEY_GROUP, mark("Paste Properties"), Chord::NONE);

/// Value outside the game's range/list, but one we know about.
const WARN_YELLOW: [f32; 4] = [1.0, 0.85, 0.2, 1.0];
/// Value outside every list we know (game's and reference tables).
const BAD_RED: [f32; 4] = [1.0, 0.35, 0.3, 1.0];

/// Hard limit on how many widgets we look at (the biggest panels have ~20).
const MAX_ELEMENTS: u32 = 256;
const MAX_STRING: u32 = 4096;
const MAX_OPTIONS: u32 = 256;

/// The game's `mm_string` at `addr`, if it looks sane.
unsafe fn read_string(addr: usize) -> Option<String> {
    mm_string::read(addr, MAX_STRING)
}

/// Re-format a number record's text from its float, the way `slider_display_f32` does, so the
/// text the game keeps (and saves) matches the value we pinned.
unsafe fn sync_record_text(value_ptr: usize) {
    if let Some(format) = FORMAT_F32_FN.try_get() {
        let v: f32 = rd(value_ptr);
        format(value_ptr - off::RECORD_VALUE, v, c"%g".as_ptr());
    }
}

/// A field we hold at `value` while the game widget's apply keeps producing `ui`.
/// Only the bits in `mask` are compared/restored (flags share one field between widgets).
struct Pin {
    size: usize,
    mask: u128,
    value: u128,
    ui: u128,
}

#[derive(Default)]
struct State {
    /// vtable -> (class name, kind)
    classes: HashMap<usize, (String, Kind)>,
    /// (widget, field) -> pin
    pins: HashMap<(usize, usize), Pin>,
    /// widgets whose apply has run at least once (so the first run can be checked)
    seen: HashSet<usize>,
    /// component the panel was built for when we last looked
    panel_comp: usize,
    /// component our window was last drawn for
    shown_comp: usize,
    /// the slider being typed into, if any
    entry: Option<Entry>,
    /// what Copy took
    clipboard: Option<Copied>,
    /// the outcome of the last Copy/Paste, and the component it was for
    status: Option<(usize, String)>,
}

/// A component's settings, as Copy took them.
#[derive(Clone)]
struct Copied {
    /// class of the component (only pasted into the same class)
    class: String,
    /// what the window called it
    title: String,
    elements: Vec<CopiedElement>,
}

/// One widget's fields.
#[derive(Clone)]
struct CopiedElement {
    /// position in the panel
    index: usize,
    /// widget class, to check the panel at `index` still has the same widget
    class: String,
    /// `(size, mask, bits)` of each of `fields(..)`, in order
    values: Vec<(usize, u128, u128)>,
}

/// A slider turned into a text field (Ctrl+click or double-click). `ImGui` has this built in,
/// but its field only takes digits, signs, `.` and `e`, so `inf` can't be typed there.
struct Entry {
    /// (widget, field) of the slider
    key: (usize, usize),
    text: String,
    /// `text` when the entry opened: leaving the field with it unchanged writes nothing
    initial: String,
    /// frame the entry was opened in, and the one it was last drawn in
    opened: i32,
    drawn: i32,
    /// the field has had the keyboard
    focused: bool,
}

/// Frames an entry waits for the keyboard before it gives up (the focus request takes one or two).
const ENTRY_FOCUS_FRAMES: i32 = 5;

/// A typed number: what `f32` parses, which includes `inf`, `-inf` and `infinity` in any case.
/// A decimal comma is taken as a point. NaN is refused.
fn parse_number(text: &str) -> Option<f32> {
    text.trim().replace(',', ".").parse::<f32>().ok().filter(|v| !v.is_nan())
}

/// The text an entry starts with: `shown` to three more decimals than the slider's `printf`
/// format shows, without trailing zeros (so 34.999996 on a `%.0f` slider starts as `35`).
fn entry_text(shown: f32, format: &str) -> String {
    if !shown.is_finite() {
        return shown.to_string();
    }
    let decimals = format
        .split_once("%.")
        .and_then(|(_, rest)| rest.chars().next()?.to_digit(10))
        .map_or(3, |d| d as usize);
    let text = format!("{shown:.*}", decimals + 3);
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// A slider that shows a percentage of a stored fraction (`"%.0f%%"`, display 1..100, scale
/// 0.01) as the fraction itself: `[min, max, step, scale]` in the stored units, and a format
/// with two more decimals and no `%`. `None` for any other slider, or with the preference off.
fn as_decimal(range: [f32; 4], format: &str) -> Option<([f32; 4], String)> {
    let [min, max, step, scale] = range;
    // a percentage slider stores a fraction: scale 0.01 (a scale of 1 shows what is stored already)
    if !super::PERCENT_AS_DECIMAL.load(Ordering::Acquire) || !format.contains("%%") || scale <= 0.0 || scale >= 1.0 || scale.is_nan() {
        return None;
    }
    let decimals = format
        .split_once("%.")
        .and_then(|(_, rest)| rest.chars().next()?.to_digit(10))
        .map_or(0, |d| d as usize);
    // the scale is a power of ten for every percentage slider, so this is the digits it moves
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let extra = (-scale.abs().log10()).round().clamp(0.0, 6.0) as usize;
    Some(([min * scale, max * scale, step * scale, 1.0], format!("%.{}f", decimals + extra)))
}

/// Draws the text field of an open entry where its slider would be. Returns the number to store
/// if one was accepted (Enter, or leaving the field after changing it; Escape puts the text
/// back), and whether the entry is over.
fn number_entry(ui: &Ui, label: &str, entry: &mut Entry) -> (Option<f32>, bool) {
    let frame = ui.frame_count();
    if entry.drawn == entry.opened {
        ui.set_keyboard_focus_here();
    }
    entry.drawn = frame;
    // same visible label as the slider, but its own id: the slider's is still the active item
    let entered = ui
        .input_text(format!("{label}##swqols_entry"), &mut entry.text)
        .enter_returns_true(true)
        .auto_select_all(true)
        .build();
    entry.focused |= ui.is_item_active();
    let left = ui.is_item_deactivated();
    let gave_up = !entry.focused && frame.wrapping_sub(entry.opened) > ENTRY_FOCUS_FRAMES;
    let accepted = entered || (left && entry.text != entry.initial);
    (accepted.then(|| parse_number(&entry.text)).flatten(), entered || left || gave_up)
}

impl State {
    fn class_of(&mut self, object: usize) -> Option<(String, Kind)> {
        let vtable: usize = unsafe { rd(object) };
        if let Some(c) = self.classes.get(&vtable) {
            return Some(c.clone());
        }
        let name = demangle(&unsafe { rtti_name(object) }?);
        let entry = (name.clone(), classify(&name));
        self.classes.insert(vtable, entry.clone());
        Some(entry)
    }
}

/// Only touched on the game's main thread (editor update and our render both run there).
static STATE: Mutex<Option<State>> = Mutex::new(None);

fn with_state<R>(f: impl FnOnce(&mut State) -> R) -> R {
    let mut guard = STATE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    f(guard.get_or_insert_with(State::default))
}

fn class_of(object: usize) -> Option<(String, Kind)> {
    with_state(|st| st.class_of(object))
}

/// Write a field from our window and keep it there (see the module docs).
unsafe fn set_value(el: usize, ptr: usize, size: usize, mask: u128, bits: u128) {
    with_state(|st| {
        // the apply output is what the field holds right now, unless we already pinned it
        let ui = st.pins.get(&(el, ptr)).filter(|p| p.size == size).map_or_else(|| read_bits(ptr, size), |p| p.ui);
        st.pins.insert((el, ptr), Pin { size, mask, value: bits, ui });
    });
    write_bits(ptr, size, mask, bits);
}

/// `FUN_14017c240(mm_string*, f32, fmt)`: formats a float into a game string (game allocator).
type FormatF32Fn = unsafe extern "system" fn(usize, f32, *const std::ffi::c_char);
static FORMAT_F32_FN: FnSlot<FormatF32Fn> = FnSlot::new();

type PanelUpdateFn = extern "system" fn(usize, usize, usize, usize);
type ApplyFn = extern "system" fn(usize, usize, usize, usize);
static PANEL_UPDATE_FN: FnSlot<PanelUpdateFn> = FnSlot::new();

/// Replaces `FUN_1408cacf0(panel, a2, a3, a4)`: `for el in panel.ring { el->apply(a2, a3, a4) }`.
extern "system" fn panel_update_hook(panel: usize, a2: usize, a3: usize, a4: usize) {
    unsafe {
        let original = PANEL_UPDATE_FN.get();
        if current_editor().is_none_or(|e| e + editor::off::ED_PANEL != panel) {
            return original(panel, a2, a3, a4);
        }
        let Ok(mut guard) = STATE.try_lock() else { return original(panel, a2, a3, a4) };
        let st = guard.get_or_insert_with(State::default);

        let comp: usize = rd(panel);
        if comp != st.panel_comp {
            st.pins.clear();
            st.seen.clear();
            st.panel_comp = comp;
        }
        let preserve = UNLIMITED.load(Ordering::Relaxed);

        let ring = panel + editor::off::PANEL_ELEMENTS;
        let count = Ring::at(ring).map_or(0, |r| r.len());
        for i in 0..count {
            // re-read every time, like the game does: an apply may change the panel
            let Some(elements) = Ring::at(ring).filter(|r| i < r.len()) else { break };
            let el = elements.ptr(i);
            let apply: ApplyFn = vfunc(el, off::EL_APPLY);

            let kind = st.class_of(el).map_or(Kind::Unknown, |(_, k)| k);
            let fields = fields(el, kind);
            if fields.is_empty() {
                apply(el, a2, a3, a4);
                continue;
            }

            let before: Vec<u128> = fields.iter().map(|f| read_bits(f.ptr, f.size) & f.mask).collect();
            apply(el, a2, a3, a4);
            let first = st.seen.insert(el);

            for (f, before) in fields.iter().zip(before) {
                let after = read_bits(f.ptr, f.size) & f.mask;
                let key = (el, f.ptr);
                let restore = if first {
                    // First apply after the panel was built: if the widget can't represent the
                    // stored value (out of range / off-step), keep the stored one.
                    let keep = preserve && after != before;
                    if keep {
                        st.pins.insert(key, Pin { size: f.size, mask: f.mask, value: before, ui: after });
                    }
                    keep.then_some(before)
                } else {
                    match st.pins.get(&key) {
                        Some(pin) if pin.size == f.size && pin.mask == f.mask && after == pin.ui & f.mask => Some(pin.value),
                        Some(_) => {
                            // the game's widget was changed by the user: it wins
                            st.pins.remove(&key);
                            None
                        },
                        None => None,
                    }
                };
                if let Some(value) = restore {
                    write_bits(f.ptr, f.size, f.mask, value);
                    if f.record {
                        sync_record_text(f.ptr);
                    }
                }
            }
        }
    }
}

pub struct ComponentPropertiesTweak {
    panel_detour: crate::mem::Hook<PanelUpdateFn>,
}

impl TweakConfig for ComponentPropertiesTweak {
    const CONFIG_ID: &'static str = "component_properties_tweak";
}

impl Tweak for ComponentPropertiesTweak {
    fn new(builder: &mut super::TweakBuilder) -> anyhow::Result<Self>
    where
        Self: Sized,
    {
        builder.set_category(Some("Editor"));
        rtti::set_image(builder.region.start_address, builder.region.start_address + builder.region.size);

        builder
            .toggle("Component Properties Window", SHOW_DEFAULTS)
            .section(EditSection::Properties)
            .tooltip(
                "Floating window listing the selected component's properties.",
            )
            .config_key("show_component_properties")
            .on_value_changed(|v| SHOW.store(v, Ordering::Release))
            .build()?;

        builder
            .toggle("Allow Illegal XML Properties", UNLIMITED_DEFAULTS)
            .section(EditSection::Properties)
            .tooltip(
                "Allow the property window to set values outside of the default limits.\n\
                This prevents the editor from clamping the value.\n\
                Be aware some degenerate values may cause crashes\n\
                "
            )
            .config_key("component_properties_unlimited")
            .on_value_changed(|v| UNLIMITED.store(v, Ordering::Release))
            .build()?;

        // FUN_1408cacf0: per-frame "apply every property widget" loop
        let addr = aob::PROPERTY_PANEL_UPDATE.find(builder.region)?;
        // SAFETY: the pattern matches the entry of the property panel's update.
        let panel_detour = unsafe { PANEL_UPDATE_FN.hook(addr, panel_update_hook)? };

        // FUN_14017c240(mm_string*, f32, fmt): sprintf a float into a game string. Optional: without
        // it, pinned number records keep the widget's text.
        match aob::FORMAT_F32.find(builder.region) {
            // SAFETY: the pattern matches the entry of the float formatter.
            Ok(addr) => unsafe { FORMAT_F32_FN.set(addr) },
            Err(e) => hudhook::tracing::warn!("component properties: {e}; number texts won't be resynced"),
        }

        keybinds::register(&[&COPY_KEY, &PASTE_KEY]);

        Ok(Self { panel_detour })
    }

    fn constant_render(&mut self, ui: &Ui) -> anyhow::Result<()> {
        let mut wants_input = false;
        if SHOW.load(Ordering::Acquire) {
            // SAFETY: `current_editor` only gives a live editor.
            if let Some(editor) = current_editor().filter(|&e| unsafe { !super::editor_overlay::hidden_by_menu(e) }) {
                unsafe { wants_input = Self::window(ui, editor) };
            }
        }
        OVERLAY_WANTS_INPUT.store(wants_input, Ordering::Release);
        Ok(())
    }

    fn uninit(&mut self) -> anyhow::Result<()> {
        unsafe { self.panel_detour.disable()? };
        OVERLAY_WANTS_INPUT.store(false, Ordering::Release);
        with_state(|st| {
            st.pins.clear();
            st.seen.clear();
            st.entry = None;
            st.status = None;
        });
        Ok(())
    }
}

impl ComponentPropertiesTweak {
    /// Draws the window. Returns whether it's using the mouse/keyboard.
    unsafe fn window(ui: &Ui, editor: usize) -> bool {
        let selected: usize = rd(editor + editor::off::ED_SELECTED);
        let panel = editor + editor::off::ED_PANEL;
        // only trust the panel when it was built for the current selection
        if !ok(selected) || rd::<usize>(panel) != selected {
            return false;
        }
        let Some((comp_class, _)) = class_of(selected) else { return false };
        let Some(ring) = Ring::at(panel + editor::off::PANEL_ELEMENTS).filter(|r| r.len() <= MAX_ELEMENTS) else {
            return false;
        };
        let elements: Vec<usize> = ring.ptrs().filter(|&e| ok(e)).collect();
        // an entry open for another component's slider must not be written to this one
        with_state(|st| {
            if std::mem::replace(&mut st.shown_comp, selected) != selected {
                st.entry = None;
            }
        });

        let title = component_title(selected, &comp_class);
        let size = ui.io().display_size;
        // A collapsed window doesn't run the closure below. The pointer can still be on its
        // title bar (to expand or drag it), and that click must not reach the game, where it
        // would deselect the component and close this window.
        let mut wants_input = ui.io().want_capture_mouse;

        ui.window(format!("{}###swqols_component_properties", tr1("Component: {}", &title)))
            .position([size[0] - 380.0, 140.0], Condition::FirstUseEver)
            .size([360.0, 0.0], Condition::FirstUseEver)
            .bg_alpha(0.85)
            .build(|| {
                if elements.is_empty() {
                    ui.text_disabled(tr("No properties."));
                } else {
                    Self::copy_paste(ui, selected, &comp_class, &title, &elements);
                    ui.separator();
                }
                for (i, &el) in elements.iter().enumerate() {
                    let _id = ui.push_id_usize(i);
                    Self::element(ui, el, selected);
                }
                if comp_class == rocket::CLASS {
                    Self::rocket_summary(ui, editor, selected);
                }
                if comp_class == radar::CLASS {
                    Self::radar_summary(ui, selected);
                }
                ui.separator();
                Self::debug_info(ui, selected, &comp_class, &elements);
                wants_input = ui.is_window_hovered_with_flags(WindowHoveredFlags::ROOT_AND_CHILD_WINDOWS)
                    || ui.is_any_item_active();
            });
        wants_input
    }

    /// Takes the fields of every widget in `elements` (the selected component's panel).
    unsafe fn copy(comp_class: &str, title: &str, elements: &[usize]) -> Copied {
        let mut copied = vec![];
        for (index, &el) in elements.iter().enumerate() {
            let Some((class, kind)) = class_of(el) else { continue };
            let values: Vec<_> = fields(el, kind).iter().map(|f| (f.size, f.mask, read_bits(f.ptr, f.size) & f.mask)).collect();
            if !values.is_empty() {
                copied.push(CopiedElement { index, class, values });
            }
        }
        Copied { class: comp_class.to_owned(), title: title.to_owned(), elements: copied }
    }

    /// Writes `copied` into the widgets of `elements` (a panel of the same component class).
    /// Returns how many widgets took their values and how many were skipped (not in this panel,
    /// or a different widget there).
    unsafe fn paste(copied: &Copied, elements: &[usize]) -> (usize, usize) {
        let unlimited = UNLIMITED.load(Ordering::Acquire);
        let (mut applied, mut skipped) = (0, 0);
        for ce in &copied.elements {
            let Some(&el) = elements.get(ce.index) else {
                skipped += 1;
                continue;
            };
            let Some((class, kind)) = class_of(el).filter(|(class, _)| *class == ce.class) else {
                skipped += 1;
                continue;
            };
            let fields = fields(el, kind);
            let same = fields.len() == ce.values.len()
                && fields.iter().zip(&ce.values).all(|(f, &(size, mask, _))| f.size == size && f.mask == mask);
            if !same {
                hudhook::tracing::debug!("component properties: paste skips {class} at {}", ce.index);
                skipped += 1;
                continue;
            }
            for (i, (f, &(_, _, bits))) in fields.iter().zip(&ce.values).enumerate() {
                let bits = if unlimited { bits } else { Self::clamp_to_widget(el, kind, i, f, bits) };
                set_value(el, f.ptr, f.size, f.mask, bits);
                if f.record {
                    sync_record_text(f.ptr);
                }
            }
            applied += 1;
        }
        (applied, skipped)
    }

    /// A pasted float kept within the range its slider allows, like the window's own sliders
    /// do while Allow Illegal XML Properties is off. Other fields are left as they are.
    unsafe fn clamp_to_widget(el: usize, kind: Kind, field: usize, f: &Field, bits: u128) -> u128 {
        let range = match (kind, field) {
            (Kind::Slider { .. }, 0) => [rd(el + off::SLIDER_MIN), rd(el + off::SLIDER_MAX), 0.0, rd(el + off::SLIDER_SCALE)],
            (Kind::Hue, 0) => [rd(el + off::HUE_MIN), rd(el + off::HUE_MAX), 0.0, rd(el + off::HUE_SCALE)],
            (Kind::Radar, 0) => Self::widget_range(rd(el + off::RADAR_X_SLIDER)),
            (Kind::Radar, 1) => Self::widget_range(rd(el + off::RADAR_Y_SLIDER)),
            _ => return bits,
        };
        let [min, max, _, scale]: [f32; 4] = range;
        let scale = if scale == 0.0 || !scale.is_finite() { 1.0 } else { scale };
        #[allow(clippy::cast_possible_truncation)] // a 4 byte field
        let value = f32::from_bits(bits as u32);
        if f.size != 4 || value.is_nan() || !(min.is_finite() && max.is_finite()) {
            return bits;
        }
        let shown = (value / scale).clamp(min.min(max), max.max(min));
        u128::from((shown * scale).to_bits())
    }

    /// The Copy and Paste buttons (and their keys), and what the last of them did.
    unsafe fn copy_paste(ui: &Ui, selected: usize, comp_class: &str, title: &str, elements: &[usize]) {
        let clipboard = with_state(|st| st.clipboard.clone());
        let matching = clipboard.as_ref().filter(|c| c.class == comp_class);

        let copy = ui.small_button(tr("Copy")) || COPY_KEY.pressed(ui);
        if ui.is_item_hovered() {
            ui.tooltip_text(tr1("({})", COPY_KEY.display()));
        }
        ui.same_line();
        let mut paste = PASTE_KEY.pressed(ui);
        ui.disabled(matching.is_none(), || paste |= ui.small_button(tr("Paste")));
        if ui.is_item_hovered_with_flags(hudhook::imgui::ItemHoveredFlags::ALLOW_WHEN_DISABLED) {
            let tip = match (&clipboard, matching) {
                (None, _) => tr("Nothing copied yet.").to_owned(),
                (Some(c), None) => tr1("Copied from {}: only pastes into a component of the same type.", &c.title),
                (Some(c), Some(_)) => tr1("Paste the settings copied from {}.", &c.title),
            };
            ui.tooltip_text(format!("{tip} ({})", PASTE_KEY.display()));
        }

        let mut status = None;
        if copy {
            let copied = Self::copy(comp_class, title, elements);
            status = Some(tr1("Copied {} settings.", copied.elements.len()));
            with_state(|st| st.clipboard = Some(copied));
        } else if paste {
            status = Some(match (&clipboard, matching) {
                (None, _) => tr("Nothing copied yet.").to_owned(),
                (Some(c), None) => tr1("Copied from {}: only pastes into a component of the same type.", &c.title),
                (Some(_), Some(c)) => match Self::paste(c, elements) {
                    (applied, 0) => tr1("Pasted {} settings.", applied),
                    (applied, skipped) => trf("Pasted {} settings; {} didn't match this component.", &[&applied, &skipped]),
                },
            });
        }
        let shown = with_state(|st| {
            if let Some(status) = status {
                st.status = Some((selected, status));
            }
            st.status.as_ref().filter(|(comp, _)| *comp == selected).map(|(_, text)| text.clone())
        });
        if let Some(text) = shown {
            ui.same_line();
            ui.text_disabled(text);
        }
    }

    /// Dimmed, collapsed section with the component's and each widget's internals.
    unsafe fn debug_info(ui: &Ui, component: usize, comp_class: &str, elements: &[usize]) {
        let dim = ui.style_color(StyleColor::TextDisabled);
        let _text = ui.push_style_color(StyleColor::Text, dim);
        if !ui.collapsing_header(format!("{}###swqols_props_debug", tr("Debug")), TreeNodeFlags::empty()) {
            return;
        }
        let def: usize = rd(component + vehicle::off::COMP_DEF);
        let pos: [i32; 3] = rd(component + vehicle::off::COMP_POS);
        ui.text(format!("{comp_class} @ {component:#x}"));
        ui.text(format!("voxel {pos:?}"));
        if ok(def) {
            ui.text(format!("definition @ {def:#x}  \"{}\"", read_string(def + vehicle::off::DEF_NAME).unwrap_or_default()));
        }
        ui.text(format!("custom name \"{}\"", vehicle::custom_name(component, MAX_STRING).unwrap_or_default()));
        ui.spacing();
        for (i, &el) in elements.iter().enumerate() {
            let Some((class, kind)) = class_of(el) else {
                ui.text(format!("{i:2} ? @ {el:#x}"));
                continue;
            };
            let short = class.trim_start_matches("c_ui_properties_");
            let label_at = if matches!(kind, Kind::Flag | Kind::Flag128) { off::FLAG_LABEL } else { off::EL_LABEL };
            let label = read_string(el + label_at).unwrap_or_default();
            let fields = fields(el, kind);
            let where_ = fields
                .iter()
                .map(|f| {
                    let rel = f.ptr.wrapping_sub(component);
                    if rel < 0x10000 { format!("comp+{rel:#x}") } else { format!("{:#x}", f.ptr) }
                })
                .collect::<Vec<_>>()
                .join(", ");
            ui.text(format!("{i:2} {short}"));
            if ui.is_item_hovered() {
                ui.tooltip_text(format!("{class}\nwidget @ {el:#x}\nkind {kind:?}"));
            }
            ui.indent_by(16.0);
            let label_text = if label.is_empty() { String::new() } else { format!("\"{label}\"  ") };
            ui.text(format!("{label_text}{}", if where_.is_empty() { "no value".to_owned() } else { where_ }));
            if let Kind::Slider { .. } = kind {
                let (scale, min, max, step): (f32, f32, f32, f32) =
                    (rd(el + off::SLIDER_SCALE), rd(el + off::SLIDER_MIN), rd(el + off::SLIDER_MAX), rd(el + off::SLIDER_STEP));
                ui.text(format!("range {min} .. {max}, step {step}, scale {scale}"));
            }
            ui.unindent_by(16.0);
        }
    }

    /// Integer selector/dropdown with readable options: draw a combo with the game's names.
    /// Returns false (draw a plain integer instead) when the options can't be read.
    #[allow(clippy::too_many_arguments)]
    unsafe fn option_combo(
        ui: &Ui,
        el: usize,
        class: &str,
        kind: Kind,
        value: usize,
        label: &str,
        component: usize,
    ) -> bool {
        let Some(opts) = options(class, el) else { return false };
        let comp_class = class_of(component).map_or_default(|(c, _)| c);
        let known = known_values(class, &comp_class, value.wrapping_sub(component));
        let entries = merge_known(known, opts);
        let size = kind.value_size();
        // u32 fields are read signed too, so a stored -1 shows as -1 rather than 4294967295
        let current: i64 = match kind {
            Kind::I32 | Kind::U32 => i64::from(rd::<i32>(value)),
            _ => i64::from(rd::<u8>(value)),
        };
        let entry = entries.iter().find(|e| e.value == current);
        let colour = match entry.map(|e| &e.mark) {
            None => Some(BAD_RED),
            Some(Mark::Unlisted) => Some(WARN_YELLOW),
            Some(_) => None,
        };
        let preview = entry.map_or_else(|| tr1("{} (not in any list)", current), OptionEntry::text);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let write = |v: i64| {
            let bits = if size == 1 { u128::from(v as u8) } else { u128::from(v as u32) };
            set_value(el, value, size, u128::MAX, bits);
        };
        let unlimited = UNLIMITED.load(Ordering::Acquire);
        let tint = colour.map(|c| ui.push_style_color(StyleColor::Text, c));
        let combo = if unlimited {
            ui.set_next_item_width(combo_width(ui, CUSTOM_INT_WIDTH));
            ui.begin_combo(format!("##combo{label}"), &preview)
        } else {
            ui.begin_combo(label, &preview)
        };
        drop(tint);
        if let Some(_combo) = combo {
            for e in &entries {
                let tint = matches!(e.mark, Mark::Unlisted).then(|| ui.push_style_color(StyleColor::Text, WARN_YELLOW));
                let picked = ui.selectable_config(e.text()).selected(e.value == current).build();
                drop(tint);
                if picked {
                    write(e.value);
                }
                if ui.is_item_hovered() {
                    match &e.mark {
                        Mark::Conflict(table) => {
                            ui.tooltip_text(trf("Game \"{}\", reference table \"{}\"", &[&e.name, table]));
                        },
                        Mark::Unlisted => ui.tooltip_text(
                            tr("Known ID in this context"),
                        ),
                        Mark::None => {},
                    }
                }
            }
        }
        tooltip_class(ui, class);

        // any value, beyond the lists (same toggle as unclamped sliders), inline after the combo
        if unlimited {
            #[allow(clippy::cast_possible_truncation)]
            let mut custom = current as i32;
            ui.same_line_with_spacing(0.0, ui.clone_style().item_inner_spacing[0]);
            ui.set_next_item_width(CUSTOM_INT_WIDTH);
            let tint = colour.map(|c| ui.push_style_color(StyleColor::Text, c));
            let changed = ui.input_scalar(format!("##custom{label}"), &mut custom).build();
            drop(tint);
            if changed {
                let v = i64::from(custom);
                let v = if size == 1 { v.clamp(0, 255) } else { v };
                write(v);
            }
            if ui.is_item_hovered() {
                ui.tooltip_text(
                    tr("Set custom value. Yellow: known but not in enum. \n\
                     table. Red: unknown (the game may misbehave)."),
                );
            }
            inline_label(ui, label);
        }
        true
    }

    /// Calculated burn for a solid rocket booster and the fuel segments coupled to it.
    unsafe fn rocket_summary(ui: &Ui, editor: usize, booster: usize) {
        let def: usize = rd(booster + rocket::COMP_DEF);
        if !ok(def) || rd::<i32>(def + rocket::DEF_ROCKET_TYPE) != 0 {
            return;
        }
        let chain = super::editor_overlay::coupling_network::coupled_components(editor, booster);
        let mut volume: u64 = 0;
        let mut mass = 0.0f32;
        let mut fuel_voxels: u32 = 0;
        let (mut segments, mut boosters) = (0u32, 0u32);
        for &c in &chain {
            let d: usize = rd(c + rocket::COMP_DEF);
            if !ok(d) || class_of(c).is_none_or(|(cls, _)| cls != rocket::CLASS) {
                continue;
            }
            let (dia, len) = (u64::from(rd::<u32>(d + rocket::DEF_DIAMETER)), u64::from(rd::<u32>(d + rocket::DEF_LENGTH)));
            match rd::<i32>(d + rocket::DEF_ROCKET_TYPE) {
                0 => {
                    boosters += 1;
                    // only the booster the assembly was built from adds its own volume
                    if c == booster {
                        volume += dia * dia * len;
                    }
                },
                1 => {
                    segments += 1;
                    volume += dia * dia * len;
                },
                _ => {},
            }
            mass += rd::<f32>(d + rocket::DEF_MASS);
            fuel_voxels += rd::<u32>(d + rocket::DEF_VOXELS);
        }

        #[allow(clippy::cast_precision_loss)]
        let dia = rd::<u32>(def + rocket::DEF_DIAMETER) as f32;
        let burn_rate: f32 = rd(booster + rocket::COMP_BURN_RATE);
        let fuel_factor: f32 = rd(booster + rocket::COMP_FUEL_FACTOR);
        #[allow(clippy::cast_precision_loss)]
        let capacity = (volume as f32 * fuel_factor * rocket::UNITS_PER_VOLUME).max(0.0).floor();
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::cast_precision_loss)]
        let per_tick = ((dia * dia * burn_rate * rocket::BURN_PER_D2).max(0.0) as u64 + 1) as f32;
        let ticks = (capacity / per_tick).ceil();
        let thrust = per_tick * rocket::THRUST_PER_UNIT;

        ui.spacing();
        ui.text_colored([0.7, 0.85, 1.0, 1.0], tr("SRB Performance"));
        ui.text(trf("Fuel segments: {} (Volume {})", &[&segments, &volume]));
        ui.text(trf("Fuel: {}u, (Burnrate: {}/t)", &[&format!("{capacity:.0}"), &format!("{per_tick:.0}")]));
        ui.text(trf("Burn time: {} s ({} ticks)", &[&format!("{:.2}", ticks / 60.0), &format!("{ticks:.0}")]));
        ui.text(tr1("Thrust: {}u 0m MSL", format!("{thrust:.0}")));
        #[allow(clippy::cast_precision_loss)]
        let fuel_mass = fuel_factor * fuel_voxels as f32 * rocket::FUEL_MASS_PER_VOXEL;
        ui.text(trf("Mass: {} wet, {} dry", &[&format!("{:.1}", mass + fuel_mass), &format!("{mass:.1}")]));
        if ui.is_item_hovered() {
            ui.tooltip_text(tr("Negative Mass Produces Lift."));
        }
        if fuel_factor < 0.0 {
            ui.text_colored(BAD_RED, tr("Will burn infinitely."));
        }
        if boosters > 1 {
            ui.text_colored(WARN_YELLOW, tr1("{} connected to this fuel section", boosters));
        }
    }

    /// How often an advanced radar scans with its current FOV.
    unsafe fn radar_summary(ui: &Ui, radar_comp: usize) {
        let def: usize = rd(radar_comp + radar::COMP_DEF);
        if !ok(def) || rd::<i32>(def + radar::DEF_TYPE) == radar::TYPE_LASER {
            return;
        }
        let range: f32 = rd(def + radar::DEF_RANGE);
        let (fov_x, fov_y): (f32, f32) = (rd(radar_comp + radar::COMP_FOV_X), rd(radar_comp + radar::COMP_FOV_Y));
        if !(range.is_finite() && fov_x > 0.0 && fov_y > 0.0) {
            return;
        }
        let (effective, ticks) = radar::scan_interval(range, fov_x, fov_y);

        ui.spacing();
        ui.text_colored([0.7, 0.85, 1.0, 1.0], tr("Radar Scan Rate"));
        ui.text(tr1("Effective range: {} km", format!("{:.1}", effective / 1000.0)));
        #[allow(clippy::cast_precision_loss)]
        let seconds = ticks as f32 / 60.0;
        ui.text(trf("Scanrate: {}t ({}s {}Hz)", &[&ticks, &format!("{seconds:.2}"), &format!("{:.2}", 1.0 / seconds)]));
        if ui.is_item_hovered() {
            ui.tooltip_text(tr("Radar update rate decreases with FOV.\n0.5t/km of effective range."));
        }
    }

    /// Float slider over a field stored as `display * scale`. `range` is `[min, max, step, scale]`
    /// in display units; `what` names the widget in the tooltip.
    unsafe fn float_slider(ui: &Ui, el: usize, value: usize, label: &str, range: [f32; 4], format: &str, what: &str) {
        let decimal = as_decimal(range, format);
        let (range, format) = decimal.as_ref().map_or((range, format), |(range, format)| (*range, format.as_str()));
        let [min, max, step, scale] = range;
        let scale = if scale == 0.0 || !scale.is_finite() { 1.0 } else { scale };
        let unlimited = UNLIMITED.load(Ordering::Acquire);
        let raw: f32 = rd(value);
        let mut shown = raw / scale;
        let out_of_range = shown < min - 1e-4 || shown > max + 1e-4;
        let warn_colour = out_of_range.then(|| ui.push_style_color(StyleColor::Text, [1.0, 0.6, 0.1, 1.0]));
        let frame = ui.frame_count();
        let key = (el, value);
        // an entry is only this slider's if it was drawn last frame: widget addresses get reused
        let entry = with_state(|st| st.entry.take_if(|e| e.key == key)).filter(|e| frame.wrapping_sub(e.drawn) <= 1);
        let changed = if let Some(mut entry) = entry {
            let (typed, over) = number_entry(ui, label, &mut entry);
            if !over {
                with_state(|st| st.entry = Some(entry));
            }
            typed.map(|v| shown = v).is_some()
        } else {
            // NO_INPUT: typing goes through our entry instead of ImGui's (see `Entry`)
            let mut drag = Drag::new(label)
                .speed(if step > 0.0 { step * 0.25 } else { (max - min).abs() / 400.0 })
                .display_format(format)
                .flags(SliderFlags::NO_INPUT);
            if !unlimited {
                drag = drag.range(min, max);
            }
            let changed = drag.build(ui, &mut shown);
            let ctrl_click = ui.is_mouse_clicked(MouseButton::Left) && ui.io().key_ctrl;
            if ui.is_item_hovered() && (ctrl_click || ui.is_mouse_double_clicked(MouseButton::Left)) {
                let text = entry_text(shown, format);
                let entry = Entry { key, initial: text.clone(), text, opened: frame, drawn: frame, focused: false };
                with_state(|st| st.entry = Some(entry));
            }
            changed
        };
        if changed {
            if !unlimited {
                shown = shown.clamp(min.min(max), max.max(min));
            }
            set_value(el, value, 4, u128::MAX, u128::from((shown * scale).to_bits()));
        }
        drop(warn_colour);
        if ui.is_item_hovered() {
            let typing = if unlimited {
                tr("Ctrl+click or double-click to type a value. inf and -inf are accepted.")
            } else {
                tr("Ctrl+click or double-click to type a value.")
            };
            ui.tooltip_text(format!(
                "{}\n{what}\n{typing}",
                trf("game range {} .. {}, step {}\nstored value {} (display x {})", &[&min, &max, &step, &raw, &scale])
            ));
        }
    }

    /// Range `[min, max, step, 1]` of one of the game's slider widgets (children of compound sliders).
    unsafe fn widget_range(widget: usize) -> [f32; 4] {
        if ok(widget) {
            [rd(widget + off::W_MIN), rd(widget + off::W_MAX), rd(widget + off::W_STEP), 1.0]
        } else {
            [0.0, 0.0, 0.0, 1.0]
        }
    }

    /// `slider_radar`: FOV X and FOV Y sliders plus the effective range the game derives from them.
    unsafe fn radar(ui: &Ui, el: usize, x_ptr: usize) {
        let y_ptr: usize = rd(el + off::RADAR_Y);
        Self::float_slider(ui, el, x_ptr, "FOV X", Self::widget_range(rd(el + off::RADAR_X_SLIDER)), "%.2f", "radar FOV X");
        if !ok(y_ptr) {
            return;
        }
        Self::float_slider(ui, el, y_ptr, "FOV Y", Self::widget_range(rd(el + off::RADAR_Y_SLIDER)), "%.2f", "radar FOV Y");
        let (x, y): (f32, f32) = (rd(x_ptr), rd(y_ptr));
        let base: f32 = rd(el + off::RADAR_BASE);
        if x * y > 0.0 {
            ui.text(tr1("Effective range: {}m", format!("{:.2}", (base * 0.02 * 0.02 / (x * y)).floor())));
            if ui.is_item_hovered() {
                ui.tooltip_text(tr1("floor({} x 0.0004 / (FOV X x FOV Y)), as the game shows it", base));
            }
        } else {
            ui.text_colored(BAD_RED, tr("Effective range: infinite (FOV is 0)"));
        }
    }

    /// `dropdown_list<vec3_s32>` (e.g. the flag block's flag, picked within the category above it).
    unsafe fn vec3_combo(ui: &Ui, el: usize, value: usize, label: &str) {
        let current: [i32; 3] = rd(value);
        let list: usize = rd(el + off::SEL_LIST);
        let opts: Vec<([i32; 3], String)> = if ok(list) {
            let values = ring_items(list + off::DD_VALUES, off::VEC3_STRIDE).unwrap_or_default();
            let labels = ring_items(list + off::DD_LABELS, 0x10).unwrap_or_default();
            if values.len() == labels.len() {
                values.into_iter().zip(labels).map(|(v, l)| (rd(v), read_string(l).unwrap_or_default())).collect()
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };
        let write = |v: [i32; 3]| {
            let mut b = [0u8; 16];
            for (i, c) in v.iter().enumerate() {
                b[i * 4..i * 4 + 4].copy_from_slice(&c.to_le_bytes());
            }
            set_value(el, value, 12, u128::MAX, u128::from_le_bytes(b));
        };
        let entry = opts.iter().find(|(v, _)| *v == current);
        let preview = entry.map_or_else(|| tr1("{} (not in the list)", format!("{current:?}")), |(_, n)| n.clone());
        let unlimited = UNLIMITED.load(Ordering::Acquire);
        let tint = entry.is_none().then(|| ui.push_style_color(StyleColor::Text, BAD_RED));
        let combo = if unlimited {
            ui.set_next_item_width(combo_width(ui, CUSTOM_VEC3_WIDTH));
            ui.begin_combo(format!("##combo{label}"), &preview)
        } else {
            ui.begin_combo(label, &preview)
        };
        drop(tint);
        if let Some(_combo) = combo {
            for (v, name) in &opts {
                if ui.selectable_config(format!("{name}  {v:?}")).selected(*v == current).build() {
                    write(*v);
                }
            }
        }
        if unlimited {
            let mut v = current;
            ui.same_line_with_spacing(0.0, ui.clone_style().item_inner_spacing[0]);
            ui.set_next_item_width(CUSTOM_VEC3_WIDTH);
            if ui.input_int3(format!("##custom{label}"), &mut v).build() {
                write(v);
            }
            if ui.is_item_hovered() {
                ui.tooltip_text(tr("Write any x, y, z."));
            }
            inline_label(ui, label);
        }
    }

    #[allow(clippy::too_many_lines)]
    unsafe fn element(ui: &Ui, el: usize, component: usize) {
        let Some((class, kind)) = class_of(el) else { return };
        let label_at = if matches!(kind, Kind::Flag | Kind::Flag128) { off::FLAG_LABEL } else { off::EL_LABEL };
        let label = || read_string(el + label_at).unwrap_or_default();
        let value = value_addr(el, kind);
        let needs_value = !matches!(kind, Kind::Label | Kind::Divider | Kind::Section | Kind::Unknown);
        if needs_value && !ok(value) {
            ui.text_disabled(tr1("{} (no value)", label()));
            return;
        }

        match kind {
            Kind::Slider { display_slider } => {
                let scale: f32 = rd(el + off::SLIDER_SCALE);
                let min: f32 = rd(el + off::SLIDER_MIN);
                let max: f32 = rd(el + off::SLIDER_MAX);
                let step: f32 = rd(el + off::SLIDER_STEP);
                let format = read_string(el + off::SLIDER_FORMAT)
                    .filter(|f| f.contains('%') && !f.contains("%s"))
                    .unwrap_or_else(|| "%.3f".to_owned());
                let what = if display_slider { "display slider" } else { "slider" };
                Self::float_slider(ui, el, value, &label(), [min, max, step, scale], &format, what);
            },
            Kind::Hue => {
                let range = [rd(el + off::HUE_MIN), rd(el + off::HUE_MAX), rd(el + off::HUE_STEP), rd(el + off::HUE_SCALE)];
                Self::float_slider(ui, el, value, &label(), range, "%.0f", "hue slider");
            },
            Kind::Radar => Self::radar(ui, el, value),
            Kind::Vec3 => Self::vec3_combo(ui, el, value, &label()),
            Kind::F32 => {
                let mut v: f32 = rd(value);
                if ui.input_float(label(), &mut v).build() {
                    set_value(el, value, 4, u128::MAX, u128::from(v.to_bits()));
                }
            },
            Kind::Bool => {
                let mut v = rd::<u8>(value) != 0;
                if ui.checkbox(label(), &mut v) {
                    set_value(el, value, 1, u128::MAX, u128::from(v));
                }
            },
            Kind::I32 | Kind::U32 | Kind::U8 if Self::option_combo(ui, el, &class, kind, value, &label(), component) => {},
            Kind::I32 => {
                let mut v: i32 = rd(value);
                if ui.input_scalar(label(), &mut v).step(1).build() {
                    set_value(el, value, 4, u128::MAX, u128::from(u32::from_ne_bytes(v.to_ne_bytes())));
                }
                tooltip_class(ui, &class);
            },
            Kind::U32 => {
                let mut v: u32 = rd(value);
                if ui.input_scalar(label(), &mut v).step(1).build() {
                    set_value(el, value, 4, u128::MAX, u128::from(v));
                }
                tooltip_class(ui, &class);
            },
            Kind::U8 => {
                let mut v: u8 = rd(value);
                if ui.input_scalar(label(), &mut v).step(1).build() {
                    set_value(el, value, 1, u128::MAX, u128::from(v));
                }
                tooltip_class(ui, &class);
            },
            Kind::Flag | Kind::Flag128 => {
                let size = kind.value_size();
                let bit: u32 = rd(el + off::FLAG_BIT);
                let mask = flag_mask(kind, bit);
                let mut v = read_bits(value, size) & mask != 0;
                if ui.checkbox(label(), &mut v) {
                    set_value(el, value, size, mask, if v { mask } else { 0 });
                }
                if ui.is_item_hovered() {
                    ui.tooltip_text(format!("bit {bit}"));
                }
            },
            Kind::Text => {
                // read-only: the string's buffer belongs to the game's allocator
                let text = read_string(value).unwrap_or_default();
                ui.text(format!("{}: {text}", label()));
            },
            Kind::Label => {
                if let Some(text) = read_string(el + off::EL_INLINE_TEXT).filter(|t| !t.is_empty()) {
                    ui.text_wrapped(text);
                }
            },
            Kind::Divider => ui.separator(),
            Kind::Section => {
                ui.spacing();
                if let Some(text) = read_string(el + off::EL_LABEL).filter(|t| !t.is_empty()) {
                    ui.text_colored([0.7, 0.85, 1.0, 1.0], text);
                }
            },
            Kind::Unknown => {
                ui.text_disabled(class.trim_start_matches("c_ui_properties_element_"));
            },
        }
    }
}

/// `Large Fluid Tank "Fuel"`: the definition's name, then the custom name if set (falls back
/// to the class name).
unsafe fn component_title(component: usize, comp_class: &str) -> String {
    let def: usize = rd(component + vehicle::off::COMP_DEF);
    let name = if ok(def) { read_string(def + vehicle::off::DEF_NAME).filter(|n| !n.trim().is_empty()) } else { None };
    let name = name.unwrap_or_else(|| comp_class.trim_start_matches("c_scene_vehicle_component_").to_owned());
    match vehicle::custom_name(component, MAX_STRING).filter(|n| !n.trim().is_empty()) {
        Some(custom) => format!("{name} \"{custom}\""),
        None => name,
    }
}

/// Width of the custom value field drawn inline after a dropdown.
const CUSTOM_INT_WIDTH: f32 = 64.0;
const CUSTOM_VEC3_WIDTH: f32 = 140.0;

/// Width left for a dropdown that shares its row with a `custom`-wide field.
fn combo_width(ui: &Ui, custom: f32) -> f32 {
    (ui.calc_item_width() - custom - ui.clone_style().item_inner_spacing[0]).max(60.0)
}

/// The label after an inline `[combo][custom]` pair, where `ImGui` would put the combo's own.
fn inline_label(ui: &Ui, label: &str) {
    let text = label.split("##").next().unwrap_or_default();
    if !text.is_empty() {
        ui.same_line_with_spacing(0.0, ui.clone_style().item_inner_spacing[0]);
        ui.text(text);
    }
}

/// A game ring `{data, u32 cap, u32 start, u32 count}`: address of element `i` for each `i`.
unsafe fn ring_items(addr: usize, stride: usize) -> Option<Vec<usize>> {
    Some(Ring::at(addr).filter(|r| r.len() <= MAX_OPTIONS)?.elems(stride).collect())
}

/// `(value, label)` options of a `selector<T>` / `dropdown_list<T>` widget, as the game lists them.
unsafe fn options(class: &str, el: usize) -> Option<Vec<(i64, String)>> {
    let list: usize = rd(el + off::SEL_LIST);
    if !ok(list) {
        return None;
    }
    let (values, labels): (Vec<usize>, Vec<String>) = if class.starts_with("c_ui_properties_element_selector<") {
        let values = ring_items(list + off::SEL_VALUES, 4)?;
        let labels = ring_items(list + off::SEL_TEXTS, 8)?
            .into_iter()
            .map(|slot| {
                let text: usize = rd(slot);
                let is_text = ok(text) && class_of(text).is_some_and(|(c, _)| c == "c_ui_element_text");
                if is_text { read_string(text + off::TEXT_STRING) } else { None }
            })
            .collect::<Option<Vec<_>>>()?;
        (values, labels)
    } else if class.starts_with("c_ui_properties_element_dropdown_list<") {
        let values = ring_items(list + off::DD_VALUES, 4)?;
        let labels = ring_items(list + off::DD_LABELS, 0x10)?
            .into_iter()
            .map(|s| read_string(s))
            .collect::<Option<Vec<_>>>()?;
        (values, labels)
    } else {
        return None;
    };
    if values.len() != labels.len() || values.is_empty() {
        return None;
    }
    Some(values.into_iter().map(|v| i64::from(rd::<i32>(v))).zip(labels).collect())
}

/// Known values for some enums, from stormwork-rebalance `research/projectile_ballistics.typ`
/// (wiki names). Used to add values the game doesn't offer for a component, and to flag names
/// that disagree with the game's.
const PROJECTILE_TYPES: &[(i64, &str)] = &[
    (0, "Frag Small"),
    (1, "Frag Medium"),
    (2, "Frag Large"),
    (3, "Harpoon"),
    (4, "Pistol"),
    (5, "Rifle"),
    (6, "Machine Gun"),
    (7, "Light Auto"),
    (8, "Rotary Auto"),
    (9, "Heavy Auto"),
    (10, "Rocket Small"),
    (11, "Rocket Medium"),
    (12, "Battle"),
    (13, "Artillery"),
    (14, "Bertha"),
];
const AMMO_VARIANTS: &[(i64, &str)] = &[
    (0, "Kinetic"),
    (1, "High Explosive"),
    (2, "Fragmentation"),
    (3, "Armor Piercing"),
    (4, "Incendiary"),
];

/// Fluid ids (selector<unsigned int>, shared with unrelated enums, so matched by field).
const FLUIDS: &[(i64, &str)] = &[
    (0, "Fresh Water"),
    (1, "Diesel"),
    (2, "Jet Fuel"),
    (3, "Air"),
    (4, "Carbon Dioxide"),
    (5, "Oil"),
    (6, "Seawater"),
    (7, "Steam"),
    (8, "Slurry"),
    (9, "Slurry (Saturated)"),
    (10, "Oxygen"),
    (11, "Nitrogen"),
    (12, "Hydrogen"),
];

/// Known table for a selector/dropdown: by enum type when the widget's template argument
/// identifies it, otherwise by (component class, field offset).
fn known_values(class: &str, component_class: &str, field: usize) -> Option<&'static [(i64, &'static str)]> {
    // fluid type of fluid components (tanks etc.): `c_scene_vehicle_component_water+0x588`,
    // the only fluid list in the property panels (FUN_1403fafc0)
    if component_class == "c_scene_vehicle_component_water" && field == 0x588 {
        return Some(FLUIDS);
    }
    known_enum_values(class)
}

fn known_enum_values(class: &str) -> Option<&'static [(i64, &'static str)]> {
    // template argument is the mangled enum, e.g. `W4e_projectile_type`
    if class.ends_with("<W4e_projectile_type>") {
        Some(PROJECTILE_TYPES)
    } else if class.ends_with("<W4e_projectile_damage>") {
        Some(AMMO_VARIANTS)
    } else {
        None
    }
}

enum Mark {
    None,
    /// in the game's list, but our table names it differently
    Conflict(&'static str),
    /// in our table only
    Unlisted,
}

struct OptionEntry {
    value: i64,
    name: String,
    mark: Mark,
}

impl OptionEntry {
    fn text(&self) -> String {
        let mark = match self.mark {
            Mark::None => "",
            Mark::Conflict(_) => " (!)",
            Mark::Unlisted => " (?)",
        };
        format!("{} ({}){mark}", self.name, self.value)
    }
}

/// Loose name comparison: word by word, a word matches if one is a prefix of the other or
/// they share their first 4 letters ("Auto" ~ "Autocannon", "Armor" ~ "Armour").
fn names_agree(a: &str, b: &str) -> bool {
    let words = |s: &str| -> Vec<String> {
        s.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect()
    };
    let (a, b) = (words(a), words(b));
    let (short, long) = if a.len() <= b.len() { (&a, &b) } else { (&b, &a) };
    !short.is_empty()
        && short.iter().zip(long.iter()).all(|(x, y)| {
            x.starts_with(y.as_str())
                || y.starts_with(x.as_str())
                || (x.chars().count() >= 4 && y.chars().count() >= 4 && x.chars().take(4).eq(y.chars().take(4)))
        })
}

/// The game's options, marked against the known table, followed by known values the game
/// doesn't offer.
fn merge_known(known: Option<&'static [(i64, &'static str)]>, opts: Vec<(i64, String)>) -> Vec<OptionEntry> {
    let known = known.unwrap_or(&[]);
    let mut entries: Vec<OptionEntry> = opts
        .into_iter()
        .map(|(value, name)| {
            let mark = match known.iter().find(|(v, _)| *v == value) {
                Some((_, table)) if !names_agree(&name, table) => Mark::Conflict(table),
                _ => Mark::None,
            };
            OptionEntry { value, name, mark }
        })
        .collect();
    for &(value, name) in known {
        if !entries.iter().any(|e| e.value == value) {
            entries.push(OptionEntry { value, name: name.to_owned(), mark: Mark::Unlisted });
        }
    }
    entries
}

fn tooltip_class(ui: &Ui, class: &str) {
    if ui.is_item_hovered() {
        ui.tooltip_text(class);
    }
}
