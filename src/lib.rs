#![warn(clippy::pedantic)]
#![allow(clippy::missing_errors_doc)]
#![allow(clippy::unreadable_literal)]

pub mod clipboard;
pub mod crash_notes;
pub mod fonts;
pub mod gl_diag;
pub mod i18n;
pub mod internals;
pub mod log;
pub mod keybinds;
pub mod mem;
pub mod overlay;
#[cfg(swqols_private)]
#[path = "../private/mod.rs"]
mod private;
#[allow(clippy::module_name_repetitions)]
pub mod stack;
#[cfg(feature = "suspend-on-patch")]
pub mod suspend;
pub mod swml;
pub mod tweaks;
pub mod unload;

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU32, Ordering};

use figment::providers::{Format, Toml};
use figment::Figment;
use hooks::opengl3::ImguiOpenGl3Hooks;
use hudhook::imgui::TreeNodeFlags;
use hudhook::tracing::{error, trace};
use hudhook::{hooks, imgui, windows, Hudhook, ImguiRenderLoop, MessageFilter, RenderContext};
use i18n::{mark, tr, tr1};
use imgui::{Condition, Io, StyleColor, StyleVar, Ui};
use keybinds::{Chord, Keybind};
use itertools::Itertools;
use memory_rs::internal::memory_region::MemoryRegion;
use memory_rs::internal::process_info::ProcessInfo;
use tweaks::component_properties::ComponentPropertiesTweak;
use tweaks::dev_mode::DevModeTweak;
use tweaks::editor_overlay::EditorOverlayTweak;
use tweaks::editor_camera_speed::EditorCameraSpeedTweak;
use tweaks::editor_paint::EditorPaintTweak;
use tweaks::paint_copy::PaintCopyTweak;
use tweaks::editor_placement::EditorPlacementTweak;
use tweaks::editor_show_hidden::ShowHiddenComponents;
use tweaks::workbench_thread::WorkbenchThreadTweak;
use tweaks::fast_loading_animations::FastLoadingAnimationsTweak;
use tweaks::fullscreen::FullscreenTweak;
use tweaks::invalid_position_fixes::InvalidPositionFixesTweak;
use tweaks::map_lag::MapLagTweak;
use tweaks::microcontroller_size::MicrocontrollerSizeTweak;
use tweaks::mirror_fix::MirrorFixTweak;
use tweaks::optimizations::{
    EditorOptimizations, ExperimentalLoadingOptimizations, GeneralOptimizations, LoadingOptimizations,
};
use tweaks::profiler::ProfilerTweak;
use tweaks::vehicle_file::VehicleFileTweak;
use tweaks::vehicle_properties::VehiclePropertiesTweak;
use tweaks::transform_edit::TransformEditTweak;
use tweaks::vanilla_bugfixes::VanillaBugfixesTweak;
use tweaks::{separator_text, text_link, EditSection, EditorTool, Tweak, TweakConfig, TweakWrapper};

/// Category whose tweaks go in the "Edit Tweaks" tab instead of General.
const EDITOR_CATEGORY: &str = "Editor";

/// Whether the profiler (Developer category) is part of this build. It is a tool for working
/// on the suite, not for players, so it comes with the private tweaks: on in builds that have
/// `private/` (see `build.rs`), off in public and CI builds.
const PROFILER: bool = cfg!(swqols_private);
use windows::core::PCWSTR;
use windows::Win32::Foundation::{BOOL, HINSTANCE, HMODULE, TRUE};
use windows::Win32::System::LibraryLoader::{
    GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
};

/// Shows and hides the suite's windows.
static TOGGLE_MENU: Keybind =
    Keybind::press("toggle_menu", mark("General"), mark("Show/Hide Menu"), Chord::key(imgui::Key::GraveAccent));
use windows::Win32::System::SystemServices::DLL_PROCESS_ATTACH;

#[allow(clippy::missing_safety_doc)]
#[allow(non_snake_case)]
/// DLL entry point. Spawns the init thread on attach, unless swml loaded the DLL as a mod: then
/// swml calls `swml::swml_mod_init` next, which starts the suite ([`start_as_swml_mod`]).
///
/// Must return `TRUE`: for `DLL_PROCESS_ATTACH` the loader treats a zero return as failure and
/// unloads the DLL straight away. It used to return `()`, which left whatever was in `eax`
/// as the result, so sometimes the DLL was unloaded right after `DllMain` and the init thread
/// spawned below then started in unmapped memory (crash at `swqols.dll+0x13c220`, thread stack
/// just `RtlUserThreadStart`/`BaseThreadInitThunk`; debug/crash-report-1).
#[no_mangle]
pub unsafe extern "system" fn DllMain(
    hmodule: HINSTANCE,
    reason: u32,
    _: *mut std::ffi::c_void,
) -> BOOL {
    if reason == DLL_PROCESS_ATTACH {
        trace!("DllMain()");
        if swml::is_swml_mod() {
            return TRUE;
        }
        std::thread::spawn(move || {
            log::init();
            run(hmodule, MainHud::new());
        });
    }
    TRUE
}

