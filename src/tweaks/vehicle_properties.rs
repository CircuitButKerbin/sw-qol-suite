//! The "Vehicle Properties" window: the editor's vehicle summed up (mass, size, and what its
//! tanks and batteries are set to hold). Opened with the Properties button beside Load/Import
//! File in Editor Tools ([`button`]).
//!
//! It only reads the vehicle: a snapshot ([`vehicle::read_stats`]) taken on the render thread
//! a few times a second while the window is open.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use hudhook::imgui::{Condition, TreeNodeFlags, Ui, WindowHoveredFlags};

use super::editor_overlay::{current_editor, hidden_by_menu};
use super::{now_ms, Tweak, TweakConfig, VEHICLE_PROPERTIES_WANTS_INPUT};
use crate::i18n::{tr, tr1, trf};
use crate::internals::vehicle::{self, water, DefInfo, Resource, Room, VehicleStats};

/// Whether the window is open.
static OPEN: AtomicBool = AtomicBool::new(false);

/// How often the snapshot is retaken while the window is open.
const REFRESH_MS: u64 = 500;
/// One block is a quarter of a metre.
const BLOCK_M: f64 = 0.25;

/// The Properties button, drawn on the same line as the item before it.
pub(crate) fn button(ui: &Ui) {
    ui.same_line();
    let open = OPEN.load(Ordering::Acquire);
    if ui.button(tr("Properties")) {
        OPEN.store(!open, Ordering::Release);
    }
    if ui.is_item_hovered() {
        ui.tooltip_text(tr("Shows the vehicle's mass, size, and what its tanks and batteries hold."));
    }
}

pub struct VehiclePropertiesTweak {
    defs: HashMap<usize, Option<Arc<DefInfo>>>,
    classes: HashMap<usize, Option<String>>,
    stats: Option<VehicleStats>,
    /// when `stats` was taken, and for which editor
    taken: (u64, usize),
}

impl TweakConfig for VehiclePropertiesTweak {
    const CONFIG_ID: &'static str = "vehicle_properties";
}

impl Tweak for VehiclePropertiesTweak {
    fn new(builder: &mut super::TweakBuilder) -> anyhow::Result<Self> {
        builder.set_category(Some("Editor"));
        Ok(Self { defs: HashMap::new(), classes: HashMap::new(), stats: None, taken: (0, 0) })
    }

    fn uninit(&mut self) -> anyhow::Result<()> {
        OPEN.store(false, Ordering::Release);
        VEHICLE_PROPERTIES_WANTS_INPUT.store(false, Ordering::Release);
        Ok(())
    }

    fn constant_render(&mut self, ui: &Ui) -> anyhow::Result<()> {
        let mut wants_input = false;
        // SAFETY: `current_editor` only gives a live editor.
        let editor = current_editor().filter(|&e| unsafe { !hidden_by_menu(e) });
        match editor {
            Some(editor) if OPEN.load(Ordering::Acquire) => {
                self.refresh(editor);
                wants_input = self.window(ui);
            },
            None if current_editor().is_none() => {
                // definitions and classes can be freed with the editor; start again next time
                self.stats = None;
                self.taken = (0, 0);
                self.defs.clear();
                self.classes.clear();
            },
            // open in a menu, or closed
            _ => {},
        }
        VEHICLE_PROPERTIES_WANTS_INPUT.store(wants_input, Ordering::Release);
        Ok(())
    }
}

impl VehiclePropertiesTweak {
    fn refresh(&mut self, editor: usize) {
        let now = now_ms();
        if self.taken.1 == editor && now.saturating_sub(self.taken.0) < REFRESH_MS && self.stats.is_some() {
            return;
        }
        if self.taken.1 != editor {
            self.defs.clear();
            self.classes.clear();
        }
        // SAFETY: `editor` is live (from `current_editor`), and this is the render thread, which
        // the overlays read the vehicle from too.
        self.stats = Some(unsafe { vehicle::read_stats(editor, &mut self.defs, &mut self.classes) });
        self.taken = (now, editor);
    }

