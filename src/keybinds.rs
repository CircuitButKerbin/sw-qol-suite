//! Key bindings the user can change.
//!
//! A tweak declares each key it listens for as a `static` [`Keybind`] and hands them to
//! [`register`]; it then asks the bind ([`Keybind::pressed`], [`Keybind::held`]) instead of
//! naming a key. The Keybinds window ([`window`]) lists every registered bind and lets the user
//! pick another key, and the binds are saved under `[keybinds]` in the config ([`save`],
//! [`load`]), one `id = "Ctrl+Shift+C"` line each.
//!
//! There are two kinds of bind:
//! - [`Kind::Press`]: something happens when the key goes down. It needs a key, and the
//!   modifiers have to match exactly (a bind on `C` doesn't fire on `Ctrl+C`).
//! - [`Kind::Hold`]: something behaves differently while it is down (a modifier for a click or
//!   for another key). It can be modifiers alone, and extra modifiers don't matter.
//!
//! Left and right Ctrl/Shift/Alt are the same key here.
//!
//! Nothing in here is game-specific: the keys come from Dear `ImGui`'s input state.

use std::fmt;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

use hudhook::imgui::{Condition, Io, Key, MouseButton, StyleColor, Ui};

use crate::i18n::{tr, tr1};

/// Name of the binds' table in the config.
pub const CONFIG_ID: &str = "keybinds";

const CTRL: u32 = 1 << 16;
const SHIFT: u32 = 1 << 17;
const ALT: u32 = 1 << 18;
const MODS: u32 = CTRL | SHIFT | ALT;
const KEY: u32 = 0xffff;

/// The modifiers, with the name each has in the config and the UI. In the order they're written.
const MOD_NAMES: [(u32, &str); 3] = [(CTRL, "Ctrl"), (SHIFT, "Shift"), (ALT, "Alt")];

/// The keys a bind can use, with the name each has in the config and the UI. Modifiers aren't
/// keys here, and Escape is what cancels picking a key.
#[rustfmt::skip]
const KEYS: &[(Key, &str)] = &[
    (Key::A, "A"), (Key::B, "B"), (Key::C, "C"), (Key::D, "D"), (Key::E, "E"), (Key::F, "F"),
    (Key::G, "G"), (Key::H, "H"), (Key::I, "I"), (Key::J, "J"), (Key::K, "K"), (Key::L, "L"),
    (Key::M, "M"), (Key::N, "N"), (Key::O, "O"), (Key::P, "P"), (Key::Q, "Q"), (Key::R, "R"),
    (Key::S, "S"), (Key::T, "T"), (Key::U, "U"), (Key::V, "V"), (Key::W, "W"), (Key::X, "X"),
    (Key::Y, "Y"), (Key::Z, "Z"),
    (Key::Alpha0, "0"), (Key::Alpha1, "1"), (Key::Alpha2, "2"), (Key::Alpha3, "3"),
    (Key::Alpha4, "4"), (Key::Alpha5, "5"), (Key::Alpha6, "6"), (Key::Alpha7, "7"),
    (Key::Alpha8, "8"), (Key::Alpha9, "9"),
    (Key::F1, "F1"), (Key::F2, "F2"), (Key::F3, "F3"), (Key::F4, "F4"), (Key::F5, "F5"),
    (Key::F6, "F6"), (Key::F7, "F7"), (Key::F8, "F8"), (Key::F9, "F9"), (Key::F10, "F10"),
    (Key::F11, "F11"), (Key::F12, "F12"),
    (Key::Keypad0, "Numpad0"), (Key::Keypad1, "Numpad1"), (Key::Keypad2, "Numpad2"),
    (Key::Keypad3, "Numpad3"), (Key::Keypad4, "Numpad4"), (Key::Keypad5, "Numpad5"),
    (Key::Keypad6, "Numpad6"), (Key::Keypad7, "Numpad7"), (Key::Keypad8, "Numpad8"),
    (Key::Keypad9, "Numpad9"),
    (Key::KeypadDecimal, "Numpad."), (Key::KeypadDivide, "Numpad/"),
    (Key::KeypadMultiply, "Numpad*"), (Key::KeypadSubtract, "Numpad-"), (Key::KeypadAdd, "Numpad+"),
    (Key::GraveAccent, "`"), (Key::Minus, "-"), (Key::Equal, "="), (Key::LeftBracket, "["),
    (Key::RightBracket, "]"), (Key::Backslash, "\\"), (Key::Semicolon, ";"),
    (Key::Apostrophe, "'"), (Key::Comma, ","), (Key::Period, "."), (Key::Slash, "/"),
    (Key::Tab, "Tab"), (Key::Space, "Space"), (Key::Enter, "Enter"), (Key::Backspace, "Backspace"),
    (Key::Insert, "Insert"), (Key::Delete, "Delete"), (Key::Home, "Home"), (Key::End, "End"),
    (Key::PageUp, "PageUp"), (Key::PageDown, "PageDown"),
    (Key::LeftArrow, "Left"), (Key::RightArrow, "Right"), (Key::UpArrow, "Up"), (Key::DownArrow, "Down"),
    (Key::Pause, "Pause"), (Key::ScrollLock, "ScrollLock"),
];