/// Starts the suite as a swml mod, from `swml::swml_mod_init` (see `swml.rs`). The tweaks are
/// built here, on swml's thread, before it switches on other mods' hooks, so the byte patterns
/// are found in code nobody has patched yet; the overlay starts on a thread of its own as usual.
pub(crate) fn start_as_swml_mod() -> anyhow::Result<()> {
    let mut module = HMODULE::default();
    let inside = PCWSTR((start_as_swml_mod as *const ()).cast::<u16>());
    let flags = GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
    // SAFETY: a module lookup by an address inside this DLL; swml keeps the DLL loaded.
    unsafe { GetModuleHandleExW(flags, inside, &raw mut module) }?;
    let hmodule = HINSTANCE(module.0);
    log::init();
    let hud = MainHud::new();
    std::thread::Builder::new().name("swqols-overlay".into()).spawn(move || run(hmodule, hud))?;
    Ok(())
}

/// The init thread: installs the overlay (hudhook) with the tweaks `hud` was built with.
fn run(hmodule: HINSTANCE, hud: MainHud) {
    std::panic::set_hook(Box::new(|panic_info| {
        log::line(&format!("panic: {panic_info}"));
    }));

    for (what, errors) in hud.errors.iter().sorted_by_key(|(what, _)| what.as_str()) {
        for e in errors {
            log::line(&format!("{what} failed to load: {e:#}"));
        }
    }
    log_swap_buffers();

    if let Err(e) = Hudhook::builder().with::<ImguiOpenGl3Hooks>(hud).with_hmodule(hmodule).build().apply() {
        error!("Couldn't apply hooks: {e:?}");
        if swml::loaded() {
            // swml keeps its mods loaded: the tweaks go on with their saved settings, without a UI
            swml::log(&format!("couldn't install the overlay: {e:?}"));
            swml::set_status("failed: couldn't install the overlay (see the log)");
        } else {
            // this thread is still in the DLL: see `eject_and_exit_thread`
            unload::eject_and_exit_thread();
        }
    } else {
        log::line("Overlay hooks installed; waiting for the game to draw a frame");
        let watch = unload::spawn("swqols-frame-watch", || {
            std::thread::sleep(std::time::Duration::from_secs(10));
            let frames = FRAMES.load(Ordering::Acquire);
            if frames == 0 {
                log::line(
                    "No frame drawn by the overlay after 10 s: the game's SwapBuffers doesn't reach the hooked \
                     opengl32 wglSwapBuffers",
                );
            } else {
                log::line(&format!("{frames} overlay frames drawn in the first 10 s"));
            }
        });
        if let Err(e) = watch {
            log::line(&format!("couldn't start the frame watch: {e}"));
        }
    }
}

/// How many frames the overlay has drawn (see [`MainHud::render`]).
static FRAMES: AtomicU32 = AtomicU32::new(0);

/// Logs where the overlay's hook and the function the game calls are. The game calls
/// `gdi32!SwapBuffers`, and hudhook hooks `opengl32!wglSwapBuffers`, which `SwapBuffers` is
/// expected to call: on a Wine whose OpenGL works differently it may not.
fn log_swap_buffers() {
    use windows::core::s;
    use windows::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};

    for (module, function) in [(s!("opengl32.dll"), s!("wglSwapBuffers")), (s!("gdi32.dll"), s!("SwapBuffers"))] {
        // SAFETY: the names are NUL-terminated literals.
        let addr = unsafe { GetModuleHandleA(module).ok().and_then(|m| GetProcAddress(m, function)) };
        // SAFETY: as above.
        let name = unsafe { format!("{}!{}", module.display(), function.display()) };
        match addr {
            Some(addr) => log::line(&format!("{name} is at {}", log::describe(addr as usize))),
            None => log::line(&format!("{name} not found")),
        }
    }
}

// Pins which DLL `WaitOnAddress`, `WakeByAddressAll` and `WakeByAddressSingle` (used by std's
// locks) are imported from. Nothing is declared here: the block only puts the Windows SDK's
// `synchronization.lib` on the link line, ahead of every dependency's libraries.
//
// std and `windows-targets` import those functions from `api-ms-win-core-synch-l1-2-0.dll`,
// as `synchronization.lib` does. But `memory-rs` depends on `windows-sys` 0.35, whose bundled
// import library says they live in `vertdll.dll` (the copies meant for VBS enclaves), and the
// linker takes the first definition it's given. Which library that is depends on the order
// rustc lists the dependencies in, which has changed with an unrelated edit (adding a module).
// `vertdll.dll` exists on Windows but not under Wine/Proton, where the DLL then fails to
// load: injecting does nothing at all, with no error anywhere.
#[link(name = "synchronization")]
extern "system" {}

/// User preferences that aren't tweaks themselves: how swQolSuite (or a tweak's UI) behaves.
/// Saved under `[preferences]` in the config.
#[derive(Clone, Copy)]
struct Preferences {
    /// Also show the placement transform at the bottom of the General and Edit Tweaks tabs,
    /// like the old swQol did.
    placement_transform_in_tabs: bool,
    /// Load the game's Chinese/Japanese/Korean font as well (see `fonts.rs`).
    cjk_font: bool,
    /// Show percentage sliders (component properties) as the fraction they store: 1.00, not 100%.
    percent_as_decimal: bool,
}

