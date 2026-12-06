//! A faster version of the pass `load_save` runs to merge graph nodes that are close together
//! (`FUN_140293340`): see [`crate::internals::node_graph`] for what it does and how.
//!
//! Measured on 1.15.27: the game's pass takes about 2 s of a world load for 31 000 nodes.
//!
//! The hook reads the graph, works out the result and writes it back. When the result can't
//! be worked out (the graph has something the fast version doesn't reproduce), the game's pass
//! runs as before. While a profile runs with the tweak off, the fast result is worked out
//! anyway and compared with what the game's pass leaves, and the profile says whether they
//! agree: the way to check the fast version on a real world before trusting it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use crate::internals::node_graph::{self, Allocator, Kept, Node};
use crate::internals::aob;
use crate::mem::{call_target, FnSlot};

use super::settings::toggle::ToggleBuilder;
use super::{profiler, Attached, Member};

static ENABLED: AtomicBool = AtomicBool::new(false);

type MergeFn = extern "system" fn(usize);
static MERGE_FN: FnSlot<MergeFn> = FnSlot::new();
static SET_EDGE_CAP_FN: FnSlot<extern "system" fn(usize, u32)> = FnSlot::new();
static FREE_FN: FnSlot<extern "system" fn(usize)> = FnSlot::new();

fn ms(since: Instant) -> f64 {
    since.elapsed().as_secs_f64() * 1000.0
}

/// Whether `after` (the graph the game's pass left) is `kept` of `before`.
fn agrees(before: &[Node], kept: &[Kept], after: &[Node]) -> bool {
    kept.len() == after.len()
        && kept.iter().zip(after).all(|(k, a)| {
            before.get(k.from as usize).is_some_and(|b| {
                k.edges == a.edges && b.pos.iter().zip(&a.pos).all(|(x, y)| x.to_bits() == y.to_bits())
            })
        })
}

extern "system" fn merge_hook(nodes: usize) {
    // the merge can take seconds, on the loading thread: hold off an eject until it returns
    let _busy = crate::unload::Busy::enter();
    let original = MERGE_FN.get();
    let (enabled, recording) = (ENABLED.load(Ordering::Acquire), profiler::recording());
    if !enabled && !recording {
        return original(nodes);
    }

    let started = Instant::now();
    // SAFETY: the game passes its ring of nodes, and nothing else uses it during this call.
    let before = unsafe { node_graph::read(nodes) };
    let kept = before.as_deref().and_then(node_graph::merge_close);
    let fast_ms = ms(started);
    let count = before.as_ref().map_or(0, Vec::len);

    let alloc = SET_EDGE_CAP_FN.try_get().zip(FREE_FN.try_get());
    if let (true, Some(kept), Some((set_edge_cap, free))) = (enabled, &kept, alloc) {
        let started = Instant::now();
        // SAFETY: as above; the graph is as `read` found it.
        unsafe { node_graph::write(nodes, kept, Allocator { set_edge_cap, free }) };
        profiler::probe(format!(
            "node merge, fast version: {count} nodes in, {} out, {:.1} ms",
            kept.len(),
            fast_ms + ms(started)
        ));
        return;
    }

    let started = Instant::now();
    original(nodes);
    let game_ms = ms(started);
    if !recording {
        return;
    }
    // SAFETY: as above.
    let after = unsafe { node_graph::read(nodes) };
    let out = after.as_ref().map_or(0, Vec::len);
    let verdict = match (&before, &kept, &after) {
        (Some(before), Some(kept), Some(after)) => {
            if agrees(before, kept, after) {
                format!("the fast version gives the SAME graph, in {fast_ms:.1} ms")
            } else {
                format!("the fast version gives a DIFFERENT graph ({} nodes)", kept.len())
            }
        },
        (Some(_), None, _) => "the fast version can't do this graph".to_owned(),
        _ => "the graph couldn't be read".to_owned(),
    };
    profiler::probe(format!(
        "node merge, game's version (FUN_140293340): {count} nodes in, {out} out, {game_ms:.1} ms; {verdict}"
    ));
}

pub struct FastNodeMergeTweak {
    detour: Option<crate::mem::Hook<MergeFn>>,
}

impl Member for FastNodeMergeTweak {
    fn attach<'b, 'r>(toggle: ToggleBuilder<'b, 'r>) -> Attached<'b, 'r, Self> {
        let addr = aob::MERGE_CLOSE_NODES.find(toggle.builder().region)?;
        // SAFETY: the pattern matches the entry of the node merge (ring in RCX); the two calls
        // are at these offsets in it on the build the pattern is for, and `call_target` fails
        // if there is no call there.
        let detour = unsafe {
            SET_EDGE_CAP_FN.set(call_target(addr + node_graph::off::MERGE_SET_EDGE_CAP_CALL)?);
            FREE_FN.set(call_target(addr + node_graph::off::MERGE_FREE_CALL)?);
            MERGE_FN.hook(addr, merge_hook)?
        };

        Ok((Self { detour: Some(detour) }, toggle.on_value_changed(|v| ENABLED.store(v, Ordering::Release))))
    }

    fn uninit(&mut self) -> anyhow::Result<()> {
        ENABLED.store(false, Ordering::Release);
        if let Some(detour) = self.detour.take() {
            // SAFETY: the detour is ours; nothing else patches this function.
            unsafe { detour.disable()? };
        }
        Ok(())
    }
}
