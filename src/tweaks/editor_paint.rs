//! The "Paint Color" window (opened from Editor Tools): a colour picker and palette bound to the vehicle editor's paint
//! colour.
//!
//! The editor keeps the current paint colour at `editor+0x8b0` as RGBA bytes
//! (`r | g << 8 | b << 16 | a << 24`, alpha 0xff). `FUN_140803910(editor, rgba, keep_sliders,
//! clear_flag)` is the game's setter: it writes `+0x8b0`/`+0x8b4`, the paint button's colour
//! (`interface+0x68 -> +0x78 -> +0x68`) and, unless `keep_sliders`, the R/G/B sliders in the paint
//! slider shelf (`interface+0x68 -> +0x90 -> +0x88/+0x90/+0x98`). Every frame, while that shelf
//! is open, the editor rebuilds the colour from those sliders, so writing `+0x8b0` alone would be
//! undone; calling the setter with `keep_sliders = false` keeps everything in step. The sliders
//! go from 0 to 255 in steps of 1 and round when set and read, so a colour comes back as it was
//! set.
//!
//! The game's colour has a byte per channel, too coarse to edit: a dark or pale colour read back
//! from it has another hue. The window holds the colour as it was selected ([`Selection`]) and
//! only the preview beside the wheel shows what the game made of it.
//!
//! Palettes:
//! - Preset colours: `ring<u32>` inline in the editor at `+0x20d8`, added to the paint box as
//!   swatches when the editor opens (`0x1407d1cc3`). Read-only here.
//! - Custom palette: `[editor+0xe60]` points at a `ring<u32>` in the editor settings block (next
//!   to the camera/paint-mode settings), at most 35 slots shown. Its swatches are the slider
//!   shelf's buttons (`shelf+0xb0` ring); each has its slot index at `+0x70`, colour at `+0x68`
//!   and a child swatch with the colour at `+0x60`. Saving a slot (`0x1408022e6`) is
//!   `palette[i] = colour` plus `FUN_140618a50`, which updates that button.

use crate::i18n::{mark, tr};
use hudhook::imgui::{ColorEditDisplayMode, ColorEditInputMode, ColorPickerMode, Drag, MouseButton, SliderFlags, Ui};
use crate::internals::aob;

use super::editor_overlay::current_editor;
use super::{EditorTool, Tweak, TweakConfig};
use crate::internals::editor;
use crate::internals::paint_ui::{self, palette_slots, presets, set_palette_slot};
use crate::mem::{rd, FnSlot};
use crate::overlay::hsv;

const SWATCHES_PER_ROW: usize = 7;
/// Width of the colour picker, and of the rows of numbers under it.
const PICKER_WIDTH: f32 = 200.0;
const PICKER_POPUP: &str = "picker_shape";

type SetPaintColorFn = unsafe extern "system" fn(usize, u32, u8, u8);
static SET_PAINT_COLOR_FN: FnSlot<SetPaintColorFn> = FnSlot::new();

/// The editor, if its paint UI exists (everything the setter dereferences).
unsafe fn paint_editor() -> Option<usize> {
    current_editor().filter(|&editor| paint_ui::ready(editor))
}

unsafe fn set_paint_color(editor: usize, rgba: u32) {
    // also moves the game's R/G/B sliders, which would otherwise win next frame
    SET_PAINT_COLOR_FN.get()(editor, rgba, 0, 1);
}

fn to_float(rgba: u32) -> [f32; 4] {
    let [r, g, b, _] = rgba.to_le_bytes();
    [f32::from(r) / 255.0, f32::from(g) / 255.0, f32::from(b) / 255.0, 1.0]
}

fn hex(rgba: u32) -> String {
    let [r, g, b, _] = rgba.to_le_bytes();
    format!("#{r:02X}{g:02X}{b:02X}")
}

fn parse_hex(text: &str) -> Option<u32> {
    let digits = text.trim().trim_start_matches('#');
    if digits.len() != 6 {
        return None;
    }
    let value = u32::from_str_radix(digits, 16).ok()?;
    let [b, g, r, _] = value.to_le_bytes();
    Some(u32::from_le_bytes([r, g, b, 0xff]))
}

/// An opaque colour from RGB (each 0..=1), as the editor stores it.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn from_float(rgb: [f32; 3]) -> u32 {
    let [r, g, b] = rgb.map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8);
    u32::from_le_bytes([r, g, b, 0xff])
}