impl Preferences {
    const CONFIG_ID: &'static str = "preferences";

    const DEFAULT: Self = Self { placement_transform_in_tabs: false, cjk_font: false, percent_as_decimal: false };

    fn load(&mut self, table: &toml::value::Table) {
        if let Some(v) = table.get("placement_transform_in_tabs").and_then(toml::Value::as_bool) {
            self.placement_transform_in_tabs = v;
        }
        if let Some(v) = table.get("cjk_font").and_then(toml::Value::as_bool) {
            self.cjk_font = v;
        }
        if let Some(v) = table.get("percent_as_decimal").and_then(toml::Value::as_bool) {
            self.percent_as_decimal = v;
        }
    }

    fn save(self) -> toml::value::Table {
        let mut table = toml::value::Table::new();
        table.insert("placement_transform_in_tabs".to_owned(), toml::Value::Boolean(self.placement_transform_in_tabs));
        table.insert("cjk_font".to_owned(), toml::Value::Boolean(self.cjk_font));
        table.insert("percent_as_decimal".to_owned(), toml::Value::Boolean(self.percent_as_decimal));
        table
    }

    fn render(&mut self, ui: &Ui) {
        ui.checkbox(tr("Placement Transform Below Tweaks"), &mut self.placement_transform_in_tabs);
        if ui.is_item_hovered() {
            ui.tooltip_text(tr(
                "Also show the placement transform at the bottom of the General and\n\
                 Edit Tweaks tabs.",
            ));
        }

        ui.checkbox(tr("Load Chinese/Japanese/Korean Font"), &mut self.cjk_font);

        ui.checkbox(tr("Show Percentages as Decimals"), &mut self.percent_as_decimal);
        if ui.is_item_hovered() {
            ui.tooltip_text(tr(
                "Component property sliders that show a percentage (100%) show the\n\
                 value the game stores instead (1.00).",
            ));
        }

        ui.separator();
        if ui.button(tr("Reset Preferences")) {
            *self = Self::DEFAULT;
        }
        ui.same_line();
        ui.text_disabled(tr("Saved with Save Config."));
    }
}

// which windows are open: independent of each other
#[allow(clippy::struct_excessive_bools)]
struct MainHud {
    version_string: String,
    simple_version_string: String,
    show: bool,
    show_credits: bool,
    show_preferences: bool,
    show_keybinds: bool,
    show_overlays: bool,
    show_overlay_settings: bool,
    show_paint_color: bool,
    preferences: Preferences,
    /// Code of the UI language (`swqol/lang-<code>.csv`); empty for English. Saved with the
    /// preferences.
    language: String,
    /// The language files found when the language list was last opened.
    languages: Vec<i18n::Language>,
    tweaks: Vec<(TweakWrapper, &'static str)>,
    errors: HashMap<String, Vec<anyhow::Error>>,
}

impl MainHud {
    fn new() -> Self {
        // e.g. "0.4.0+XG-JEB.git.d650ffa.06e23bcf"; see build.rs
        let version_string = env!("SWQOLS_VERSION").to_owned();
        let mut this = Self {
            version_string,
            simple_version_string: env!("CARGO_PKG_VERSION").to_owned(),
            show: true,
            show_credits: false,
            show_preferences: false,
            show_keybinds: false,
            show_overlays: false,
            show_overlay_settings: false,
            show_paint_color: false,
            preferences: Preferences::DEFAULT,
            language: String::new(),
            languages: vec![],
            tweaks: vec![],
            errors: HashMap::new(),
        };

        keybinds::register(&[&TOGGLE_MENU]);

        // every detour the tweaks and the config switch on goes in together
        let batch = mem::batch();
        match ProcessInfo::new(Some("stormworks64.exe")) {
            Ok(process) => {
                this.add_tweak::<EditorCameraSpeedTweak>(&process.region);
                this.add_tweak::<EditorPlacementTweak>(&process.region);
                this.add_tweak::<MicrocontrollerSizeTweak>(&process.region);
                this.add_tweak::<ShowHiddenComponents>(&process.region);
                this.add_tweak::<GeneralOptimizations>(&process.region);
                this.add_tweak::<EditorOptimizations>(&process.region);
                this.add_tweak::<LoadingOptimizations>(&process.region);
                this.add_tweak::<ExperimentalLoadingOptimizations>(&process.region);
                this.add_tweak::<MapLagTweak>(&process.region);
                this.add_tweak::<FastLoadingAnimationsTweak>(&process.region);
                this.add_tweak::<WorkbenchThreadTweak>(&process.region);
                this.add_tweak::<FullscreenTweak>(&process.region);
                this.add_tweak::<DevModeTweak>(&process.region);
                if PROFILER {
                    this.add_tweak::<ProfilerTweak>(&process.region);
                }
                this.add_tweak::<TransformEditTweak>(&process.region);
                this.add_tweak::<MirrorFixTweak>(&process.region);
                this.add_tweak::<EditorOverlayTweak>(&process.region);
                this.add_tweak::<ComponentPropertiesTweak>(&process.region);
                this.add_tweak::<EditorPaintTweak>(&process.region);
                this.add_tweak::<PaintCopyTweak>(&process.region);
                this.add_tweak::<VehicleFileTweak>(&process.region);
                this.add_tweak::<InvalidPositionFixesTweak>(&process.region);
                this.add_tweak::<VanillaBugfixesTweak>(&process.region);
                this.add_tweak::<VehiclePropertiesTweak>(&process.region);
                #[cfg(swqols_private)]
                private::register(&mut this, &process.region);

                // last, so the report can say what failed to load
                let mut failed: Vec<&str> = this.errors.keys().map(String::as_str).collect();
                failed.sort_unstable();
                if let Err(e) = crash_notes::init(&process.region, &failed) {
                    this.errors.entry("Crash report".to_owned()).or_default().push(e);
                }
            },
            Err(err) => this.errors.entry("Process".to_owned()).or_default().push(err),
        }

        if let Err(e) = this.load_config() {
            this.errors.entry("Config".to_owned()).or_default().push(e);
        }
        drop(batch);

        if let Err(e) = i18n::write_template() {
            this.errors.entry("Language".to_owned()).or_default().push(e);
        }
        this.languages = i18n::available();

        this
    }

