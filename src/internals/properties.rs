//! The editor's component property panel: the widgets (`c_ui_properties_element_*`) built for
//! the selected component, and the component fields they are bound to.
//!
//! The panel itself is at [`editor::off::ED_PANEL`](super::editor::off::ED_PANEL).

#![allow(clippy::missing_safety_doc, clippy::must_use_candidate)]

use crate::mem::{ok, rd};

/// Offsets into a property widget (1.15.32, unchanged since 1.15.27).
pub mod off {
    pub const EL_APPLY: usize = 0x128; // vtable slot 37: write UI state -> field

    pub const EL_VALUE: usize = 0x68; // ptr to the bound field
    // slider_display_f32 / text_float: EL_VALUE points at a number record
    // { mm_string text, .., f32 value @ +0x10 }. Their apply writes the float there and rewrites the
    // text (display_f32 formats it with `FUN_14017c240`, text_float copies the typed text).
    pub const RECORD_VALUE: usize = 0x10;
    // flag / flag_128: +0x70 is the bit *index* (apply does `bts [EL_VALUE], idx`)
    pub const FLAG_BIT: usize = 0x70;
    // game slider widget (child of the compound sliders): value = clamp(round(lerp(min, max, t) / step) * step)
    pub const W_MIN: usize = 0x68;
    pub const W_MAX: usize = 0x6c;
    pub const W_STEP: usize = 0x70;
    // slider_radar (`FUN_1402e0270`): FOV X -> *EL_VALUE, FOV Y -> *RADAR_Y, both rounded to 0.01;
    // effective range = floor(RADAR_BASE * 0.02 * 0.02 / (x * y)), shown as "%.2fm"
    pub const RADAR_X_SLIDER: usize = 0x78;
    pub const RADAR_Y: usize = 0x80;
    pub const RADAR_Y_SLIDER: usize = 0x90;
    pub const RADAR_BASE: usize = 0xa8;
    // slider_hue (`FUN_1402e3120`): *EL_VALUE = round(v / step) * step * scale
    pub const HUE_MIN: usize = 0xb0; // display units (0)
    pub const HUE_MAX: usize = 0xb4; // (100)
    pub const HUE_STEP: usize = 0xb8;
    pub const HUE_SCALE: usize = 0xbc;
    // dropdown_list<vec3_s32> (`FUN_140934610`): DD_VALUES holds 12-byte entries
    pub const VEC3_STRIDE: usize = 12;
    pub const EL_LABEL: usize = 0x70; // mm_string { char*, u32 len }
    pub const EL_INLINE_TEXT: usize = 0x68; // text_label: mm_string inline
    pub const FLAG_LABEL: usize = 0x78; // mm_string
    pub const SEL_LIST: usize = 0x88; // selector / dropdown: ptr to its option list
    // selector option list: ring<i32> values, ring<ptr c_ui_element_text> labels
    pub const SEL_VALUES: usize = 0x60;
    pub const SEL_TEXTS: usize = 0x78;
    pub const TEXT_STRING: usize = 0x58; // c_ui_element_text: mm_string
    // dropdown_list option list: ring<i32> values, ring<mm_string> labels (inline, 0x10 each)
    pub const DD_VALUES: usize = 0xa0;
    pub const DD_LABELS: usize = 0xb8;
    pub const SLIDER_FORMAT: usize = 0x80; // mm_string, printf format for the display value
    pub const SLIDER_SCALE: usize = 0x90; // stored = display * scale
    pub const SLIDER_MIN: usize = 0x94; // display units
    pub const SLIDER_MAX: usize = 0x98;
    pub const SLIDER_STEP: usize = 0x9c;
}

#[derive(Clone, Copy, Debug)]
pub enum Kind {
    Slider { display_slider: bool },
    F32,
    Bool,
    I32,
    U32,
    U8,
    Flag,
    Flag128,
    Hue,
    Radar,
    Vec3,
    Text,
    Label,
    Divider,
    Section,
    Unknown,
}

