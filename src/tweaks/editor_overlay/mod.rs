//! Workbench overlays: things drawn over the vehicle editor.
//!
//! Each overlay is a [`Layer`] in its own module:
//! - [`pipe_network`]: pipe networks (torque and fluid) exactly as the game builds them when the
//!   vehicle spawns, including stretched / non-orthonormal (XML-edited) components,
//! - [`coupling_network`]: modular-engine coupling links,
//! - [`placement_helper`]: the placement ghost's local axes (the rows of its rotation matrix),
//!   the voxels it will occupy and where each of its ports reaches,
//! - [`invisible_blocks`]: components whose `r` matrix collapses them onto a line or a point, so
//!   the game draws nothing for them,
//! - [`compartment`]: the compartment the camera is in, and the holes that keep it from sealing,
//! - [`drag_glitch`]: bodies whose outer skin the game only partly finds (no drag, buoyancy or
//!   working compartments on the rest).
//!
//! This module is what they share: the tweak that owns them ([`EditorOverlayTweak`]), which
//! tracks the editor, snapshots the vehicle once for all of them and draws them through one
//! [`Painter`]; and the option checkboxes. The drawing itself ([`crate::overlay`]) knows nothing
//! about the editor.
//!
//! The layers re-implement game logic from stormworks64.exe 1.15.27, so the rules and offsets
//! are documented in `private/docs/connections.typ` (not public). Short version:
//! - a component's local point `l` lands at voxel `Mᵀ·l + pos` (`M` = the XML `r` matrix,
//!   row-major). Nothing is normalised, so a stretched direction reaches further.
//! - pipe networks: `FUN_1404a3890`, couplings: `FUN_1404b5bb0`.
//!
//! To add an overlay: a module with its [`Opt`]s, a [`Group`] and a [`Layer`], listed in
//! [`EditorOverlayTweak::new`].

// vector maths reads better with x/y/z/a/b names
#![allow(clippy::many_single_char_names, clippy::similar_names)]
#![allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::too_many_lines)]

pub mod compartment;
pub mod coupling_network;
pub mod drag_glitch;
pub mod invisible_blocks;
pub mod pipe_network;
pub mod placement_helper;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

use hudhook::imgui::Ui;

use super::settings::{translated_label, translated_tooltip};
use super::{now_ms, Defaults, EditSection, EditorTool, Tweak, TweakConfig};
use crate::i18n::{tr, tr1};
use crate::internals::rtti;
use crate::internals::vehicle::{component_count, read_bodies, BodySnap, DefInfo, V3};
use crate::internals::{aob, editor};
use crate::mem::{ok, FnSlot};
use crate::overlay::{Camera, Painter};

// ---------------------------------------------------------------------------------------
// options

/// A display option. The overlays draw their own checkboxes (instead of using builder toggles)
/// so each overlay's options can sit in a tab of their own.
pub(crate) struct Opt {
    key: &'static str,
    label: &'static str,
    tooltip: &'static str,
    defaults: Defaults<bool>,
    value: AtomicBool,
}

impl Opt {
    pub(crate) const fn new(
        key: &'static str,
        label: &'static str,
        defaults: Defaults<bool>,
        tooltip: &'static str,
    ) -> Self {
        Self { key, label, tooltip, defaults, value: AtomicBool::new(defaults.default) }
    }

    /// Sub-option: on by default, and "vanilla" doesn't matter since the parent is off then.
    pub(crate) const fn sub(key: &'static str, label: &'static str, tooltip: &'static str) -> Self {
        Self::new(key, label, Defaults::new(true, true), tooltip)
    }

    pub(crate) fn get(&self) -> bool {
        self.value.load(Ordering::Acquire)
    }

    fn set(&self, v: bool) {
        self.value.store(v, Ordering::Release);
    }