    fn add_tweak<T: Tweak + TweakConfig + Send + Sync + 'static>(&mut self, region: &MemoryRegion) {
        let tw = TweakWrapper::new::<T>(region);
        match tw {
            Ok(tw) => {
                self.tweaks.push((tw, T::CONFIG_ID));
            },
            Err(e) => self.errors.entry(T::CONFIG_ID.to_owned()).or_default().push(e),
        }
    }

    fn load_config(&mut self) -> anyhow::Result<()> {
        let figment = Figment::new().merge(Toml::file("swQolSuite.toml"));

        if let Ok(value) = figment.find_value(Preferences::CONFIG_ID) {
            let table: toml::value::Table = value.deserialize()?;
            self.preferences.load(&table);
            if let Some(code) = table.get("language").and_then(toml::Value::as_str) {
                self.set_language(code);
            }
        }

        // a key that can't be used doesn't stop the rest of the config from loading
        let binds = match figment.find_value(keybinds::CONFIG_ID) {
            Ok(value) => keybinds::load(&value.deserialize()?),
            Err(_) => Ok(()),
        };

        for (tw, id) in &mut self.tweaks {
            let config = figment.find_value(id).ok();
            if let Some(config) = config {
                let config = config.deserialize()?;
                tw.load_config(&config)?;
            }
        }

        binds
    }

    fn save_config(&mut self) -> anyhow::Result<()> {
        let mut map = BTreeMap::new();

        map.insert(
            "swQolSuite",
            std::iter::once((
                "version".to_owned(),
                toml::Value::try_from(self.simple_version_string.clone())?,
            ))
            .collect(),
        );

        let mut preferences = self.preferences.save();
        preferences.insert("language".to_owned(), toml::Value::String(self.language.clone()));
        map.insert(Preferences::CONFIG_ID, preferences);
        map.insert(keybinds::CONFIG_ID, keybinds::save());

        for (tw, id) in &mut self.tweaks {
            let saved = tw.save_config()?;
            if !saved.is_empty() {
                map.insert(id, saved);
            }
        }

        let toml_string = toml::to_string_pretty(&map)?;
        std::fs::write("swQolSuite.toml", &toml_string)?;

        Ok(())
    }

    /// Switches the UI language (empty = English). If its file can't be loaded the language
    /// stays as it was and the error is shown.
    fn set_language(&mut self, code: &str) {
        match i18n::set_language(code) {
            Ok(()) => code.clone_into(&mut self.language),
            Err(e) => {
                self.errors.entry("Language".to_owned()).or_default().push(e);
                self.show = true;
            },
        }
    }

    /// The language list beside the Eject button.
    fn render_language_select(&mut self, ui: &Ui) {
        const ENGLISH: &str = "English";
        let current = self.languages.iter().find(|l| l.code == self.language).map_or_else(
            || if self.language.is_empty() { ENGLISH.to_owned() } else { self.language.clone() },
            i18n::Language::label,
        );
        ui.set_next_item_width(140.0);
        let mut picked = None;
        if let Some(_combo) = ui.begin_combo("##swqols_language", &current) {
            // look again each time the list is opened, so new files show up without re-injecting
            if ui.is_window_appearing() {
                self.languages = i18n::available();
            }
            if ui.selectable_config(ENGLISH).selected(self.language.is_empty()).build() {
                picked = Some(String::new());
            }
            for language in &self.languages {
                // picking the current one again re-reads its file, for whoever is writing it
                if ui.selectable_config(language.label()).selected(language.code == self.language).build() {
                    picked = Some(language.code.clone());
                }
            }
        }
        if ui.is_item_hovered() {
            ui.tooltip_text(tr1(
                "Language of the interface. Use lang-<code>.csv files in /{}/ within game's directory.",
                i18n::DIR,
            ));
        }
        if let Some(code) = picked {
            self.set_language(&code);
        }
    }