pub fn classify(class: &str) -> Kind {
    const P: &str = "c_ui_properties_";
    let Some(rest) = class.strip_prefix(P) else { return Kind::Unknown };
    // template argument codes: H int, I unsigned int, E unsigned char, _N bool, W4 enum (int)
    let template_kind = |arg: &str| match arg {
        "H" => Kind::I32,
        "I" => Kind::U32,
        "E" => Kind::U8,
        "_N" => Kind::Bool,
        a if a.starts_with("W4") => Kind::I32,
        "Uvec3_s32" => Kind::Vec3,
        _ => Kind::Unknown,
    };
    match rest {
        "element_slider" => Kind::Slider { display_slider: false },
        "element_slider_display_f32" => Kind::Slider { display_slider: true },
        "element_text_float" => Kind::F32,
        "element_checkbox" => Kind::Bool,
        "element_flag" => Kind::Flag,
        "element_flag_128" => Kind::Flag128,
        "element_slider_hue" => Kind::Hue,
        "element_slider_radar" => Kind::Radar,
        "element_text_string" => Kind::Text,
        "element_text_label" => Kind::Label,
        "element_divider" => Kind::Divider,
        "collapsible_section" => Kind::Section,
        r => {
            let generic = r
                .strip_prefix("element_selector<")
                .or_else(|| r.strip_prefix("element_dropdown_list<"));
            generic.map_or(Kind::Unknown, |arg| template_kind(arg.trim_end_matches('>')))
        },
    }
}

/// Address of the field an element edits (0 if it has none). Most elements point straight at it;
/// `slider_display_f32` and `text_float` point at a text+value record, so treating that pointer as
/// the float would read (and overwrite) the record's string pointer.
pub unsafe fn value_addr(el: usize, kind: Kind) -> usize {
    let ptr: usize = rd(el + off::EL_VALUE);
    if kind.is_record() && ok(ptr) { ptr + off::RECORD_VALUE } else { ptr }
}

/// One field a widget's apply writes.
#[derive(Clone, Copy)]
pub struct Field {
    pub ptr: usize,
    pub size: usize,
    pub mask: u128,
    /// a number record: re-format its text after we restore the float
    pub record: bool,
}

/// Bit `index` of a flag field (the game masks the index like `bts` does).
pub fn flag_mask(kind: Kind, index: u32) -> u128 {
    if matches!(kind, Kind::Flag128) { 1u128 << (index & 127) } else { 1u128 << (index & 31) }
}

/// Every field the element's apply writes (empty = never touch it).
pub unsafe fn fields(el: usize, kind: Kind) -> Vec<Field> {
    let size = kind.value_size();
    let ptr = value_addr(el, kind);
    if size == 0 || !ok(ptr) {
        return Vec::new();
    }
    let mask = match kind {
        Kind::Flag | Kind::Flag128 => flag_mask(kind, rd(el + off::FLAG_BIT)),
        _ => u128::MAX,
    };
    let mut v = vec![Field { ptr, size, mask, record: kind.is_record() }];
    if matches!(kind, Kind::Radar) {
        let y: usize = rd(el + off::RADAR_Y);
        if ok(y) {
            v.push(Field { ptr: y, size: 4, mask: u128::MAX, record: false });
        }
    }
    v
}

impl Kind {
    /// The bound value is a `{ text, f32 }` number record.
    pub fn is_record(self) -> bool {
        matches!(self, Kind::Slider { display_slider: true } | Kind::F32)
    }

    /// Bytes of the bound value we may save/restore (0 = never touch it).
    pub fn value_size(self) -> usize {
        match self {
            Kind::Slider { .. } | Kind::F32 | Kind::I32 | Kind::U32 | Kind::Flag | Kind::Hue | Kind::Radar => 4,
            Kind::Vec3 => 12,
            Kind::Flag128 => 16,
            Kind::Bool | Kind::U8 => 1,
            // text_string's value is a game-owned string; the rest have no value
            Kind::Text | Kind::Label | Kind::Divider | Kind::Section | Kind::Unknown => 0,
        }
    }
}