/// A key with the modifiers held with it, or modifiers alone, or nothing (unbound).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chord(u32);

impl Chord {
    /// Bound to nothing.
    pub const NONE: Self = Self(0);

    /// `key` alone. Only the keys in the Keybinds window's list work (not modifiers or Escape).
    #[must_use]
    pub const fn key(key: Key) -> Self {
        Self(key as u32 & KEY)
    }

    /// With Ctrl held.
    #[must_use]
    pub const fn ctrl(self) -> Self {
        Self(self.0 | CTRL)
    }

    /// With Shift held.
    #[must_use]
    pub const fn shift(self) -> Self {
        Self(self.0 | SHIFT)
    }

    /// With Alt held.
    #[must_use]
    pub const fn alt(self) -> Self {
        Self(self.0 | ALT)
    }

    const fn mods(self) -> u32 {
        self.0 & MODS
    }

    fn entry(self) -> Option<(Key, &'static str)> {
        let code = self.0 & KEY;
        KEYS.iter().copied().find(|(key, _)| *key as u32 == code)
    }
}

/// `Ctrl+Shift+C`, `Shift`, or nothing at all for [`Chord::NONE`].
impl fmt::Display for Chord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mods = MOD_NAMES.iter().filter(|(bit, _)| self.0 & bit != 0).map(|(_, name)| *name);
        let mut sep = "";
        for name in mods.chain(self.entry().map(|(_, name)| name)) {
            write!(f, "{sep}{name}")?;
            sep = "+";
        }
        Ok(())
    }
}

/// The reverse of `Display`. Names are matched without regard to case.
impl FromStr for Chord {
    type Err = anyhow::Error;

    fn from_str(text: &str) -> anyhow::Result<Self> {
        let mut rest = text.trim();
        let mut bits = 0;
        // "Ctrl+Shift+C": modifiers first, each followed by a `+` (which is also in key names)
        'mods: loop {
            for (bit, name) in MOD_NAMES {
                if rest.eq_ignore_ascii_case(name) {
                    return Ok(Self(bits | bit));
                }
                let prefix = rest.get(..=name.len()).filter(|p| p.ends_with('+') && p[..name.len()].eq_ignore_ascii_case(name));
                if prefix.is_some() {
                    bits |= bit;
                    rest = rest[name.len() + 1..].trim_start();
                    continue 'mods;
                }
            }
            break;
        }
        if rest.is_empty() && bits == 0 {
            return Ok(Self::NONE);
        }
        let key = KEYS.iter().find(|(_, name)| name.eq_ignore_ascii_case(rest));
        match key {
            Some((key, _)) => Ok(Self(bits | (*key as u32 & KEY))),
            None => Err(anyhow::anyhow!("\"{text}\" isn't a key")),
        }
    }
}

/// How a bind is used; see the module documentation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Press,
    Hold,
}