    fn report(&mut self, title: &str, result: anyhow::Result<()>) {
        if let Err(e) = result {
            self.errors.entry(title.to_owned()).or_default().push(e);
            self.show = true;
        }
    }

    /// Settings and custom UI of the given tweaks, in order.
    fn render_tweaks(&mut self, ui: &Ui, indices: &[usize]) {
        for &i in indices {
            let result = self.tweaks[i].0.render(ui);
            let title = self.tweaks[i].0.title().to_owned();
            self.report(&title, result);
        }
    }

    /// Every tweak's part of one Editor Tools section.
    fn render_tool(&mut self, ui: &Ui, tool: EditorTool) {
        for i in 0..self.tweaks.len() {
            let result = self.tweaks[i].0.render_tool(ui, tool);
            let title = self.tweaks[i].0.title().to_owned();
            self.report(&title, result);
        }
    }

    /// General tab: uncategorised tweaks first, then a collapsing header per category
    /// (except the editor's, which has its own tab).
    fn render_general(&mut self, ui: &Ui) {
        let categories = (0..self.tweaks.len())
            .map(|i| (self.tweaks[i].0.category().clone(), i))
            .filter(|(c, _)| c.as_deref() != Some(EDITOR_CATEGORY))
            .into_group_map();

        for (category, indices) in categories.into_iter().sorted_by(|a, b| {
            if a.0.is_none() || b.0.is_none() {
                b.0.cmp(&a.0)
            } else {
                a.0.cmp(&b.0)
            }
        }) {
            if let Some(category) = &category {
                if ui.collapsing_header(format!("{}###{category}", tr(category)), TreeNodeFlags::empty()) {
                    ui.indent_by(8.0);
                    self.render_tweaks(ui, &indices);
                    ui.unindent_by(8.0);
                }
            } else {
                self.render_tweaks(ui, &indices);
            }
        }
    }

    /// Edit Tweaks tab: the editor tweaks' settings under a heading per [`EditSection`], like the
    /// Editor Tools tab, then any without a section under "Other".
    fn render_edit_tweaks(&mut self, ui: &Ui) {
        let editor: Vec<usize> = (0..self.tweaks.len())
            .filter(|&i| self.tweaks[i].0.category().as_deref() == Some(EDITOR_CATEGORY))
            .collect();
        let sections = EditSection::ALL.into_iter().map(Some).chain([None]);
        for section in sections {
            let members: Vec<usize> = editor.iter().copied().filter(|&i| self.tweaks[i].0.has_section(section)).collect();
            if members.is_empty() {
                continue;
            }
            let label = section.map_or(tr("Other"), |s| tr(s.label()));
            separator_text(ui, label);
            ui.indent_by(8.0);
            for i in members {
                let result = self.tweaks[i].0.render_section(ui, section);
                let title = self.tweaks[i].0.title().to_owned();
                self.report(&title, result);
            }
            ui.unindent_by(8.0);
        }
    }

    /// The placement transform at the bottom of a tweak tab, if the preference is on.
    fn render_tab_placement_transform(&mut self, ui: &Ui) {
        if self.preferences.placement_transform_in_tabs {
            ui.separator();
            self.render_tool(ui, EditorTool::PlacementTransform);
        }
    }

    fn render_editor_tools(&mut self, ui: &Ui) {
        self.render_tool(ui, EditorTool::PlacementTransform);

        separator_text(ui, tr("Vehicle"));
        ui.indent_by(8.0);
        self.render_tool(ui, EditorTool::VehicleFile);
        ui.unindent_by(8.0);

        ui.separator();
        if let Some(_node) = ui.tree_node(tr("Camera Speed")) {
            self.render_tool(ui, EditorTool::CameraSpeed);
        }

        ui.separator();
        if ui.button(tr("Overlays")) {
            self.show_overlays = !self.show_overlays;
        }
        if ui.is_item_hovered() {
            ui.tooltip_text(tr("Choose what is drawn over the vehicle in the editor."));
        }
        ui.same_line();
        if ui.button(tr("Paint Color")) {
            self.show_paint_color = !self.show_paint_color;
        }
        if ui.is_item_hovered() {
            ui.tooltip_text(tr("Color picker and palettes for the editor's paint color."));
        }
        ui.same_line();
        // only the button: the tweak draws the window, which also shows while the menu is hidden
        self.render_tool(ui, EditorTool::PaintCopy);
    }

