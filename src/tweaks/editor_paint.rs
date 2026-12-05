//! Editor Tools "Paint Color": a colour picker and palette bound to the vehicle editor's paint
//! colour.
//!
//! The editor keeps the current paint colour at `editor+0x8b0` as RGBA bytes
//! (`r | g << 8 | b << 16 | a << 24`, alpha 0xff). `FUN_140803910(editor, rgba, keep_sliders,
//! clear_flag)` is the game's setter: it writes `+0x8b0`/`+0x8b4`, the paint button's colour
//! (`interface+0x68 -> +0x78 -> +0x68`) and, unless `keep_sliders`, the R/G/B sliders in the paint
//! slider shelf (`interface+0x68 -> +0x90 -> +0x88/+0x90/+0x98`). Every frame, while that shelf
//! is open, the editor rebuilds the colour from those sliders, so writing `+0x8b0` alone would be
//! undone; calling the setter with `keep_sliders = false` keeps everything in step.
//!
//! Palettes:
//! - Preset colours: `ring<u32>` inline in the editor at `+0x20d8`, added to the paint box as
//!   swatches when the editor opens (`0x1407d1cc3`). Read-only here.
//! - Custom palette: `[editor+0xe60]` points at a `ring<u32>` in the editor settings block (next
//!   to the camera/paint-mode settings), at most 35 slots shown. Its swatches are the slider
//!   shelf's buttons (`shelf+0xb0` ring); each has its slot index at `+0x70`, colour at `+0x68`
//!   and a child swatch with the colour at `+0x60`. Saving a slot (`0x1408022e6`) is
//!   `palette[i] = colour` plus `FUN_140618a50`, which updates that button.

use crate::i18n::{mark, tr, tr1};
use hudhook::imgui::{MouseButton, Ui};
use crate::internals::aob;

use super::editor_overlay::current_editor;
use super::{EditorTool, Tweak, TweakConfig};
use crate::internals::editor;
use crate::internals::paint_ui::{self, palette_slots, presets, set_palette_slot};
use crate::mem::{rd, FnSlot};

const SWATCHES_PER_ROW: usize = 7;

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

        Ok(Self { save_palette: false, pending: None, last_palette: Vec::new() })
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
        let [red, green, blue, alpha] = rgba.to_le_bytes();
        let mut colour = [red, green, blue].map(|c| f32::from(c) / 255.0);

        let node = ui.tree_node_config(format!("{}###Color Wheel & Palettes", tr("Color Wheel & Palettes"))).default_open(true).push();
        // current colour, visible while collapsed too
        ui.same_line();
        ui.color_button_config("##paint_current", to_float(rgba)).tooltip(false).size([18.0, 18.0]).build();
        if ui.is_item_hovered() {
            ui.tooltip_text(tr1("Current paint colour {}", hex(rgba)));
        }
        if let Some(_node) = node {
            ui.set_next_item_width(200.0);
            let changed = ui.color_picker3_config("##paint_color", &mut colour).display_rgb(true).display_hex(true).build();
            if changed {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let [r, g, b] = colour.map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8);
                let new = u32::from_le_bytes([r, g, b, alpha]);
                if new != rgba {
                    unsafe { set_paint_color(editor, new) };
                }
            }

            if let Some(slots) = unsafe { palette_slots(editor) } {
                ui.text(tr("Palette"));
                let colours: Vec<u32> = slots.iter().map(|&s| unsafe { rd(s) }).collect();
                match swatches(ui, "pal", &colours, rgba, mark("Click: use. Shift + right-click: save the current colour here.")) {
                    Some((slot, false)) => unsafe { set_paint_color(editor, colours[slot]) },
                    Some((slot, true)) if ui.io().key_shift => unsafe { set_palette_slot(editor, &slots, slot, rgba) },
                    _ => {},
                }
            }

            let presets = unsafe { presets(editor) };
            if !presets.is_empty() {
                ui.text(tr("Presets"));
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
    }

    fn reset_to_vanilla(&mut self) {
        self.save_palette = false;
    }

    fn load_config(&mut self, value: &toml::value::Table) -> anyhow::Result<()> {
        if let Some(v) = value.get("save_palette").and_then(toml::Value::as_bool) {
            self.save_palette = v;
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
        if self.save_palette && !self.last_palette.is_empty() {
            let list = self.last_palette.iter().map(|&c| toml::Value::String(hex(c))).collect();
            map.insert("palette".to_owned(), toml::Value::Array(list));
        }
        Ok(map)
    }
}

impl EditorPaintTweak {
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