    /// Draws the window. Returns whether it's using the mouse/keyboard.
    fn window(&mut self, ui: &Ui) -> bool {
        let mut open = true;
        let mut wants_input = false;
        let stats = self.stats.as_ref();
        ui.window(format!("{}###swqols_vehicle_properties", tr("Vehicle Properties")))
            .opened(&mut open)
            .position([60.0, 300.0], Condition::FirstUseEver)
            .size([340.0, 0.0], Condition::FirstUseEver)
            .bg_alpha(0.85)
            .build(|| {
                match stats {
                    Some(stats) => summary(ui, stats),
                    None => ui.text_disabled(tr("Reading the vehicle...")),
                }
                wants_input =
                    ui.is_window_hovered_with_flags(WindowHoveredFlags::ROOT_AND_CHILD_WINDOWS) || ui.is_any_item_active();
            });
        if !open {
            OPEN.store(false, Ordering::Release);
        }
        wants_input
    }
}

/// What each fluid spawner puts in its compartment, by index into `stats.resources`: its fill of
/// the compartment's capacity, but no more than is left after the spawners before it (the game's
/// `min(capacity × fill, free space)`, without its 0.99).
fn compartment_amounts(stats: &VehicleStats) -> HashMap<usize, f32> {
    let mut used: HashMap<Room, f32> = HashMap::new();
    let mut out = HashMap::new();
    for (i, part) in stats.resources.iter().enumerate() {
        if let Some(room @ Room::Sealed { .. }) = part.compartment {
            let used = used.entry(room).or_default();
            let amount = (part.capacity * part.fill).min(part.capacity - *used).max(0.0);
            *used += amount;
            out.insert(i, amount);
        }
    }
    out
}

/// Mass, size and resources.
fn summary(ui: &Ui, stats: &VehicleStats) {
    if stats.components == 0 {
        ui.text_disabled(tr("The vehicle is empty."));
        return;
    }
    let in_rooms = compartment_amounts(stats);
    let tanks: f64 = stats
        .resources
        .iter()
        .filter(|r| matches!(r.resource, Resource::Fluid(_)) && r.compartment.is_none())
        .map(|r| f64::from(r.capacity * r.fill * water::MASS_PER_UNIT))
        .sum();
    let rooms: f64 = in_rooms.values().map(|a| f64::from(a * water::COMPARTMENT_MASS_PER_UNIT)).sum();
    let wet = stats.dry_mass + stats.rocket_fuel_mass + tanks + rooms;

    ui.text(trf("{} components, {} bodies", &[&stats.components, &stats.bodies]));
    ui.text(tr1("Dry mass: {}", format!("{:.1}", stats.dry_mass)));
    if ui.is_item_hovered() {
        ui.tooltip_text(tr("Every component's mass, as the game adds it up for each body."));
    }
    ui.text(tr1("Wet mass: {}", format!("{wet:.1}")));
    if ui.is_item_hovered() {
        ui.tooltip_text(trf(
            "Dry mass {}\n+ solid rocket fuel {}\n+ fluid set in tanks {} (0.1 per litre)\n+ fluid set in compartments {} (0.2 per litre)",
            &[
                &format!("{:.1}", stats.dry_mass),
                &format!("{:.1}", stats.rocket_fuel_mass),
                &format!("{tanks:.1}"),
                &format!("{rooms:.1}"),
            ],
        ));
    }

    if let Some((lo, hi)) = stats.bounds {
        // voxel centres, so add one block for the voxels' own size
        let size: [f64; 3] = std::array::from_fn(|i| hi[i] - lo[i] + BLOCK_M);
        let blocks = size.map(|m| format!("{:.0}", m / BLOCK_M));
        ui.text(trf("Size: {} x {} x {} blocks", &[&blocks[0], &blocks[1], &blocks[2]]));
        if ui.is_item_hovered() {
            ui.tooltip_text(trf(
                "Width x height x length, along the workbench's axes.\n{} x {} x {} m",
                &[&format!("{:.2}", size[0]), &format!("{:.2}", size[1]), &format!("{:.2}", size[2])],
            ));
        }
    }

    if stats.resources.is_empty() {
        return;
    }
    ui.spacing();
    if !ui.collapsing_header(format!("{}###swqols_vehicle_resources", tr("Resources")), TreeNodeFlags::empty()) {
        return;
    }
    let mut groups: BTreeMap<Resource, Vec<usize>> = BTreeMap::new();
    for (i, part) in stats.resources.iter().enumerate() {
        groups.entry(part.resource).or_default().push(i);
    }
    for (resource, indices) in groups {
        // fluids are kept in the game's units and shown in litres, as the game shows them
        let (name, unit, scale) = match resource {
            Resource::Fluid(f) => (
                usize::try_from(f).ok().and_then(|i| water::FLUID_NAMES.get(i)).map_or_else(|| tr1("Fluid {}", f), |n| tr(n).to_owned()),
                "L",
                water::LITRES_PER_UNIT,
            ),
            Resource::Electric => (tr("Electric").to_owned(), "", 1.0),
        };
        // a compartment counts once however many spawners fill it
        let mut seen: HashSet<Room> = HashSet::new();
        let (mut capacity, mut set) = (0.0f32, 0.0f32);
        for &i in &indices {
            let part = &stats.resources[i];
            match part.compartment {
                None => {
                    capacity += part.capacity;
                    set += part.capacity * part.fill;
                },
                Some(room @ Room::Sealed { .. }) => {
                    if seen.insert(room) {
                        capacity += part.capacity;
                    }
                    set += in_rooms.get(&i).copied().unwrap_or(0.0);
                },
                Some(_) => {},
            }
        }
        let percent = if capacity > 0.0 { set / capacity * 100.0 } else { 0.0 };
        let label = trf(
            "{}: {} / {} {} ({}%), {} parts",
            &[&name, &format!("{:.1}", set * scale), &format!("{:.1}", capacity * scale), &unit, &format!("{percent:.0}"), &indices.len()],
        );
        if let Some(_node) = ui.tree_node_config(format!("{label}###res{resource:?}")).push() {
            for &i in &indices {
                part_line(ui, &stats.resources[i], unit, scale, in_rooms.get(&i).copied());
            }
        }
    }
}