    /// The windows opened from the Editor Tools tab (and from each other), while they're open.
    fn render_editor_windows(&mut self, ui: &Ui) {
        if self.show_overlays {
            let mut open = true;
            ui.window(format!("{}###swqols_overlays", tr("Overlays")))
                .opened(&mut open)
                .no_nav()
                .always_auto_resize(true)
                .position([650., 50.], Condition::FirstUseEver)
                .build(|| {
                    self.render_tool(ui, EditorTool::Overlays);
                    if ui.button(tr("Settings")) {
                        self.show_overlay_settings = !self.show_overlay_settings;
                    }
                });
            self.show_overlays = open;
        }

        if self.show_overlay_settings {
            let mut open = true;
            ui.window(format!("{}###swqols_overlay_settings", tr("Overlay Settings")))
                .opened(&mut open)
                .no_nav()
                .always_auto_resize(true)
                .position([900., 50.], Condition::FirstUseEver)
                .build(|| self.render_tool(ui, EditorTool::OverlaySettings));
            self.show_overlay_settings = open;
        }

        if self.show_paint_color {
            let mut open = true;
            ui.window(format!("{}###swqols_paint_color", tr("Paint Color")))
                .opened(&mut open)
                .no_nav()
                .always_auto_resize(true)
                .position([650., 300.], Condition::FirstUseEver)
                .build(|| self.render_tool(ui, EditorTool::PaintColor));
            self.show_paint_color = open;
        }
    }

    fn uninit(&mut self) {
        // swml keeps its mods loaded, and other mods' hooks may be chained onto ours
        if swml::loaded() {
            return;
        }
        let mut ok = true;

        let map = std::mem::take(&mut self.tweaks);

        // every detour comes out together, before the eject below
        let batch = mem::batch();
        for (mut tw, _) in map {
            if let Err(e) = tw.uninit() {
                self.errors.entry(tw.title().to_owned()).or_default().push(e);
                ok = false;
            }
        }
        drop(batch);

        if ok {
            crash_notes::ejected();
            eject_safely();
        }
    }
}

/// `hudhook::eject()` unhooks and frees the DLL immediately on another thread. When called
/// from the Eject button, the main thread is still inside our `wglSwapBuffers` hook (we're
/// running in it, and the real `SwapBuffers` it calls returns into it), as well as possibly
/// inside tweak detours that were just disabled (e.g. a per-frame hook can wrap the
/// whole game frame). Freeing the DLL then makes it return into unmapped memory and crash.
///
/// So: disable every `MinHook` hook first so nothing new enters the DLL, give in-flight calls
/// time to return, wait for our own threads and long-running hooks, check that no thread has
/// a frame in the DLL any more (see [`unload`]), and only then let hudhook tear down and free
/// the DLL.
fn eject_safely() {
    // MH_ALL_HOOKS. Disabling an already disabled hook is fine, so hudhook's own unapply later
    // is still OK.
    let status = unsafe { hudhook::mh::MH_DisableHook(std::ptr::null_mut()) };
    if status != hudhook::mh::MH_STATUS::MH_OK {
        error!("MH_DisableHook(all): {status:?}");
    }
    std::thread::spawn(|| {
        // A frame takes well under this; it also covers a hitch while the game is busy.
        std::thread::sleep(std::time::Duration::from_secs(1));
        // e.g. a file picker left open, or a world load running through `load_save`'s hook
        unload::wait_until_idle();
        // every other hook: wait for whichever thread is still in one (or in our window
        // procedure) to leave
        unload::wait_until_outside();
        unload::eject_and_exit_thread();
    });
}

