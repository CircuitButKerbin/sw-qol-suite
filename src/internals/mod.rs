//! What the suite knows about the game's internals: where its code is ([`aob`]) and how its
//! structures are laid out (everything else). Tweaks decide what to do; the modules here know
//! how the game is built, so a game update is fixed here.
//!
//! Offsets are for 1.15.28 unless a module says otherwise.

pub mod aob;
pub mod compartment;
pub mod crash_report;
pub mod crt;
pub mod editor;
pub mod file_list;
pub mod microcontroller;
pub mod menu;
pub mod mm_string;
pub mod node_graph;
pub mod paint_ui;
pub mod path_string;
pub mod properties;
pub mod ring;
pub mod rtti;
pub mod transition;
pub mod translation;
pub mod ui;
pub mod vehicle;