    fn render(&self, ui: &Ui) {
        let mut v = self.get();
        if ui.checkbox(translated_label(self.label), &mut v) {
            self.set(v);
        }
        if ui.is_item_hovered() {
            ui.tooltip_text(translated_tooltip(self.tooltip, &self.defaults));
        }
    }
}

/// An overlay's options, as the UI shows them.
pub(crate) struct Group {
    /// Name of the overlay's tab in the overlay settings.
    pub tab: &'static str,
    /// The overlay's on/off toggle.
    pub show: &'static Opt,
    /// What the overlay's settings tab lists.
    pub options: &'static [&'static Opt],
}

impl Group {
    fn opts(&self) -> impl Iterator<Item = &'static Opt> {
        std::iter::once(self.show).chain(self.options.iter().copied())
    }
}

// ---------------------------------------------------------------------------------------
// layers

/// Component definitions read so far, by address (`None`: couldn't be read).
pub(crate) type DefCache = HashMap<usize, Option<Arc<DefInfo>>>;

/// What a [`Layer`] gets to draw a frame with.
pub(crate) struct Frame<'a> {
    /// The live editor.
    pub editor: usize,
    /// The vehicle, as of the last [`Layer::rebuild`].
    pub bodies: &'a [BodySnap],
    pub painter: &'a Painter,
    pub ui: &'a Ui,
    pub defs: &'a mut DefCache,
}

/// One editor overlay.
pub(crate) trait Layer: Send + Sync {
    /// The overlay's toggle and options.
    fn group(&self) -> &'static Group;

    /// Whether the overlay is to be drawn this frame.
    ///
    /// # Safety
    /// `editor` must be a live editor.
    unsafe fn shown(&self, _editor: usize) -> bool {
        self.group().show.get()
    }

    /// Works out what the overlay shows of the vehicle. Called when the vehicle changed (and
    /// every so often regardless), and with no bodies when the editor is gone.
    ///
    /// # Safety
    /// `bodies` must have just been read from a live editor: a layer may read more about the
    /// components from the game.
    unsafe fn rebuild(&mut self, _bodies: &[BodySnap]) {}

    /// Records the overlay's shapes into `frame.painter`. `frame.bodies` is what the last
    /// [`rebuild`](Self::rebuild) got.
    ///
    /// # Safety
    /// `frame.editor` must be a live editor.
    unsafe fn draw(&mut self, frame: &mut Frame);

    /// `ImGui` windows and tooltips for what [`draw`](Self::draw) found; called after it, once
    /// the shapes are on screen.
    fn after_draw(&mut self, _ui: &Ui) {}
}

/// Arrow from voxel `from` of `body` along `step` (in voxels), `len` = fraction of the step.
pub(crate) fn voxel_arrow(p: &Painter, body: &BodySnap, from: V3, step: V3, len: f64, col: [f32; 4], thickness: f32) {
    let f = [f64::from(from[0]), f64::from(from[1]), f64::from(from[2])];
    let t = [
        f[0] + f64::from(step[0]) * len,
        f[1] + f64::from(step[1]) * len,
        f[2] + f64::from(step[2]) * len,
    ];
    p.arrow(body.to_world(f), body.to_world(t), col, thickness);
}

// ---------------------------------------------------------------------------------------
// the editor

/// Editor camera update (`FUN_1407f39e0`, RCX = editor), called from the editor's per-frame
/// method (`c_game_state_vehicle_editor` slot 6). That method returns early before it on some
/// frames, so it doesn't run every frame; it's only used to learn the editor pointer and
/// whether the editor is in use.
type CameraUpdateFn = extern "system" fn(usize, usize, usize);
static CAMERA_UPDATE_FN: FnSlot<CameraUpdateFn> = FnSlot::new();
static EDITOR: AtomicUsize = AtomicUsize::new(0);
/// [`now_ms`] of the last camera update
static EDITOR_SEEN_MS: AtomicU64 = AtomicU64::new(0);
static FRAME: AtomicU64 = AtomicU64::new(0);
/// How long after the last camera update the editor still counts as in use. Long enough to
/// ride out frames where the camera update is skipped (which used to make the windows
/// blink and close open dropdowns); destruction is handled by the destructor hook.
const EDITOR_TIMEOUT_MS: u64 = 500;
/// The layers are rebuilt at least this often (in frames), in case the vehicle changed
/// without its component count changing.
const REBUILD_FRAMES: u64 = 30;