/// One tank, battery or fluid spawner in the Resources list; `scale` turns its amounts into `unit`.
fn part_line(ui: &Ui, part: &vehicle::ResourcePart, unit: &str, scale: f32, in_room: Option<f32>) {
    let (text, tip) = match part.compartment {
        None => (
            format!("{}: {:.1} / {:.1} {unit} ({:.0}%)", part.name, part.capacity * part.fill * scale, part.capacity * scale, part.fill * 100.0),
            part.gas_in_liquid_tank.then(|| tr("A gas in a liquid tank: the game fills it to only 1/60 of this at spawn.").to_owned()),
        ),
        Some(Room::Sealed { .. }) => (
            trf(
                "{}: {} / {} L compartment ({}%)",
                &[&part.name, &format!("{:.1}", in_room.unwrap_or(0.0) * scale), &format!("{:.1}", part.capacity * scale), &format!("{:.0}", part.fill * 100.0)],
            ),
            Some(tr("A fluid spawner fills the compartment it opens into, up to its % of the\ncompartment's capacity (less if spawners before it filled it already).").to_owned()),
        ),
        Some(Room::Open) => (
            tr1("{}: compartment isn't sealed", &part.name),
            Some(tr1("Its fluid would leak out. Stand inside it and press {} to see the holes.", compartment_view_key())),
        ),
        Some(Room::None) => (tr1("{}: opens into no compartment", &part.name), None),
        Some(Room::TooBig) => (tr1("{}: compartment too big to work out", &part.name), None),
    };
    if matches!(part.compartment, Some(Room::Open | Room::None | Room::TooBig)) {
        ui.text_colored([1.0, 0.6, 0.2, 1.0], text);
    } else {
        ui.text(text);
    }
    if let Some(tip) = tip {
        if ui.is_item_hovered() {
            ui.tooltip_text(tip);
        }
    }
}

/// The key that shows the compartment view.
fn compartment_view_key() -> String {
    super::editor_overlay::compartment::TOGGLE_KEY.display()
}
