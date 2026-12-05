//! Skips drawing scroll-list entries that are scrolled out of view.
//!
//! `c_ui_element_scroll_container` (vehicle browser, workshop lists, component lists, ...) draws
//! in two passes, vtable `+0x20` (`FUN_140247c00`) and `+0x28` (`FUN_14024c130`). Both push a
//! scissor rect for the container and then walk *every* visible child (generic composite draw,
//! `FUN_1401df950` / `FUN_1401dfb20`), relying on the scissor to clip what's off screen. Scrolling
//! is just a content offset (vtable `+0xe0` returns `(0, scroll)`), so with hundreds of saved
//! vehicles every thumbnail (background, preview image, name, two text rows, icons, buttons) is
//! still drawn every frame.
//!
//! The entries usually aren't direct children: the vehicle browser's scroll container holds a
//! single file-browser grid (load view `+0x98` -> `+0xa0`, filled by `FUN_140253c00`) whose
//! children are the `c_ui_element_file_thumbnail`s. So the hook walks down a few levels,
//! working out each element's rect the same way the game does (`FUN_1401e03d0`: parent
//! position, plus content offset, child position and anchor). Elements entirely outside the container are
//! hidden (`+0x1c` visible flag) for the duration of the draw; partly visible ones are walked
//! into. The flags are put back afterwards. Anything that would have been drawn inside the rect
//! still is, so the result looks identical.
//!
//! The update passes aren't worth culling: per thumbnail they're ~30 virtual calls that mostly
//! compare a flag (alpha propagation via `+0xf0`, button hover state), with no geometry rebuilt
//! unless something changed. The cost is in the draw passes, which emit GL draws per element.

use std::sync::atomic::{AtomicBool, Ordering};

use crate::internals::aob;
use retour::GenericDetour;

use super::settings::toggle::ToggleBuilder;
use super::{Attached, Member};
use crate::internals::ring::Ring;
use crate::internals::ui::{self, child_rect};
use crate::mem::{rd, wr, FnSlot};


static ENABLED: AtomicBool = AtomicBool::new(false);

// `draw(this, ctx, render, r9, x, y)`: x/y are the container's absolute position.
type DrawFn = extern "C" fn(*mut u8, usize, usize, usize, f32, f32);
static DRAW_FN: FnSlot<DrawFn> = FnSlot::new();
static DRAW2_FN: FnSlot<DrawFn> = FnSlot::new();

// How far below the scroll container to look: 1 = its children, 2 = the grid's thumbnails,
// 3 = a partly visible thumbnail's parts.
const MAX_DEPTH: u32 = 3;
// Sanity bound on a child ring before we trust it.
const MAX_CHILDREN: u32 = 1 << 20;

/// Clip rect in absolute coordinates.
struct Clip {
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
}

/// Hides every visible descendant of `el` (drawn at `px`, `py`) that lies entirely outside
/// `clip`, down to `MAX_DEPTH`, recording them in `culled`.
unsafe fn cull_children(el: usize, px: f32, py: f32, clip: &Clip, depth: u32, culled: &mut Vec<usize>) {
    let Some(children) = Ring::at(el + ui::off::CHILDREN).filter(|r| r.len() <= MAX_CHILDREN) else {
        return;
    };
    for child in children.ptrs() {
        if child == 0 || rd::<u8>(child + ui::off::VISIBLE) == 0 {
            continue;
        }
        let (cx, cy, cw, ch) = child_rect(el, child, px, py);
        // Negative sizes mean "fill parent"; leave those alone.
        if cw < 0.0 || ch < 0.0 {
            continue;
        }
        if cx + cw < clip.x0 || cx > clip.x1 || cy + ch < clip.y0 || cy > clip.y1 {
            wr::<u8>(child + ui::off::VISIBLE, 0);
            culled.push(child);
        } else if depth < MAX_DEPTH {
            cull_children(child, cx, cy, clip, depth + 1, culled);
        }
    }
}

/// Hides the descendants of `this` that are entirely outside it, runs `draw`, then restores them.
#[allow(clippy::many_single_char_names)]
unsafe fn culled_draw(
    draw: DrawFn,
    this: *mut u8,
    ctx: usize,
    render: usize,
    r9: usize,
    x: f32,
    y: f32,
) {
    if !ENABLED.load(Ordering::Relaxed) || this.is_null() {
        draw(this, ctx, render, r9, x, y);
        return;
    }
    let el = this as usize;
    let w = rd::<f32>(el + ui::off::SIZE);
    let h = rd::<f32>(el + ui::off::SIZE + 4);
    if !(w > 0.0 && h > 0.0) {
        draw(this, ctx, render, r9, x, y);
        return;
    }

    thread_local! {
        // Reused between frames (and between the two passes) to avoid allocating per draw.
        static CULLED: std::cell::RefCell<Vec<usize>> = const { std::cell::RefCell::new(Vec::new()) };
    }
    // Scroll containers can be nested; take the buffer out so an inner draw gets its own.
    let mut culled = CULLED.with(std::cell::RefCell::take);
    culled.clear();

    let clip = Clip { x0: x, y0: y, x1: x + w, y1: y + h };
    cull_children(el, x, y, &clip, 1, &mut culled);

    draw(this, ctx, render, r9, x, y);

    for &child in &culled {
        wr::<u8>(child + ui::off::VISIBLE, 1);
    }
    CULLED.with(|c| *c.borrow_mut() = culled);
}

pub struct ScrollListCullingTweak {
    _draw: GenericDetour<DrawFn>,
    _draw2: GenericDetour<DrawFn>,
}

impl Member for ScrollListCullingTweak {
    fn attach<'b, 'r>(toggle: ToggleBuilder<'b, 'r>) -> Attached<'b, 'r, Self> {
        extern "C" fn draw_hook(this: *mut u8, ctx: usize, render: usize, r9: usize, x: f32, y: f32) {
            unsafe { culled_draw(DRAW_FN.get(), this, ctx, render, r9, x, y) }
        }
        extern "C" fn draw2_hook(this: *mut u8, ctx: usize, render: usize, r9: usize, x: f32, y: f32) {
            unsafe { culled_draw(DRAW2_FN.get(), this, ctx, render, r9, x, y) }
        }

        let region = toggle.builder().region;

        // Both draw passes of c_ui_element_scroll_container share this prologue (they differ
        // only in which child pass they call after setting the scissor). Lower address is the
        // `+0x20` pass, higher the `+0x28` one; they're hooked identically either way.
        let mut matches = aob::SCROLL_CONTAINER_DRAW.find_all(region)?;
        matches.sort_unstable();
        if matches.len() != 2 {
            let found = format!("{} matches, expected 2", matches.len());
            return Err(aob::SCROLL_CONTAINER_DRAW.error(&found));
        }

        // SAFETY: both matches are entries of the scroll container's draw passes.
        let (draw, draw2) = unsafe {
            let draw = DRAW_FN.detour(matches[0], draw_hook)?;
            let draw2 = DRAW2_FN.detour(matches[1], draw2_hook)?;
            draw.enable()?;
            draw2.enable()?;
            (draw, draw2)
        };

        Ok((Self { _draw: draw, _draw2: draw2 }, toggle.on_value_changed(|v| ENABLED.store(v, Ordering::Relaxed))))
    }

    fn uninit(&mut self) -> anyhow::Result<()> {
        ENABLED.store(false, Ordering::Relaxed);
        Ok(())
    }
}