/// Someone or something to thank: (name, web page if there is one, what for).
type Credit = (&'static str, Option<&'static str>, &'static str);

const CREDITS_PEOPLE: &[Credit] = &[
    ("PieKing1215", Some("https://github.com/PieKing1215/swQolSuite"), mark("original swQolSuite author")),
    ("HvTcCore", Some("https://github.com/HvTcCore/swQolSuite"), mark("maintainer of the Xenograft branch")),
    (
        "MaxPain09",
        Some("https://github.com/MaxPain09/Stormworks-Realtime-Illegal-Property-Editor"),
        mark("SWRIPE, the illegal property editor ported into Xenograft"),
    ),
    ("Khaumi", Some("https://github.com/CircuitButKerbin"), mark("maintainer of the Coral fork")),
    ("David M., Soul Shard", None, mark("contributors")),
];

const CREDITS_LIBRARIES: &[Credit] = &[
    (
        "hudhook",
        Some("https://github.com/veeenu/hudhook"),
        mark("hooking the game's renderer and the Dear ImGui overlay"),
    ),
    ("imgui-rs / Dear ImGui", Some("https://github.com/imgui-rs/imgui-rs"), mark("the UI")),
    ("memory-rs", None, mark("pattern scanning and code patches")),
    ("retour", Some("https://github.com/Hpmason/retour-rs"), mark("function detours")),
    ("figment, toml, serde", None, mark("the config file")),
    ("png", None, mark("reading and writing sign paint images")),
];

/// One line of the credits: the name (a link, if it has a page) and what it is thanked for.
fn credit_line(ui: &Ui, (name, url, what): &Credit) {
    ui.bullet();
    ui.same_line();
    match url {
        Some(url) => text_link(ui, name, url),
        None => ui.text(name),
    }
    ui.same_line();
    ui.text_disabled(format!("- {}", tr(what)));
}

fn render_credits(ui: &Ui, open: &mut bool) {
    ui.window(format!("{}###swqols_credits", tr("Credits")))
        .opened(open)
        .always_auto_resize(true)
        .collapsible(false)
        .position([450., 50.], Condition::FirstUseEver)
        .build(|| {
            ui.text(format!("swQolSuite v{}", env!("CARGO_PKG_VERSION")));
            ui.text_disabled(tr("Licensed under MIT OR Apache-2.0"));
            ui.separator();
            ui.text(tr("People"));
            for credit in CREDITS_PEOPLE {
                credit_line(ui, credit);
            }
            ui.spacing();
            ui.text(tr("Libraries"));
            for credit in CREDITS_LIBRARIES {
                credit_line(ui, credit);
            }
            ui.separator();
            ui.text("Support me on Ko-fi:");
            ui.same_line();
            text_link(ui, "ko-fi.com/khaumi", "https://ko-fi.com/khaumi");
            ui.spacing();
            ui.separator();
            ui.text("Special thanks to Zach & Jacko for helping test builds.");
            ui.text_disabled(tr("Stormworks is developed by Geometa. swQolSuite is unofficial."));
        });
}

impl ImguiRenderLoop for MainHud {
    fn initialize<'a>(&'a mut self, ctx: &mut imgui::Context, _render_context: &'a mut dyn RenderContext) {
        gl_diag::log_context();
        clipboard::install(ctx);
        let cjk = self.preferences.cjk_font || i18n::uses_cjk(&self.language);
        if let Err(e) = fonts::setup(ctx, cjk) {
            self.errors.entry("Fonts".to_owned()).or_default().push(e);
        }
    }

    // fn before_render<'a>(
    //     &'a mut self,
    //     ctx: &mut Context,
    //     _render_context: &'a mut dyn RenderContext,
    // ) {
    //     ctx.io_mut().mouse_draw_cursor = self.show;
    // }

    #[allow(clippy::too_many_lines)]
    fn render(&mut self, ui: &mut Ui) {
        let frame = FRAMES.fetch_add(1, Ordering::AcqRel).saturating_add(1);
        if frame <= 3 || frame == 300 {
            gl_diag::log_frame_state(frame, ui.io().display_size);
        }
        keybinds::update(ui);
        if TOGGLE_MENU.pressed(ui) {
        tweaks::PERCENT_AS_DECIMAL.store(self.preferences.percent_as_decimal, std::sync::atomic::Ordering::Release);
            self.show = !self.show;
        }

        let style_padding = ui.push_style_var(StyleVar::WindowPadding([2., 2.]));
        ui.window("##version")
            .no_decoration()
            .no_inputs()
            .draw_background(false)
            .save_settings(false)
            .always_use_window_padding(true)
            .always_auto_resize(true)
            .size_constraints([-1., 18.], [-1., 18.])
            .position_pivot([1., 1.])
            .position(ui.io().display_size, Condition::Always)
            .build(|| {
                let text_color = ui.push_style_color(
                    StyleColor::Text,
                    [0.8, 0.8, 0.8, if self.show { 0.9 } else { 0.4 }],
                );
                let key = TOGGLE_MENU.chord();
                if self.show {
                    ui.text(format!("{} [{key}]", self.version_string));
                } else {
                    ui.text(format!("  [{key}]"));
                }
                text_color.end();
            });
        style_padding.end();

        tweaks::MENU_SHOWN.store(self.show, std::sync::atomic::Ordering::Relaxed);
        for (tw, _) in &mut self.tweaks {
            if let Err(e) = tw.constant_render(ui) {
                self.errors.entry(tw.title().to_owned()).or_default().push(e);
                self.show = true;
            }
        }

        if !self.show {
            return;
        }

        // let bg_color = ui.push_style_color(StyleColor::WindowBg, [0.1, 0.1, 0.1, 0.25]);
        // ui.window("##background")
        //     .focus_on_appearing(false)
        //     .bring_to_front_on_focus(false)
        //     .focused(false)
        //     .title_bar(false)
        //     .resizable(false)
        //     .position_pivot([0., 0.])
        //     .position([0., 0.], Condition::Always)
        //     .size(ui.io().display_size, Condition::Always)
        //     .build(|| {});
        // bg_color.end();

        ui.window("swQolSuite")
            .no_nav()
            .always_auto_resize(true)
            .resizable(false)
            .position([50., 50.], Condition::FirstUseEver)
            .build(|| {
                ui.text(format!("swQolSuite v{}", self.simple_version_string));
                if ui.is_item_hovered() {
                    ui.tooltip_text(format!("{}\n{}", self.version_string, tr("Right-click to copy")));
                }
                if let Some(_popup) = ui.begin_popup_context_with_label("version_context") {
                    if ui.menu_item(tr("Copy Full Version")) {
                        ui.set_clipboard_text(&self.version_string);
                    }
                }
                ui.text(tr1("[{}] Visibility", TOGGLE_MENU.display()));
                if swml::loaded() {
                    ui.text_disabled(tr("Loaded by SWML"));
                    if ui.is_item_hovered() {
                        ui.tooltip_text(tr("SWML keeps its mods loaded until the game closes, so the suite can't be ejected."));
                    }
                } else if ui.button(tr("Eject")) {
                    self.uninit();
                }
                ui.same_line();
                self.render_language_select(ui);
            });

        ui.window("Tweaks (Coral)")
            .no_nav()
            .always_auto_resize(true)
            .resizable(false)
            .position([250., 50.], Condition::FirstUseEver)
            .size_constraints([0.0, 0.0], [-1.0, ui.io().display_size[1] * 0.8])
            .build(|| {
                if ui.button(tr("Reset to Default")) {
                    let _batch = mem::batch();
                    for (tw, _) in &mut self.tweaks {
                        if let Err(e) = tw.reset_to_default() {
                            self.errors.entry(tw.title().to_owned()).or_default().push(e);
                            self.show = true;
                        }
                    }
                }
                ui.same_line();
                if ui.button(tr("Reset to Vanilla")) {
                    let _batch = mem::batch();
                    for (tw, _) in &mut self.tweaks {
                        if let Err(e) = tw.reset_to_vanilla() {
                            self.errors.entry(tw.title().to_owned()).or_default().push(e);
                            self.show = true;
                        }
                    }
                }

                if ui.button(tr("Load Config")) {
                    let _batch = mem::batch();
                    if let Err(e) = self.load_config() {
                        self.errors.entry("Config".to_owned()).or_default().push(e);
                        self.show = true;
                    }
                }
                ui.same_line();
                let config_hovered = ui.is_item_hovered();
                if ui.button(tr("Save Config")) {
                    if let Err(e) = self.save_config() {
                        self.errors.entry("Config".to_owned()).or_default().push(e);
                        self.show = true;
                    }
                }
                if config_hovered || ui.is_item_hovered() {
                    ui.tooltip_text(tr("swQolSuite.toml, next to game's exe"));
                }
                ui.same_line();
                if ui.button(tr("Credits")) {
                    self.show_credits = !self.show_credits;
                }

                ui.separator();

                if let Some(_bar) = ui.tab_bar("##tweak_tabs") {
                    if let Some(_tab) = ui.tab_item(tr("General")) {
                        if ui.button(tr("Preferences")) {
                            self.show_preferences = !self.show_preferences;
                        }
                        if ui.is_item_hovered() {
                            ui.tooltip_text(tr("Options for how swQolSuite itself behaves."));
                        }
                        ui.same_line();
                        if ui.button(tr("Keybinds")) {
                            self.show_keybinds = !self.show_keybinds;
                        }
                        if ui.is_item_hovered() {
                            ui.tooltip_text(tr("Change the keys swQolSuite listens for."));
                        }
                        self.render_general(ui);
                        self.render_tab_placement_transform(ui);
                    }
                    if let Some(_tab) = ui.tab_item(tr("Edit Tweaks")) {
                        self.render_edit_tweaks(ui);
                        self.render_tab_placement_transform(ui);
                    }
                    if let Some(_tab) = ui.tab_item(tr("Editor Tools")) {
                        self.render_editor_tools(ui);
                    }
                }
            });

        self.render_editor_windows(ui);

        if self.show_credits {
            render_credits(ui, &mut self.show_credits);
        }

        if self.show_preferences {
            let prefs = &mut self.preferences;
            ui.window(format!("{}###swqols_preferences", tr("Preferences")))
                .opened(&mut self.show_preferences)
                .no_nav()
                .always_auto_resize(true)
                .position([450., 50.], Condition::FirstUseEver)
                .build(|| prefs.render(ui));
        }

        if self.show_keybinds {
            keybinds::window(ui, &mut self.show_keybinds);
        }

        if !self.errors.is_empty() {
            ui.window("Errors")
                .no_nav()
                .size([300., 200.], Condition::FirstUseEver)
                .position([50., 250.], Condition::FirstUseEver)
                .build(|| {
                    for (title, errs) in &self.errors {
                        ui.text(format!("{title}:"));
                        for err in errs {
                            ui.text(format!("{err:?}"));
                            ui.separator();
                        }
                        ui.separator();
                    }
                });
        }
    }

    fn message_filter(&self, io: &Io) -> MessageFilter {
        if tweaks::MODAL_WANTS_INPUT.load(std::sync::atomic::Ordering::Acquire) || keybinds::capturing() {
            return MessageFilter::InputKeyboard | MessageFilter::InputMouse;
        }
        let overlay = tweaks::OVERLAY_WANTS_INPUT.load(std::sync::atomic::Ordering::Acquire)
            || tweaks::SIGN_PAINT_WANTS_INPUT.load(std::sync::atomic::Ordering::Acquire)
            || tweaks::VEHICLE_PROPERTIES_WANTS_INPUT.load(std::sync::atomic::Ordering::Acquire);
        if (self.show || overlay) && (io.want_capture_keyboard || io.want_capture_mouse) {
            return MessageFilter::InputKeyboard | MessageFilter::InputMouse;
        }

        MessageFilter::empty()
    }
}