/// One rebindable key. Make it a `static`, [`register`] it, and ask it instead of a key.
pub struct Keybind {
    /// Its key in the config's `[keybinds]` table. Unique across every tweak.
    pub id: &'static str,
    /// What it does, in English (wrap it in `mark(..)`; translated where it's drawn).
    pub label: &'static str,
    /// Heading it is listed under in the Keybinds window (as `label`).
    pub group: &'static str,
    pub kind: Kind,
    default: Chord,
    current: AtomicU32,
    /// Whether a `Hold` bind is down, as of the start of this frame (see [`update`]).
    down: AtomicBool,
}

impl Keybind {
    /// A bind that does something when its key is pressed. `default` needs a key.
    #[must_use]
    pub const fn press(id: &'static str, group: &'static str, label: &'static str, default: Chord) -> Self {
        Self::new(id, group, label, Kind::Press, default)
    }

    /// A bind that changes something while it is held. `default` can be modifiers alone.
    #[must_use]
    pub const fn hold(id: &'static str, group: &'static str, label: &'static str, default: Chord) -> Self {
        Self::new(id, group, label, Kind::Hold, default)
    }

    const fn new(id: &'static str, group: &'static str, label: &'static str, kind: Kind, default: Chord) -> Self {
        Self { id, label, group, kind, default, current: AtomicU32::new(default.0), down: AtomicBool::new(false) }
    }

    /// What it is bound to now.
    #[must_use]
    pub fn chord(&self) -> Chord {
        Chord(self.current.load(Ordering::Relaxed))
    }

    pub fn set(&self, chord: Chord) {
        self.current.store(chord.0, Ordering::Relaxed);
    }

    pub fn reset(&self) {
        self.set(self.default);
    }

    /// What it is bound to, for showing to the user ("Ctrl+C"; "Unbound" if nothing).
    #[must_use]
    pub fn display(&self) -> String {
        let chord = self.chord();
        if chord == Chord::NONE { tr("Unbound").to_owned() } else { chord.to_string() }
    }

    /// Whether the key went down this frame, with exactly the bind's modifiers held. False
    /// while the user is typing into a text field or picking a key.
    #[must_use]
    pub fn pressed(&self, ui: &Ui) -> bool {
        self.went_down(ui, false, 0)
    }

    /// [`pressed`](Self::pressed), and again at the keyboard's repeat rate while the key stays
    /// down.
    #[must_use]
    pub fn repeated(&self, ui: &Ui) -> bool {
        self.went_down(ui, true, 0)
    }

    /// [`repeated`](Self::repeated), whether or not `modifier` (a `Hold` bind that changes what
    /// this one does) is held too.
    #[must_use]
    pub fn repeated_with(&self, ui: &Ui, modifier: &Self) -> bool {
        self.went_down(ui, true, modifier.chord().mods())
    }

    fn went_down(&self, ui: &Ui, repeat: bool, ignored_mods: u32) -> bool {
        let chord = self.chord();
        let Some((key, _)) = chord.entry() else { return false };
        let io = ui.io();
        if io.want_text_input || picking(ui) {
            return false;
        }
        let pressed = if repeat { ui.is_key_pressed(key) } else { ui.is_key_pressed_no_repeat(key) };
        pressed && (mods_down(io) & !ignored_mods) == (chord.mods() & !ignored_mods)
    }

    /// Whether the bind is held (extra modifiers don't matter). As of the start of the current
    /// frame, so this can be asked from any thread, hooks included. Only for registered binds.
    #[must_use]
    pub fn held(&self) -> bool {
        self.down.load(Ordering::Relaxed)
    }
}

fn mods_down(io: &Io) -> u32 {
    (if io.key_ctrl { CTRL } else { 0 }) | (if io.key_shift { SHIFT } else { 0 }) | (if io.key_alt { ALT } else { 0 })
}

/// Every registered bind, in the order they're listed.
static REGISTRY: Mutex<Vec<&'static Keybind>> = Mutex::new(Vec::new());

