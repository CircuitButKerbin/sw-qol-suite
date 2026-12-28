use std::{borrow::Borrow, fmt, marker::PhantomData};

use hudhook::imgui;
use memory_rs::internal::{
    injections::{Inject, Injection},
    memory_region::MemoryRegion,
};
use num_traits::ToBytes;
use serde::{Deserialize, Serialize};
use settings::{slider::SliderBuilder, toggle::ToggleBuilder, SettingUntyped};

use crate::internals::aob::Aob;

pub mod component_properties;
pub mod crt_fsopen;
pub mod dev_mode;
pub mod editor_destructor;
pub mod editor_overlay;
pub mod editor_paint;
pub mod editor_camera_speed;
pub mod editor_placement;
pub mod editor_show_hidden;
pub mod fast_loading_animations;
pub mod fast_file_lookup;
pub mod file_dialog;
pub mod fast_node_merge;
pub mod fast_path_strings;
pub mod fast_sorted_insert;
pub mod fast_translations;
pub mod fullscreen;
pub mod invalid_position_fixes;
pub mod lazy_thumbnails;
pub mod map_lag;
pub mod microcontroller_size;
pub mod missing_files;
pub mod multithreaded_loading;
pub mod optimizations;
pub mod paint_copy;
pub mod profiler;
pub mod scroll_list_culling;
pub mod settings;
pub mod mirror_fix;
pub mod transform_edit;
pub mod vanilla_bugfixes;
pub mod vehicle_file;
pub mod vehicle_properties;
pub mod workbench_thread;

/// Milliseconds since the system started (`GetTickCount64`): a cheap clock for "did this hook
/// run recently".
pub(crate) fn now_ms() -> u64 {
    // SAFETY: no preconditions.
    unsafe { winapi::um::sysinfoapi::GetTickCount64() }
}

/// Set by tweaks with their own interactive windows (shown while the main menu is closed) when
/// the window is hovered or being edited, so input doesn't also go to the game.
pub static OVERLAY_WANTS_INPUT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// [`OVERLAY_WANTS_INPUT`] for the sign paint window (each window keeps its own, so one doesn't
/// clear the other's).
pub static SIGN_PAINT_WANTS_INPUT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Preference: show the game's percentage sliders (grip `100%`) as the decimal they store
/// (`1.00`). Set by `lib.rs` every frame from the preferences.
pub static PERCENT_AS_DECIMAL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// [`OVERLAY_WANTS_INPUT`] for the vehicle properties window.
pub static VEHICLE_PROPERTIES_WANTS_INPUT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether the menu is shown this frame, for tweaks whose window shows both with it and without.
pub static MENU_SHOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Set while a swQolSuite modal (e.g. a disclaimer) is open: all input goes to it, not the game.
pub static MODAL_WANTS_INPUT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Sections of the main window's "Editor Tools" tab and of the windows opened from it (Overlays,
/// Overlay Settings, Paint Color). They are laid out by `lib.rs`; each tweak
/// draws the sections it owns from `Tweak::render_tool`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorTool {
    /// Rotation matrix of the component being placed.
    PlacementTransform,
    /// Contents of the "Camera Speed" node.
    CameraSpeed,
    /// The overlay on/off checkboxes.
    Overlays,
    /// Contents of the "Overlay Settings" window.
    OverlaySettings,
    /// The paint colour picker.
    PaintColor,
    /// The button that opens the sign paint window (the tweak draws the window itself).
    PaintCopy,
    /// Loading a vehicle from a file anywhere on disk.
    VehicleFile,
}

/// The sections of the "Edit Tweaks" tab, in the order they're shown. Settings pick theirs with
/// `.section(..)` on their builder; ones without go under "Other".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditSection {
    /// Placing components: support/merge checks, hidden components.
    Placement,
    /// The placement transform and mirroring.
    Transform,
    /// Component properties.
    Properties,
    /// Microcontroller size and grid.
    Microcontroller,
    /// The editor overlays.
    Overlays,
}

impl EditSection {
    pub const ALL: [Self; 5] = [Self::Placement, Self::Transform, Self::Properties, Self::Microcontroller, Self::Overlays];