/// Hue, saturation and value (each 0..=1) of an RGB colour (each 0..=1). A grey has no hue, and
/// black no saturation either: those are taken from `last`.
fn to_hsv(rgb: [f32; 3], last: [f32; 3]) -> [f32; 3] {
    let [r, g, b] = rgb;
    let max = r.max(g).max(b);
    let range = max - r.min(g).min(b);
    if max <= 0.0 {
        return [last[0], last[1], 0.0];
    }
    if range <= 0.0 {
        return [last[0], 0.0, max];
    }
    let sixth = if r >= max {
        ((g - b) / range).rem_euclid(6.0)
    } else if g >= max {
        (b - r) / range + 2.0
    } else {
        (r - g) / range + 4.0
    };
    [sixth / 6.0, range / max, max]
}

/// The colour selected in the window, not rounded to the game's byte per channel.
#[derive(Default)]
struct Selection {
    /// Hue, saturation and value, each 0..=1. Not RGB, so that the hue stays put whatever is
    /// done to the other two.
    hsv: [f32; 3],
    /// The game's colour (without alpha) that this stands for.
    of: Option<u32>,
}

impl Selection {
    /// Takes over the game's colour if it isn't the one the selection was rounded to: it was
    /// changed elsewhere (the game's sliders, a swatch, the colour picked from a block).
    fn sync(&mut self, rgba: u32) {
        let rgb = rgba & 0x00ff_ffff;
        if self.of != Some(rgb) {
            let [r, g, b, _] = to_float(rgba);
            self.set_rgb([r, g, b]);
            self.of = Some(rgb);
        }
    }

    fn rgb(&self) -> [f32; 3] {
        let (r, g, b) = hsv(self.hsv[0], self.hsv[1], self.hsv[2]);
        [r, g, b]
    }

    fn set_rgb(&mut self, rgb: [f32; 3]) {
        self.hsv = to_hsv(rgb, self.hsv);
    }

    /// The selection as the game can store it (opaque), which is what it stands for from now on.
    fn rounded(&mut self) -> u32 {
        let rgba = from_float(self.rgb());
        self.of = Some(rgba & 0x00ff_ffff);
        rgba
    }
}

/// A row of three fields, together as wide as the picker, for `values` (each 0..=1) shown as 0
/// to `max`. `formats` are printf formats. Only the field that is edited changes its value.
fn fields(ui: &Ui, id: &str, values: &mut [f32; 3], formats: [&str; 3], max: [f32; 3]) -> bool {
    let _id = ui.push_id(id);
    // SAFETY: the style is only read here.
    let gap = unsafe { ui.style() }.item_inner_spacing[0];
    let width = (PICKER_WIDTH - 2.0 * gap) / 3.0;
    let mut changed = false;
    for (i, value) in values.iter_mut().enumerate() {
        if i > 0 {
            ui.same_line_with_spacing(0.0, gap);
        }
        ui.set_next_item_width(width);
        let mut shown = *value * max[i];
        let edited = Drag::new(["##0", "##1", "##2"][i])
            .range(0.0, max[i])
            .speed(max[i] / 200.0)
            .display_format(formats[i])
            .flags(SliderFlags::ALWAYS_CLAMP)
            .build(ui, &mut shown);
        if edited {
            *value = shown / max[i];
            changed = true;
        }
    }
    changed
}

/// Row of clickable swatches. Returns `(index, right_click)` for a clicked swatch.
fn swatches(ui: &Ui, id: &str, colours: &[u32], current: u32, tip: &str) -> Option<(usize, bool)> {
    let mut clicked = None;
    for (i, &c) in colours.iter().enumerate() {
        if i % SWATCHES_PER_ROW != 0 {
            ui.same_line_with_spacing(0.0, 3.0);
        }
        let selected = c & 0x00ff_ffff == current & 0x00ff_ffff;
        let border = selected.then(|| ui.push_style_var(hudhook::imgui::StyleVar::FrameBorderSize(2.0)));
        if ui.color_button_config(format!("##{id}{i}"), to_float(c)).tooltip(false).border(selected).size([24.0, 24.0]).build() {
            clicked = Some((i, false));
        }
        drop(border);
        if ui.is_item_clicked_with_button(MouseButton::Right) {
            clicked = Some((i, true));
        }
        if ui.is_item_hovered() {
            ui.tooltip_text(format!("{} {}\n{}", i + 1, hex(c), tr(tip)));
        }
    }
    clicked
}