extern "system" fn camera_update_hook(editor: usize, a2: usize, a3: usize) {
    CAMERA_UPDATE_FN.get()(editor, a2, a3);
    EDITOR.store(editor, Ordering::Release);
    EDITOR_SEEN_MS.store(now_ms(), Ordering::Release);
}

/// Called by the shared editor destructor hook (`editor_destructor.rs`), so a freed editor
/// is never read.
pub(crate) fn on_editor_destroyed(editor: usize) {
    let _ = EDITOR.compare_exchange(editor, 0, Ordering::AcqRel, Ordering::Acquire);
}

/// The live `c_game_state_vehicle_editor`, if it exists and was updated recently.
/// (Captured by this tweak's hooks, so it works whenever this tweak is loaded.)
pub(crate) fn current_editor() -> Option<usize> {
    let editor = EDITOR.load(Ordering::Acquire);
    let age = now_ms().saturating_sub(EDITOR_SEEN_MS.load(Ordering::Acquire));
    (ok(editor) && age <= EDITOR_TIMEOUT_MS).then_some(editor)
}

const HIDE_IN_MENUS_DEFAULTS: Defaults<bool> = Defaults::new(true, false);
static HIDE_IN_MENUS: AtomicBool = AtomicBool::new(HIDE_IN_MENUS_DEFAULTS.default);
const HIDE_IN_LOGIC_DEFAULTS: Defaults<bool> = Defaults::new(true, false);
static HIDE_IN_LOGIC: AtomicBool = AtomicBool::new(HIDE_IN_LOGIC_DEFAULTS.default);

/// Whether the suite's editor windows and overlays are to stay out of the way: a menu, a dialog
/// or the inventory is over the editor's 3D view (and the option to hide then is on).
///
/// # Safety
/// `editor` must be a live editor.
pub(crate) unsafe fn hidden_by_menu(editor: usize) -> bool {
    HIDE_IN_MENUS.load(Ordering::Acquire) && editor::view(editor).is_some_and(|v| v.covered())
}

/// Whether the overlays drawn over the vehicle are to be left out this frame.
///
/// # Safety
/// `editor` must be a live editor.
unsafe fn layers_hidden(editor: usize) -> bool {
    let Some(view) = editor::view(editor) else { return false };
    (HIDE_IN_MENUS.load(Ordering::Acquire) && view.covered())
        || (HIDE_IN_LOGIC.load(Ordering::Acquire) && view.mode == editor::MODE_LOGIC)
}

/// The editor's camera, for a viewport of `size` pixels.
///
/// # Safety
/// `editor` must be a live editor.
pub(crate) unsafe fn editor_camera(editor: usize, size: [f32; 2]) -> Camera {
    let cam = editor::camera(editor);
    Camera::new(cam.pos, cam.fwd, cam.up, cam.right, cam.fov, size)
}

// ---------------------------------------------------------------------------------------

/// Index into `EditorOverlayTweak::layers` of each layer, in the order they're drawn (later
/// ones on top). The list itself is in the order the UI shows them.
const DRAW_ORDER: [usize; 6] = [4, 0, 1, 3, 5, 2];

pub struct EditorOverlayTweak {
    camera_detour: crate::mem::Hook<CameraUpdateFn>,

    layers: [Box<dyn Layer>; 6],
    /// The editor `bodies` was read from; 0 for none.
    editor: usize,
    bodies: Vec<BodySnap>,
    component_count: usize,
    defs: DefCache,
    last_rebuild: u64,
}