    /// The section's heading (English; translated where it's drawn).
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Placement => crate::i18n::mark("Placement"),
            Self::Transform => crate::i18n::mark("Transform"),
            Self::Properties => crate::i18n::mark("Properties"),
            Self::Microcontroller => crate::i18n::mark("Microcontroller"),
            Self::Overlays => crate::i18n::mark("Overlays"),
        }
    }
}

/// Colour of [`text_link`]s.
const LINK: [f32; 4] = [0.4, 0.7, 1.0, 1.0];

/// `label` as a link: clicking it opens `url` in the user's browser (Dear `ImGui`'s
/// `TextLinkOpenURL`, which this imgui version lacks). Underlined while the mouse is over it,
/// with the address as a tooltip.
pub fn text_link(ui: &imgui::Ui, label: &str, url: &'static str) {
    ui.text_colored(LINK, label);
    if ui.is_item_hovered() {
        let (min, max) = (ui.item_rect_min(), ui.item_rect_max());
        ui.get_window_draw_list().add_line([min[0], max[1]], [max[0], max[1]], LINK).build();
        ui.set_mouse_cursor(Some(imgui::MouseCursor::Hand));
        ui.tooltip_text(url);
    }
    if ui.is_item_clicked() {
        open_url(url);
    }
}

/// Opens a web address in the user's browser. Only `http(s)` addresses, so this can't be made
/// to run anything else.
pub fn open_url(url: &'static str) {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return;
    }
    // on a thread of its own: starting the browser can take a moment, and this is called from
    // the render thread
    let _ = crate::unload::spawn("swqols open url", move || {
        let wide = |s: &str| -> Vec<u16> { s.encode_utf16().chain([0]).collect() };
        let (verb, url) = (wide("open"), wide(url));
        // SAFETY: both strings are NUL-terminated and outlive the call.
        unsafe {
            winapi::um::shellapi::ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                url.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                winapi::um::winuser::SW_SHOWNORMAL,
            );
        }
    });
}

/// A horizontal separator with a label on its left (Dear `ImGui`'s `SeparatorText`, which this
/// imgui version lacks).
pub fn separator_text(ui: &imgui::Ui, label: &str) {
    ui.spacing();
    ui.text_disabled(label);
    ui.same_line();
    let [x, y] = ui.cursor_screen_pos();
    let right = ui.window_pos()[0] + ui.window_content_region_max()[0];
    let mid = y + ui.text_line_height() * 0.5;
    let colour = ui.style_color(imgui::StyleColor::Separator);
    ui.get_window_draw_list().add_line([x, mid], [right.max(x + 40.0), mid], colour).build();
    ui.new_line();
}

pub trait TweakConfig {
    const CONFIG_ID: &'static str;
}

pub trait Tweak {
    fn new(builder: &mut TweakBuilder) -> anyhow::Result<Self>
    where
        Self: Sized;

    fn uninit(&mut self) -> anyhow::Result<()> {
        Ok(())
    }

    fn render(&mut self, _ui: &hudhook::imgui::Ui) -> anyhow::Result<()> {
        Ok(())
    }

    /// Draw this tweak's part of an "Editor Tools" section (most tweaks have none).
    fn render_tool(&mut self, _ui: &hudhook::imgui::Ui, _tool: EditorTool) -> anyhow::Result<()> {
        Ok(())
    }

    fn constant_render(&mut self, _ui: &hudhook::imgui::Ui) -> anyhow::Result<()> {
        Ok(())
    }

    fn reset_to_default(&mut self) {}
    fn reset_to_vanilla(&mut self) {}

    fn load_config(&mut self, _value: &toml::value::Table) -> anyhow::Result<()> {
        Ok(())
    }

    fn save_config(&mut self) -> anyhow::Result<toml::value::Table> {
        Ok(toml::value::Table::default())
    }
}

/// What [`Member::attach`] returns: the member, and the toggle with the member's patches added.
pub type Attached<'b, 'r, T> = anyhow::Result<(T, ToggleBuilder<'b, 'r>)>;