pub struct EditorPaintTweak {
    /// Write the custom palette to our config, and apply it from there.
    save_palette: bool,
    /// Palette read from the config, waiting for an editor to apply it to.
    pending: Option<Vec<u32>>,
    /// Last palette seen in the game (what Save Config writes).
    last_palette: Vec<u32>,
    /// Show RGB in percent instead of 0 to 255.
    rgb_percent: bool,
    /// Show HSV in degrees and percent instead of 0 to 255.
    hsv_degrees: bool,
    selection: Selection,
    /// A square with a hue bar, or a hue wheel with a triangle.
    shape: ColorPickerMode,
}

impl TweakConfig for EditorPaintTweak {
    const CONFIG_ID: &'static str = "editor_paint_tweak";
}

impl Tweak for EditorPaintTweak {
    fn new(builder: &mut super::TweakBuilder) -> anyhow::Result<Self>
    where
        Self: Sized,
    {
        builder.set_category(Some("Editor"));

        // FUN_140803910: set the editor's paint colour
        let addr = aob::SET_PAINT_COLOR.find(builder.region)?;
        // SAFETY: the pattern matches the entry of the paint colour setter.
        unsafe { SET_PAINT_COLOR_FN.set(addr) };

        Ok(Self {
            save_palette: false,
            pending: None,
            last_palette: Vec::new(),
            rgb_percent: false,
            hsv_degrees: false,
            selection: Selection::default(),
            shape: ColorPickerMode::HueBar,
        })
    }

    fn constant_render(&mut self, _ui: &Ui) -> anyhow::Result<()> {
        unsafe {
            let Some(editor) = paint_editor() else { return Ok(()) };
            let Some(slots) = palette_slots(editor) else { return Ok(()) };
            if let Some(colours) = self.pending.take() {
                for (i, &c) in colours.iter().enumerate().take(slots.len()) {
                    set_palette_slot(editor, &slots, i, c);
                }
            }
            self.last_palette = slots.iter().map(|&s| rd(s)).collect();
        }
        Ok(())
    }

    fn render_tool(&mut self, ui: &Ui, tool: EditorTool) -> anyhow::Result<()> {
        if tool != EditorTool::PaintColor {
            return Ok(());
        }
        let Some(editor) = (unsafe { paint_editor() }) else {
            ui.text_disabled(tr("Open the vehicle editor to pick its paint colour."));
            self.palette_option(ui);
            return Ok(());
        };

        let rgba: u32 = unsafe { rd(editor + editor::off::ED_PAINT_COLOR) };
        if let Some(new) = self.picker(ui, rgba) {
            if new & 0x00ff_ffff != rgba & 0x00ff_ffff {
                // keep the alpha the editor had
                unsafe { set_paint_color(editor, new & 0x00ff_ffff | rgba & 0xff00_0000) };
            }
        }

        if let Some(slots) = unsafe { palette_slots(editor) } {
            if let Some(_node) = ui.tree_node_config(format!("{}###Palette", tr("Palette"))).default_open(true).push() {
                let colours: Vec<u32> = slots.iter().map(|&s| unsafe { rd(s) }).collect();
                match swatches(ui, "pal", &colours, rgba, mark("Click: use. Shift + right-click: save the current colour here.")) {
                    Some((slot, false)) => unsafe { set_paint_color(editor, colours[slot]) },
                    Some((slot, true)) if ui.io().key_shift => unsafe { set_palette_slot(editor, &slots, slot, rgba) },
                    _ => {},
                }
            }
        }

        let presets = unsafe { presets(editor) };
        if !presets.is_empty() {
            if let Some(_node) = ui.tree_node_config(format!("{}###Presets", tr("Presets"))).default_open(true).push() {
                if let Some((i, false)) = swatches(ui, "pre", &presets, rgba, mark("Click: use.")) {
                    unsafe { set_paint_color(editor, presets[i]) };
                }
            }
        }

        self.palette_option(ui);
        Ok(())
    }

    fn reset_to_default(&mut self) {
        self.save_palette = false;
        self.rgb_percent = false;
        self.hsv_degrees = false;
        self.shape = ColorPickerMode::HueBar;
    }

    fn reset_to_vanilla(&mut self) {
        self.save_palette = false;
    }