impl TweakConfig for EditorOverlayTweak {
    // the tweak's name from before the overlays were split up, kept so saved settings carry over
    const CONFIG_ID: &'static str = "connection_overlay_tweak";
}

impl EditorOverlayTweak {
    fn opts(&self) -> impl Iterator<Item = &'static Opt> + '_ {
        self.layers.iter().flat_map(|layer| layer.group().opts())
    }

    /// Re-reads the vehicle of `editor` for every layer.
    ///
    /// # Safety
    /// `editor` must be a live editor.
    unsafe fn rebuild(&mut self, editor: usize, count: usize) {
        self.bodies = read_bodies(editor, &mut self.defs);
        self.editor = editor;
        self.component_count = count;
        for layer in &mut self.layers {
            layer.rebuild(&self.bodies);
        }
    }

    /// Drops everything read from the editor.
    fn forget_editor(&mut self) {
        self.editor = 0;
        self.bodies.clear();
        self.component_count = 0;
        self.defs.clear();
        self.last_rebuild = 0;
        for layer in &mut self.layers {
            // SAFETY: there are no bodies, so nothing for the layer to follow.
            unsafe { layer.rebuild(&[]) };
        }
    }
}

impl Tweak for EditorOverlayTweak {
    fn new(builder: &mut super::TweakBuilder) -> anyhow::Result<Self>
    where
        Self: Sized,
    {
        builder.set_category(Some("Editor"));
        // the layers ask components for their class
        rtti::set_image(builder.region.start_address, builder.region.start_address + builder.region.size);

        // Editor camera update, up to (not including) the `CMP byte [RCX+0xe52]`
        // that the camera speed tweak patches.
        let addr = aob::EDITOR_CAMERA_UPDATE.find(builder.region)?;

        // SAFETY: the pattern matches the entry of the editor's camera update.
        let camera_detour = unsafe { CAMERA_UPDATE_FN.hook(addr, camera_update_hook)? };

        builder
            .toggle("Hide Placement Axes While Painting", placement_helper::HIDE_WHILE_PAINTING_DEFAULTS)
            .section(EditSection::Overlays)
            .tooltip(
                "Hides the Placement Axes overlay (and its transform window) while the\n\
                 editor is in paint mode.",
            )
            .config_key("hide_axes_while_painting")
            .on_value_changed(|v| placement_helper::HIDE_WHILE_PAINTING.store(v, Ordering::Release))
            .build()?;

        builder
            .toggle("Hide Overlays Behind Menus", HIDE_IN_MENUS_DEFAULTS)
            .section(EditSection::Overlays)
            .tooltip(
                "Hides the overlays and the component properties window while the vehicle\n\
                 browser, the save menu, a dialog or the inventory is open.",
            )
            .config_key("hide_overlays_in_menus")
            .on_value_changed(|v| HIDE_IN_MENUS.store(v, Ordering::Release))
            .build()?;

        builder
            .toggle("Hide Overlays In Logic View", HIDE_IN_LOGIC_DEFAULTS)
            .section(EditSection::Overlays)
            .tooltip("Hides the overlays while the editor is in logic view.")
            .config_key("hide_overlays_in_logic")
            .on_value_changed(|v| HIDE_IN_LOGIC.store(v, Ordering::Release))
            .build()?;

        // clears EDITOR when the editor is freed; shared with transform_edit
        super::editor_destructor::acquire(builder.region)?;
        crate::keybinds::register(&[&compartment::TOGGLE_KEY]);

        Ok(Self {
            camera_detour,
            // in the order the UI lists them; see DRAW_ORDER
            layers: [
                Box::<pipe_network::PipeNetwork>::default(),
                Box::<coupling_network::CouplingNetwork>::default(),
                Box::<placement_helper::PlacementHelper>::default(),
                Box::<invisible_blocks::InvisibleBlocks>::default(),
                Box::<compartment::CompartmentView>::default(),
                Box::<drag_glitch::DragGlitchView>::default(),
            ],
            editor: 0,
            bodies: Vec::new(),
            component_count: 0,
            defs: HashMap::new(),
            last_rebuild: 0,
        })
    }

