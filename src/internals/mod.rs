//! What the suite knows about the game's internals: where its code is ([`aob`]) and how its
//! structures are laid out (everything else). Tweaks decide what to do; the modules here know
//! how the game is built, so a game update is fixed here.
//!
//! Offsets are for 1.15.32 unless a module says otherwise. Checked against 1.15.28/29 (2026-12-13):
//! only the solid rocket's moved (the sound object components embed grew).

pub mod ambient_field;
pub mod aob;
pub mod bounding_sphere;
pub mod compartment;
pub mod crash_report;
pub mod crt;
pub mod editor;
pub mod file_list;
pub mod map;
pub mod joint;
pub mod game_step;
pub mod gl_window;
pub mod menu;
pub mod microcontroller;
pub mod mm_string;
pub mod node_graph;
pub mod paint_ui;
pub mod path_string;
pub mod physics;
pub mod properties;
pub mod respawn;
pub mod ring;
pub mod room_lookup;
pub mod skin_start;
pub mod rtti;
pub mod scene_object;
pub mod server_list;
pub mod transition;
pub mod translation;
pub mod ui;
pub mod vehicle;
pub mod voxel_tree;
pub mod world_wrap;
pub mod vehicle_xml;