/// Which bind the user is picking a key for: its index in [`REGISTRY`] plus one, 0 for none.
static PICKING: AtomicUsize = AtomicUsize::new(0);
/// The modifiers that have been down since the pick started.
static PICK_MODS: AtomicU32 = AtomicU32::new(0);
/// The frame a pick ended in: the key that ended it mustn't also trigger its bind.
static PICK_ENDED: AtomicI32 = AtomicI32::new(-1);
/// The last frame the Keybinds window was drawn in.
static WINDOW_DRAWN: AtomicI32 = AtomicI32::new(-1);

fn registry() -> Vec<&'static Keybind> {
    REGISTRY.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

/// Lists `binds` in the Keybinds window and the config. Call it when the tweak is certain to
/// load (at the end of `Tweak::new`). A bind whose `id` is already registered is skipped.
pub fn register(binds: &[&'static Keybind]) {
    let mut registry = REGISTRY.lock().unwrap_or_else(PoisonError::into_inner);
    for bind in binds {
        if registry.iter().all(|other| other.id != bind.id) {
            registry.push(bind);
        }
    }
}

/// Whether the user is picking a key in the Keybinds window: no bind fires meanwhile, and no
/// input should reach the game.
#[must_use]
pub fn capturing() -> bool {
    PICKING.load(Ordering::Relaxed) != 0
}

/// [`capturing`], or the pick ended with a key pressed in this very frame.
fn picking(ui: &Ui) -> bool {
    capturing() || PICK_ENDED.load(Ordering::Relaxed) == ui.frame_count()
}

fn end_pick(ui: &Ui) {
    PICKING.store(0, Ordering::Relaxed);
    PICK_MODS.store(0, Ordering::Relaxed);
    PICK_ENDED.store(ui.frame_count(), Ordering::Relaxed);
}

/// Call once at the start of every frame, before anything asks a bind: notes which `Hold` binds
/// are down for [`Keybind::held`].
pub fn update(ui: &Ui) {
    // the window was closed (or the menu hidden) in the middle of picking a key
    if capturing() && ui.frame_count().wrapping_sub(WINDOW_DRAWN.load(Ordering::Relaxed)) > 1 {
        end_pick(ui);
    }
    let picking = picking(ui);
    let mods = mods_down(ui.io());
    for bind in registry() {
        let chord = bind.chord();
        let down = !picking
            && chord != Chord::NONE
            && mods & chord.mods() == chord.mods()
            && (chord.0 & KEY == 0 || chord.entry().is_some_and(|(key, _)| ui.is_key_down(key)));
        bind.down.store(down, Ordering::Relaxed);
    }
}

/// The binds as the config's `[keybinds]` table.
#[must_use]
pub fn save() -> toml::value::Table {
    registry().into_iter().map(|bind| (bind.id.to_owned(), toml::Value::String(bind.chord().to_string()))).collect()
}

/// Sets the binds named in the config's `[keybinds]` table; the others stay as they are. A
/// value that can't be used leaves its bind alone, and the error names all of those.
pub fn load(table: &toml::value::Table) -> anyhow::Result<()> {
    let mut bad = vec![];
    for bind in registry() {
        let Some(value) = table.get(bind.id) else { continue };
        let chord = value.as_str().ok_or_else(|| anyhow::anyhow!("not text")).and_then(str::parse::<Chord>);
        match chord {
            Ok(chord) if bind.kind == Kind::Hold || chord == Chord::NONE || chord.entry().is_some() => bind.set(chord),
            Ok(_) => bad.push(format!("{}: needs a key, not just modifiers", bind.id)),
            Err(e) => bad.push(format!("{}: {e}", bind.id)),
        }
    }
    if bad.is_empty() {
        Ok(())
    } else {
        Err(anyhow::anyhow!("Keybinds that couldn't be loaded:\n{}", bad.join("\n")))
    }
}

/// The other `Press` binds on the same key as `bind` (only one of them is any use).
fn clashes(bind: &Keybind, all: &[&'static Keybind]) -> Vec<&'static str> {
    let chord = bind.chord();
    if bind.kind != Kind::Press || chord == Chord::NONE {
        return vec![];
    }
    all.iter()
        .filter(|other| other.id != bind.id && other.kind == Kind::Press && other.chord() == chord)
        .map(|other| tr(other.label))
        .collect()
}

/// The Keybinds window: every registered bind under its group's heading, with a button to pick
/// another key for it.
pub fn window(ui: &Ui, open: &mut bool) {
    const WARN: [f32; 4] = [1.0, 0.75, 0.3, 1.0];

    WINDOW_DRAWN.store(ui.frame_count(), Ordering::Relaxed);
    let binds = registry();
    let mut groups: Vec<&'static str> = vec![];
    for bind in &binds {
        if !groups.contains(&bind.group) {
            groups.push(bind.group);
        }
    }

    ui.window(format!("{}###swqols_keybinds", tr("Keybinds")))
        .opened(open)
        .no_nav()
        .always_auto_resize(true)
        .position([450., 50.], Condition::FirstUseEver)
        .build(|| {
            // the keys line up in a column right of the longest label
            let labels = binds.iter().map(|bind| ui.calc_text_size(tr(bind.label))[0]).fold(0.0, f32::max);
            let key_x = ui.cursor_pos()[0] + labels + 16.0;
            for group in groups {
                crate::tweaks::separator_text(ui, tr(group));
                for (i, bind) in binds.iter().enumerate().filter(|(_, bind)| bind.group == group) {
                    ui.align_text_to_frame_padding();
                    ui.text(tr(bind.label));

                    ui.same_line_with_pos(key_x);
                    let picking = PICKING.load(Ordering::Relaxed) == i + 1;
                    let clashes = clashes(bind, &binds);
                    let text = if picking { tr("Press a key...").to_owned() } else { bind.display() };
                    let colour = (!clashes.is_empty()).then(|| ui.push_style_color(StyleColor::Text, WARN));
                    let clicked = ui.button_with_size(format!("{text}###key{i}"), [150.0, 0.0]);
                    drop(colour);
                    if clicked {
                        PICK_MODS.store(0, Ordering::Relaxed);
                        PICKING.store(if picking { 0 } else { i + 1 }, Ordering::Relaxed);
                    }
                    if ui.is_item_clicked_with_button(MouseButton::Right) {
                        bind.set(Chord::NONE);
                        PICKING.store(0, Ordering::Relaxed);
                    }
                    if ui.is_item_hovered() && !clashes.is_empty() {
                            ui.tooltip_text(tr1("Also bound to: {}", clashes.join(", ")));
                    }

                    ui.same_line();
                    ui.disabled(bind.chord() == bind.default, || {
                        if ui.button(format!("{}###reset{i}", tr("Reset"))) {
                            bind.reset();
                        }
                    });
                    if ui.is_item_hovered_with_flags(hudhook::imgui::ItemHoveredFlags::ALLOW_WHEN_DISABLED) {
                        ui.tooltip_text(tr1("(default: {})", bind.default));
                    }
                }
            }

            ui.separator();
            if ui.button(tr("Reset All Keybinds")) {
                PICKING.store(0, Ordering::Relaxed);
                for bind in &binds {
                    bind.reset();
                }
            }
            ui.same_line();
            ui.text_disabled(tr("Saved with Save Config."));
        });

    pick(ui, &binds);
}

/// While the user is picking a key: takes the first key pressed (with the modifiers held), or,
/// for a `Hold` bind, the modifiers alone once they are let go of.
fn pick(ui: &Ui, binds: &[&'static Keybind]) {
    let index = PICKING.load(Ordering::Relaxed);
    if index == 0 {
        return;
    }
    let Some(bind) = binds.get(index - 1) else { return end_pick(ui) };
    if ui.is_key_pressed_no_repeat(Key::Escape) {
        return end_pick(ui);
    }
    let mods = mods_down(ui.io());
    if let Some((key, _)) = KEYS.iter().find(|(key, _)| ui.is_key_pressed_no_repeat(*key)) {
        bind.set(Chord(mods | (*key as u32 & KEY)));
        return end_pick(ui);
    }
    if bind.kind == Kind::Hold {
        let seen = PICK_MODS.fetch_or(mods, Ordering::Relaxed) | mods;
        if mods == 0 && seen != 0 {
            bind.set(Chord(seen));
            end_pick(ui);
        }
    }
}