    fn uninit(&mut self) -> anyhow::Result<()> {
        unsafe { self.camera_detour.disable()? };
        super::editor_destructor::release()?;
        EDITOR.store(0, Ordering::Release);
        Ok(())
    }

    fn render_tool(&mut self, ui: &Ui, tool: EditorTool) -> anyhow::Result<()> {
        match tool {
            EditorTool::Overlays => {
                for layer in &self.layers {
                    layer.group().show.render(ui);
                }
            },
            EditorTool::OverlaySettings => {
                if let Some(_bar) = ui.tab_bar("##overlay_settings") {
                    for group in self.layers.iter().map(|layer| layer.group()) {
                        if let Some(_tab) = ui.tab_item(translated_label(group.tab)) {
                            if !group.show.get() {
                                ui.text_disabled(tr1("{} overlay is off.", tr(group.show.label)));
                            }
                            ui.disabled(!group.show.get(), || {
                                for opt in group.options {
                                    opt.render(ui);
                                }
                            });
                        }
                    }
                }
            },
            _ => {},
        }
        Ok(())
    }

    fn reset_to_default(&mut self) {
        for opt in self.opts() {
            opt.set(opt.defaults.default);
        }
    }

    fn reset_to_vanilla(&mut self) {
        for opt in self.opts() {
            opt.set(opt.defaults.vanilla);
        }
    }

    fn load_config(&mut self, value: &toml::value::Table) -> anyhow::Result<()> {
        for opt in self.opts() {
            if let Some(v) = value.get(opt.key).and_then(toml::Value::as_bool) {
                opt.set(v);
            }
        }
        Ok(())
    }

    fn save_config(&mut self) -> anyhow::Result<toml::value::Table> {
        Ok(self.opts().map(|opt| (opt.key.to_owned(), toml::Value::Boolean(opt.get()))).collect())
    }

    fn constant_render(&mut self, ui: &Ui) -> anyhow::Result<()> {
        let frame = FRAME.fetch_add(1, Ordering::AcqRel) + 1;
        compartment::poll_key(ui);

        let Some(editor) = current_editor() else {
            if self.editor != 0 {
                self.forget_editor();
            }
            return Ok(());
        };
        // SAFETY: `current_editor` only gives a live editor.
        if unsafe { layers_hidden(editor) } {
            return Ok(());
        }
        // SAFETY: as above.
        let shown = self.layers.each_ref().map(|layer| unsafe { layer.shown(editor) });
        if !shown.contains(&true) {
            return Ok(());
        }

        // SAFETY: `editor` is live (see above), which is all the calls below ask for.
        unsafe {
            if self.editor != editor {
                self.forget_editor();
            }
            let count = component_count(editor);
            if self.editor != editor || count != self.component_count || frame - self.last_rebuild > REBUILD_FRAMES {
                self.rebuild(editor, count);
                self.last_rebuild = frame;
            }

            let painter = Painter::new(editor_camera(editor, ui.io().display_size));
            {
                let mut frame = Frame { editor, bodies: &self.bodies, painter: &painter, ui, defs: &mut self.defs };
                for i in DRAW_ORDER.into_iter().filter(|&i| shown[i]) {
                    self.layers[i].draw(&mut frame);
                }
            }
            let dropped = painter.flush(ui);
            for i in DRAW_ORDER.into_iter().filter(|&i| shown[i]) {
                self.layers[i].after_draw(ui);
            }
            if dropped > 0 {
                let dl = ui.get_foreground_draw_list();
                dl.add_text(
                    [10.0, ui.io().display_size[1] - 24.0],
                    [1.0, 0.6, 0.2, 1.0],
                    tr1("Editor overlay: {} shapes not drawn (too many). Hide some overlay layers.", dropped),
                );
            }
        }

        Ok(())
    }
}
