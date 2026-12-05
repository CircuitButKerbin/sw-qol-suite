//! The Performance tab's optimisation toggles. Each one switches several tweaks ([`Member`]s)
//! together: the user picks what to speed up, not which routine to replace.
//!
//! | Toggle | Members |
//! |---|---|
//! | General Optimizations | `fast_sorted_insert`, `fast_translations`, `fast_path_strings` |
//! | Editor Optimizations | `scroll_list_culling`, `lazy_thumbnails`, `fast_file_lookup` |
//! | Loading Optimizations | `missing_files` |
//! | Experimental Loading Optimizations | `multithreaded_loading`, `fast_node_merge` |
//!
//! To add a tweak to one, implement [`Member`] for it and name it in the group's `members`.

use super::fast_file_lookup::FastFileLookupTweak;
use super::fast_node_merge::FastNodeMergeTweak;
use super::fast_path_strings::FastPathStringsTweak;
use super::fast_sorted_insert::FastSortedInsertTweak;
use super::fast_translations::FastTranslationsTweak;
use super::lazy_thumbnails::LazyThumbnailsTweak;
use super::missing_files::MissingFilesTweak;
use super::multithreaded_loading::MultithreadedLoadingTweak;
use super::scroll_list_culling::ScrollListCullingTweak;
use super::{Defaults, Member, Tweak, TweakBuilder, TweakConfig};
use crate::i18n::mark;

/// The category all of these are shown under.
const CATEGORY: &str = "Performance";
/// Config key of each group's toggle.
const KEY: &str = "enabled";

/// Declares a group: a tweak with one toggle, which every member attaches itself to. The label
/// and the tooltip are given through `mark(..)`, which is what gets them into the translation
/// template (`build.rs` can't see through the macro).
macro_rules! group {
    (
        $(#[$doc:meta])*
        $name:ident, config: $config:literal, label: $label:expr, defaults: $defaults:expr,
        tooltip: $tooltip:expr,
        members: { $($field:ident: $member:ty),+ $(,)? }
    ) => {
        $(#[$doc])*
        pub struct $name {
            $($field: $member,)+
        }

        impl TweakConfig for $name {
            const CONFIG_ID: &'static str = $config;
        }

        impl Tweak for $name {
            fn new(builder: &mut TweakBuilder) -> anyhow::Result<Self>
            where
                Self: Sized,
            {
                builder.set_category(Some(CATEGORY));
                let toggle = builder.toggle($label, $defaults).tooltip($tooltip).config_key(KEY);
                $(let ($field, toggle) = <$member>::attach(toggle)?;)+
                toggle.build()?;
                $(<$member>::settings(builder)?;)+
                Ok(Self { $($field,)+ })
            }

            fn uninit(&mut self) -> anyhow::Result<()> {
                // every member gets its turn, whatever the ones before it said
                let mut result = Ok(());
                $(result = result.and(self.$field.uninit());)+
                result
            }

            fn constant_render(&mut self, ui: &hudhook::imgui::Ui) -> anyhow::Result<()> {
                $(self.$field.constant_render(ui)?;)+
                Ok(())
            }
        }
    };
}

group! {
    /// Things that are slow everywhere in the game.
    GeneralOptimizations,
    config: "general_optimizations",
    label: mark("General Optimizations"),
    defaults: Defaults::new(true, false),
    tooltip: mark("Replaces slow routines the game uses all over its menus:\n\
              - looking up a UI text scanned the whole translation table every time, which was\n  \
                most of the hang when a workbench opens. The table is indexed instead.\n\
              - registering a UI text shuffled a long list one entry at a time, tens of thousands\n  \
                of times while a world loads. The entries are moved at once instead.\n\
              - turning a file's path into text set up a whole language environment for every\n  \
                file in a folder listing. The path is converted directly instead.\n\
              Nothing looks or behaves differently."),
    members: {
        sorted_insert: FastSortedInsertTweak,
        translations: FastTranslationsTweak,
        path_strings: FastPathStringsTweak,
    }
}

group! {
    /// The vehicle editor's file lists.
    EditorOptimizations,
    config: "editor_optimizations",
    label: mark("Editor Optimizations"),
    defaults: Defaults::new(true, false),
    tooltip: mark("Speeds up the workbench's lists (like the vehicle browser) with many saved vehicles:\n\
              - entries scrolled out of view are no longer drawn every frame.\n\
              - a vehicle's preview image is loaded the first time it is shown, instead of all of\n  \
                them when the workbench opens.\n\
              - checking whether a file is already listed no longer copies every listed path,\n  \
                which took seconds when the workbench opens (worst on Windows)."),
    members: {
        list_culling: ScrollListCullingTweak,
        thumbnails: LazyThumbnailsTweak,
        file_lookup: FastFileLookupTweak,
    }
}

group! {
    /// World loading, the parts that are known to be safe.
    LoadingOptimizations,
    config: "loading_optimizations",
    label: mark("Loading Optimizations"),
    defaults: Defaults::new(true, false),
    tooltip: mark("While loading a world the game looks for thousands of optional data files that\n\
              don't exist. On Linux (Proton) each of those lookups is slow. This remembers what\n\
              is in each game data folder and answers them straight away, which can cut world\n\
              load time by more than half there. Little difference on Windows."),
    members: { missing_files: MissingFilesTweak }
}

group! {
    /// World loading, the parts that haven't seen enough use to be trusted.
    ExperimentalLoadingOptimizations,
    config: "experimental_loading_optimizations",
    label: mark("Experimental Loading Optimizations"),
    defaults: Defaults::new(false, false),
    tooltip: mark("EXPERIMENTAL! Further changes to world loading that haven't been tested much:\n\
              - loads the game's assets on a second thread.\n\
              - replaces the pass that merges close-together graph nodes (about 2 seconds) with a\n  \
                faster one that gives the same result.\n\
              If something is missing from a world after loading it, turn this off first."),
    members: { multithreaded: MultithreadedLoadingTweak, node_merge: FastNodeMergeTweak }
}