/// A tweak without a toggle of its own: one of several that a single toggle switches together
/// (see `optimizations.rs`).
pub trait Member: Sized {
    /// Finds the code the tweak patches, and adds what switches it (injections, detours, a
    /// listener) to `toggle`.
    fn attach<'b, 'r>(toggle: ToggleBuilder<'b, 'r>) -> Attached<'b, 'r, Self>;

    /// Further settings of the tweak's own (sliders), added below the toggle.
    fn settings(_builder: &mut TweakBuilder) -> anyhow::Result<()> {
        Ok(())
    }

    fn uninit(&mut self) -> anyhow::Result<()> {
        Ok(())
    }

    fn constant_render(&mut self, _ui: &hudhook::imgui::Ui) -> anyhow::Result<()> {
        Ok(())
    }
}

pub struct TweakWrapper {
    inner: Box<dyn Tweak + Send + Sync>,
    settings: Vec<Box<dyn SettingUntyped + Send + Sync>>,
    category: Option<String>,
    title: String,
}

impl TweakWrapper {
    pub fn new<T: Tweak + TweakConfig + Send + Sync + 'static>(region: &MemoryRegion) -> anyhow::Result<Self> {
        let mut builder = TweakBuilder { region, settings: vec![], category: None };

        let tw = T::new(&mut builder)?;

        Ok(Self {
            inner: Box::new(tw),
            settings: builder.settings,
            category: builder.category,
            title: T::CONFIG_ID.to_owned()
        })
    }

    pub fn uninit(&mut self) -> anyhow::Result<()> {
        self.inner.uninit()
    }

    #[must_use]
    pub fn category(&self) -> &Option<String> {
        &self.category
    }

    #[must_use]
    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn render(&mut self, ui: &hudhook::imgui::Ui) -> anyhow::Result<()> {
        for t in &mut self.settings {
            t.render(ui)?;
        }
        self.inner.render(ui)?;

        Ok(())
    }

    /// Whether any of this tweak's settings are in `section` (`None`: in no section).
    #[must_use]
    pub fn has_section(&self, section: Option<EditSection>) -> bool {
        self.settings.iter().any(|s| s.section() == section)
    }

    /// The settings in `section` (`None`: those in no section, followed by the tweak's own UI).
    pub fn render_section(&mut self, ui: &hudhook::imgui::Ui, section: Option<EditSection>) -> anyhow::Result<()> {
        for t in self.settings.iter_mut().filter(|s| s.section() == section) {
            t.render(ui)?;
        }
        if section.is_none() {
            self.inner.render(ui)?;
        }

        Ok(())
    }

    pub fn render_tool(&mut self, ui: &hudhook::imgui::Ui, tool: EditorTool) -> anyhow::Result<()> {
        self.inner.render_tool(ui, tool)
    }

    pub fn constant_render(&mut self, ui: &hudhook::imgui::Ui) -> anyhow::Result<()> {
        self.inner.constant_render(ui)
    }

    pub fn reset_to_default(&mut self) -> anyhow::Result<()> {
        for t in &mut self.settings {
            t.reset_to_default()?;
        }
        self.inner.reset_to_default();

        Ok(())
    }

    pub fn reset_to_vanilla(&mut self) -> anyhow::Result<()> {
        for t in &mut self.settings {
            t.reset_to_vanilla()?;
        }
        self.inner.reset_to_vanilla();

        Ok(())
    }

    pub fn load_config(&mut self, value: &toml::value::Table) -> anyhow::Result<()> {
        for setting in &mut self.settings {
            setting.load_config(value)?;
        }

        self.inner.load_config(value)
    }

    pub fn save_config(&mut self) -> anyhow::Result<toml::value::Table> {
        let mut config = self.inner.save_config()?;

        for setting in &self.settings {
            setting.save_config(&mut config)?;
        }

        Ok(config)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Defaults<T> {
    pub default: T,
    pub vanilla: T,
}

impl<T> Defaults<T> {
    pub const fn new(default: T, vanilla: T) -> Self {
        Self { default, vanilla }
    }
}

impl<T> From<(T, T)> for Defaults<T> {
    fn from(value: (T, T)) -> Self {
        Self { default: value.0, vanilla: value.1 }
    }
}

pub struct TweakBuilder<'a> {
    pub region: &'a MemoryRegion,
    settings: Vec<Box<dyn SettingUntyped + Send + Sync>>,
    category: Option<String>,
}