    fn load_config(&mut self, value: &toml::value::Table) -> anyhow::Result<()> {
        if let Some(v) = value.get("save_palette").and_then(toml::Value::as_bool) {
            self.save_palette = v;
        }
        if let Some(v) = value.get("rgb_percent").and_then(toml::Value::as_bool) {
            self.rgb_percent = v;
        }
        if let Some(v) = value.get("hsv_degrees").and_then(toml::Value::as_bool) {
            self.hsv_degrees = v;
        }
        if let Some(v) = value.get("hue_wheel").and_then(toml::Value::as_bool) {
            self.shape = if v { ColorPickerMode::HueWheel } else { ColorPickerMode::HueBar };
        }
        self.pending = None;
        if self.save_palette {
            if let Some(list) = value.get("palette").and_then(toml::Value::as_array) {
                let colours: Vec<u32> = list.iter().filter_map(toml::Value::as_str).filter_map(parse_hex).collect();
                if !colours.is_empty() {
                    self.pending = Some(colours);
                }
            }
        }
        Ok(())
    }

    fn save_config(&mut self) -> anyhow::Result<toml::value::Table> {
        let mut map = toml::value::Table::new();
        map.insert("save_palette".to_owned(), toml::Value::Boolean(self.save_palette));
        map.insert("rgb_percent".to_owned(), toml::Value::Boolean(self.rgb_percent));
        map.insert("hsv_degrees".to_owned(), toml::Value::Boolean(self.hsv_degrees));
        map.insert("hue_wheel".to_owned(), toml::Value::Boolean(self.shape == ColorPickerMode::HueWheel));
        if self.save_palette && !self.last_palette.is_empty() {
            let list = self.last_palette.iter().map(|&c| toml::Value::String(hex(c))).collect();
            map.insert("palette".to_owned(), toml::Value::Array(list));
        }
        Ok(map)
    }
}

impl EditorPaintTweak {
    /// The popup of the colour picker that switches between its two shapes, each shown as a small
    /// picker. `ImGui`'s own popup shows the wrong colours for a picker that works in HSV.
    fn picker_popup(&mut self, ui: &Ui) {
        ui.popup(PICKER_POPUP, || {
            // SAFETY: the style is only read here.
            let gap = unsafe { ui.style() }.item_inner_spacing[0];
            let width = ui.current_font_size() * 8.0;
            let height = (width - ui.frame_height() - gap).max(1.0);
            for (id, shape) in [("bar", ColorPickerMode::HueBar), ("wheel", ColorPickerMode::HueWheel)] {
                if shape == ColorPickerMode::HueWheel {
                    ui.separator();
                }
                let _id = ui.push_id(id);
                let pos = ui.cursor_screen_pos();
                // under the picker, and first, so it is what gets the click (and closes the popup)
                if ui.selectable_config("##select").size([width, height]).build() {
                    self.shape = shape;
                }
                ui.set_cursor_screen_pos(pos);
                ui.set_next_item_width(width);
                let mut shown = self.selection.hsv;
                ui.color_picker3_config("##preview", &mut shown)
                    .input_mode(ColorEditInputMode::Hsv)
                    .mode(shape)
                    .options(false)
                    .inputs(false)
                    .side_preview(false)
                    .build();
            }
        });
    }