impl<'b> TweakBuilder<'b> {
    pub fn set_category(&mut self, category: Option<impl Into<String>>) {
        self.category = category.map(Into::into);
    }

    /// An injection of `inject` over the code `aob` finds (not applied yet).
    pub fn injection(&self, aob: &Aob, inject: Vec<u8>, at: InjectAt) -> anyhow::Result<Injection> {
        let entry = self.injection_entry(aob, inject.len(), at)?;
        Ok(Injection::new(entry, inject))
    }

    /// An injection of a number over (part of) the code `aob` finds (not applied yet).
    pub fn number_injection<N: ToBytes + Default>(&self, aob: &Aob, at: InjectAt) -> anyhow::Result<NumberInjection<N>> {
        let placeholder_inject = N::default().to_le_bytes().as_ref().to_vec();
        let entry = self.injection_entry(aob, placeholder_inject.len(), at)?;
        Ok(NumberInjection::new(Injection::new(entry, placeholder_inject)))
    }

    /// Address `len` bytes get injected at, for the code `aob` finds.
    fn injection_entry(&self, aob: &Aob, len: usize, at: InjectAt) -> anyhow::Result<usize> {
        let addr = aob.find(self.region)?;
        let size = aob.size();
        Ok(match at {
            InjectAt::Start => addr,
            InjectAt::StartOffset(ofs) => addr.wrapping_add_signed(ofs),
            InjectAt::End => addr + size - len,
            InjectAt::EndOffset(ofs) => (addr + size - len).wrapping_add_signed(ofs),
        })
    }

    #[must_use]
    pub fn toggle<'r>(
        &'r mut self,
        display: impl Into<String>,
        defaults: impl Into<Defaults<bool>>,
    ) -> ToggleBuilder<'b, 'r> {
        ToggleBuilder::new(self, display, defaults)
    }

    #[must_use]
    pub fn slider<
        'r,
        N: ToBytes
            + Copy
            + PartialEq
            + fmt::Display
            + Serialize
            + for<'a> Deserialize<'a>
            + imgui::internal::DataTypeKind
            + Send
            + Sync
            + 'static,
    >(
        &'r mut self,
        display: impl Into<String>,
        defaults: impl Into<Defaults<N>>,
        min: N,
        max: N,
    ) -> SliderBuilder<'b, 'r, N> {
        SliderBuilder::new(self, display, defaults, min, max)
    }

    pub fn add_setting(
        &mut self,
        mut setting: impl SettingUntyped + Send + Sync + 'static,
    ) -> anyhow::Result<()> {
        setting.reset_to_default()?;
        self.settings.push(Box::new(setting));

        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InjectAt {
    Start,
    StartOffset(isize),
    /// Injects at the end of the region minus the length of the injection
    End,
    EndOffset(isize),
}

pub struct NumberInjection<N: ToBytes> {
    injection: Injection,
    _phantom: PhantomData<N>,
}

impl<N: ToBytes> NumberInjection<N> {
    #[must_use]
    pub fn new(injection: Injection) -> Self {
        Self { injection, _phantom: PhantomData }
    }

    pub fn inject(&mut self, value: impl Borrow<N>) {
        self.injection.f_new = value.borrow().to_le_bytes().as_ref().to_vec();
        self.injection.inject();
    }

    pub fn remove_injection(&mut self) {
        self.injection.remove_injection();
    }
}

pub trait DetourUntyped {
    fn enable(&mut self) -> anyhow::Result<()>;
    fn disable(&mut self) -> anyhow::Result<()>;
}

impl<T: retour::Function> DetourUntyped for crate::mem::Hook<T> {
    fn enable(&mut self) -> anyhow::Result<()> {
        unsafe { Ok(crate::mem::Hook::enable(self)?) }
    }

    fn disable(&mut self) -> anyhow::Result<()> {
        unsafe { Ok(crate::mem::Hook::disable(self)?) }
    }
}