    /// The colour wheel, the preview, the rows of numbers and their unit toggles. `rgba` is the
    /// game's colour. Returns the colour (opaque) to give the game if the selection was edited.
    fn picker(&mut self, ui: &Ui, rgba: u32) -> Option<u32> {
        self.selection.sync(rgba);

        // in HSV, ImGui edits the values as they are instead of converting from and to RGB
        ui.set_next_item_width(PICKER_WIDTH);
        let mut changed = ui
            .color_picker3_config("##paint_color", &mut self.selection.hsv)
            .input_mode(ColorEditInputMode::Hsv)
            .mode(self.shape)
            .options(false)
            .inputs(false)
            .side_preview(false)
            .build();
        if ui.is_item_hovered() && ui.is_mouse_released(MouseButton::Right) {
            ui.open_popup(PICKER_POPUP);
        }

        // SAFETY: the style is only read here.
        ui.same_line_with_spacing(0.0, unsafe { ui.style() }.item_inner_spacing[0]);
        let square = ui.frame_height();
        ui.color_button_config("##game_color", to_float(rgba)).tooltip(false).size([square * 3.0, square * 2.0]).build();
        if ui.is_item_hovered() {
            ui.tooltip_text(format!("{}\n{}", hex(rgba), tr("Ingame color")));
        }

        self.picker_popup(ui);

        let (formats, max) = if self.rgb_percent {
            (["R:%.1f%%", "G:%.1f%%", "B:%.1f%%"], [100.0; 3])
        } else {
            (["R:%.1f", "G:%.1f", "B:%.1f"], [255.0; 3])
        };
        let mut rgb = self.selection.rgb();
        if fields(ui, "rgb", &mut rgb, formats, max) {
            self.selection.set_rgb(rgb);
            changed = true;
        }

        let (formats, max) = if self.hsv_degrees {
            (["H:%.1f°", "S:%.1f%%", "V:%.1f%%"], [360.0, 100.0, 100.0])
        } else {
            (["H:%.1f", "S:%.1f", "V:%.1f"], [255.0; 3])
        };
        changed |= fields(ui, "hsv", &mut self.selection.hsv, formats, max);

        // hex has no fractions: this is the game's colour
        let mut rgb = self.selection.rgb();
        ui.set_next_item_width(PICKER_WIDTH);
        let hex_edited = ui
            .color_edit3_config("##hex", &mut rgb)
            .display_mode(ColorEditDisplayMode::Hex)
            .small_preview(false)
            .options(false)
            .tooltip(false)
            .build();
        if hex_edited {
            self.selection.set_rgb(rgb);
            changed = true;
        }

        ui.checkbox(tr("RGB in %"), &mut self.rgb_percent);
        if ui.is_item_hovered() {
            ui.tooltip_text(tr("Show red, green and blue from 0% to 100% instead of 0 to 255."));
        }
        ui.same_line();
        ui.checkbox(tr("HSV in ° and %"), &mut self.hsv_degrees);
        if ui.is_item_hovered() {
            ui.tooltip_text(tr("Show the hue from 0° to 360°, and saturation and value from 0 to 100%,\n\
                 instead of 0 to 255."));
        }
        changed.then(|| self.selection.rounded())
    }

    fn palette_option(&mut self, ui: &Ui) {
        ui.checkbox(tr("Save palette to config"), &mut self.save_palette);
        if ui.is_item_hovered() {
            ui.tooltip_text(
                tr("Save Config also writes the editor's custom palette (as #RRGGBB) to\n\
                 swQolSuite.toml, and loading the config (at startup or with Load Config)\n\
                 loads the last saved pallet.\n"),
            );
        }
        if self.pending.is_some() {
            ui.same_line();
            ui.text_disabled(tr("(config palette waiting for the editor)"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every colour of the game's gives the same bytes back.
    #[test]
    fn selection_round_trips() {
        for r in (0..=255).step_by(5) {
            for g in (0..=255).step_by(3) {
                for b in 0..=255 {
                    let rgba = u32::from_le_bytes([r, g, b, 0xff]);
                    let mut selection = Selection::default();
                    selection.sync(rgba);
                    assert!(selection.hsv.iter().all(|v| (0.0..=1.0).contains(v)), "{:?}", selection.hsv);
                    assert_eq!(selection.rounded(), rgba, "{:?}", selection.hsv);
                }
            }
        }
    }

    /// Dragging through saturation and value, with the game reading back its rounded colour every
    /// frame, never moves the hue or rounds the rest.
    #[test]
    fn selection_survives_rounding() {
        let mut selection = Selection { hsv: [0.123, 1.0, 1.0], of: None };
        for step in 0..=1000_u16 {
            let (s, v) = (f32::from(step) / 1000.0, 1.0 - f32::from(step) / 1000.0);
            (selection.hsv[1], selection.hsv[2]) = (s, v);
            let game = selection.rounded();
            selection.sync(game);
            assert!(selection.hsv.iter().zip([0.123, s, v]).all(|(a, b)| a.to_bits() == b.to_bits()));
        }
    }

    /// A colour set elsewhere replaces the selection; a grey keeps the hue, black the saturation.
    #[test]
    fn selection_follows_the_game() {
        let mut selection = Selection { hsv: [0.5, 0.3, 0.1], of: None };
        selection.sync(0xff80_8080);
        assert_eq!(selection.hsv, [0.5, 0.0, 128.0 / 255.0]);
        selection.hsv[1] = 0.3;
        selection.sync(0xff00_0000);
        assert_eq!(selection.hsv, [0.5, 0.3, 0.0]);
        selection.sync(0xffff_0000);
        assert_eq!(selection.hsv, [4.0 / 6.0, 1.0, 1.0]);
    }
}
