//! Drawing over the game's 3D view: a camera to project world points with, and a painter that
//! records lines, dots, text and polygons and hands them to `ImGui`.
//!
//! Nothing here knows where the camera comes from or what is being drawn, so it serves any
//! overlay, in the editor or in the world: build a [`Camera`] from whatever view the game is
//! rendering, draw through a [`Painter`] in world coordinates, and [`Painter::flush`] it once
//! per frame. The editor's overlays are in [`crate::tweaks::editor_overlay`].

// vector maths reads better with x/y/z/a/b names
#![allow(clippy::many_single_char_names, clippy::similar_names)]
#![allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]

use std::cell::{Cell, RefCell};
use std::ffi::CString;

use hudhook::imgui::{sys, ImColor32, Ui, WindowFlags};

// ---------------------------------------------------------------------------------------
// projection (the game's camera, `FUN_140194bc0`: dir = fwd + tan(fov/2)·(right·x·aspect − up·y))

/// A perspective view of the world, for turning world points into screen points and back.
pub struct Camera {
    pos: [f64; 3],
    fwd: [f64; 3],
    up: [f64; 3],
    right: [f64; 3],
    tan_half: f64,
    size: [f32; 2],
}

/// Distance of the near plane: nothing closer to the camera than this is drawn.
const NEAR: f64 = 0.05;

impl Camera {
    /// `pos` is the eye, in world space; `fwd`, `up` and `right` are the view's unit axes;
    /// `fov` is the full vertical angle in radians; `size` is the viewport in pixels
    /// (`ui.io().display_size`).
    #[must_use]
    pub fn new(pos: [f64; 3], fwd: [f32; 3], up: [f32; 3], right: [f32; 3], fov: f32, size: [f32; 2]) -> Self {
        let v = |f: [f32; 3]| [f64::from(f[0]), f64::from(f[1]), f64::from(f[2])];
        Self { pos, fwd: v(fwd), up: v(up), right: v(right), tan_half: f64::from(fov * 0.5).tan(), size }
    }

    /// World ray through screen point `s`: (origin, direction), inverse of [`Self::screen`].
    #[must_use]
    pub fn ray(&self, s: [f32; 2]) -> ([f64; 3], [f64; 3]) {
        let aspect = f64::from(self.size[0]) / f64::from(self.size[1].max(1.0));
        let x = (f64::from(s[0]) / f64::from(self.size[0].max(1.0))) * 2.0 - 1.0;
        let y = 1.0 - (f64::from(s[1]) / f64::from(self.size[1].max(1.0))) * 2.0;
        let (a, b) = (x * self.tan_half * aspect, y * self.tan_half);
        let d = [
            self.fwd[0] + self.right[0] * a + self.up[0] * b,
            self.fwd[1] + self.right[1] * a + self.up[1] * b,
            self.fwd[2] + self.right[2] * a + self.up[2] * b,
        ];
        (self.pos, d)
    }

    /// `p` in view space: (right, up, forward) of the camera.
    #[must_use]
    pub fn view(&self, p: [f64; 3]) -> [f64; 3] {
        let d = [p[0] - self.pos[0], p[1] - self.pos[1], p[2] - self.pos[2]];
        let dot = |a: [f64; 3]| a[0] * d[0] + a[1] * d[1] + a[2] * d[2];
        [dot(self.right), dot(self.up), dot(self.fwd)]
    }

    /// Screen point of the view-space point `v` (see [`Self::view`]); `v` must be in front of
    /// the camera.
    #[must_use]
    pub fn screen(&self, v: [f64; 3]) -> [f32; 2] {
        let aspect = f64::from(self.size[0]) / f64::from(self.size[1].max(1.0));
        let x = v[0] / (v[2] * self.tan_half * aspect);
        let y = v[1] / (v[2] * self.tan_half);
        #[allow(clippy::cast_possible_truncation)]
        [
            (f64::midpoint(x, 1.0) * f64::from(self.size[0])) as f32,
            ((1.0 - y) * 0.5 * f64::from(self.size[1])) as f32,
        ]
    }

    /// Screen point of the world point `p`; `None` if it is behind the camera.
    #[must_use]
    pub fn point(&self, p: [f64; 3]) -> Option<[f32; 2]> {
        let v = self.view(p);
        (v[2] > NEAR).then(|| self.screen(v))
    }

    /// Screen points of the world segment `a`-`b`, clipped against the near plane; `None` if
    /// all of it is behind the camera.
    #[must_use]
    pub fn segment(&self, a: [f64; 3], b: [f64; 3]) -> Option<([f32; 2], [f32; 2])> {
        let (mut va, mut vb) = (self.view(a), self.view(b));
        if va[2] <= NEAR && vb[2] <= NEAR {
            return None;
        }
        let clip = |from: [f64; 3], to: [f64; 3]| {
            let t = (NEAR - from[2]) / (to[2] - from[2]);
            [from[0] + (to[0] - from[0]) * t, from[1] + (to[1] - from[1]) * t, NEAR]
        };
        if va[2] <= NEAR {
            va = clip(va, vb);
        } else if vb[2] <= NEAR {
            vb = clip(vb, va);
        }
        Some((self.screen(va), self.screen(vb)))
    }
}

// ---------------------------------------------------------------------------------------
// drawing

/// One recorded draw call (screen space).
pub enum Prim {
    Line([f32; 2], [f32; 2], u32, f32),
    Circle([f32; 2], f32, u32, bool),
    Text([f32; 2], u32, String),
    /// filled convex polygon
    Poly(Vec<[f32; 2]>, u32),
}

/// Vertices one `ImGui` draw list may hold before we move on to the next one. The renderer
/// (hudhook's `OpenGL3` backend) has no `RENDERER_HAS_VTX_OFFSET`, so with 16-bit indices a
/// list past 65 535 vertices trips `ImGui`'s assert and crashes. A single primitive adds at
/// most a few hundred vertices, so this leaves plenty of headroom.
const VTX_BUDGET: i32 = 60_000;
/// Extra full-screen windows (each with its own draw list) used once the background list is
/// full; anything beyond is dropped and reported.
const MAX_OVERFLOW_LISTS: usize = 16;
#[allow(clippy::cast_possible_wrap)]
const ALWAYS: i32 = sys::ImGuiCond_Always as i32;

/// Collects an overlay's primitives, then spreads them over as many draw lists as needed.
pub struct Painter {
    prims: RefCell<Vec<Prim>>,
    /// Screen offset (pixels) added to everything pushed: see [`Self::set_offset`].
    offset: Cell<[f32; 2]>,
    /// The view everything is projected with.
    pub cam: Camera,
}

impl Painter {
    #[must_use]
    pub fn new(cam: Camera) -> Self {
        Self { prims: RefCell::new(vec![]), offset: Cell::new([0.0, 0.0]), cam }
    }

    /// Moves everything drawn from now on by `offset` pixels on screen, until set again
    /// (`[0.0, 0.0]` to stop). Used to draw overlapping things side by side.
    pub fn set_offset(&self, offset: [f32; 2]) {
        self.offset.set(offset);
    }

    /// Adds an already projected primitive (moved by the current [`offset`](Self::set_offset)).
    pub fn push(&self, mut prim: Prim) {
        let o = self.offset.get();
        if o != [0.0, 0.0] {
            let m = |p: &mut [f32; 2]| {
                p[0] += o[0];
                p[1] += o[1];
            };
            match &mut prim {
                Prim::Line(a, b, ..) => {
                    m(a);
                    m(b);
                },
                Prim::Circle(c, ..) | Prim::Text(c, ..) => m(c),
                Prim::Poly(points, _) => points.iter_mut().for_each(m),
            }
        }
        self.prims.borrow_mut().push(prim);
    }

    /// Line between two world points.
    pub fn line(&self, a: [f64; 3], b: [f64; 3], col: [f32; 4], thickness: f32) {
        if let Some((sa, sb)) = self.cam.segment(a, b) {
            self.push(Prim::Line(sa, sb, ImColor32::from(col).to_bits(), thickness));
        }
    }

    /// Circle of `radius` pixels at a world point.
    pub fn dot(&self, p: [f64; 3], col: [f32; 4], radius: f32, filled: bool) {
        if let Some(s) = self.cam.point(p) {
            self.push(Prim::Circle(s, radius, ImColor32::from(col).to_bits(), filled));
        }
    }

    /// Text beside a world point.
    pub fn text(&self, p: [f64; 3], col: [f32; 4], text: &str) {
        if let Some(s) = self.cam.point(p) {
            self.push(Prim::Text([s[0] + 4.0, s[1] - 7.0], ImColor32::from(col).to_bits(), text.to_owned()));
        }
    }

    /// Arrow between two world points, with its head at `b`.
    pub fn arrow(&self, a: [f64; 3], b: [f64; 3], col: [f32; 4], thickness: f32) {
        self.line(a, b, col, thickness);
        if let (Some(sa), Some(sb)) = (self.cam.point(a), self.cam.point(b)) {
            let (dx, dy) = (sb[0] - sa[0], sb[1] - sa[1]);
            let l = (dx * dx + dy * dy).sqrt();
            if l > 6.0 {
                let (ux, uy) = (dx / l * 7.0, dy / l * 7.0);
                let c = ImColor32::from(col).to_bits();
                self.push(Prim::Line(sb, [sb[0] - ux - uy * 0.6, sb[1] - uy + ux * 0.6], c, thickness));
                self.push(Prim::Line(sb, [sb[0] - ux + uy * 0.6, sb[1] - uy - ux * 0.6], c, thickness));
            }
        }
    }

    /// Draws everything: into the background list first, then into extra invisible full-screen
    /// windows whenever the current list nears [`VTX_BUDGET`]. Returns how many primitives were
    /// dropped (0 unless even [`MAX_OVERFLOW_LISTS`] extra lists weren't enough).
    pub fn flush(self, ui: &Ui) -> usize {
        let prims = self.prims.into_inner();
        let size = ui.io().display_size;
        let mut next = 0;
        unsafe {
            next = draw_prims(sys::igGetBackgroundDrawList(), &prims, next, size);
            let flags = (WindowFlags::NO_DECORATION
                | WindowFlags::NO_INPUTS
                | WindowFlags::NO_BACKGROUND
                | WindowFlags::NO_SAVED_SETTINGS
                | WindowFlags::NO_FOCUS_ON_APPEARING
                | WindowFlags::NO_BRING_TO_FRONT_ON_FOCUS
                | WindowFlags::NO_NAV
                | WindowFlags::NO_MOVE)
                .bits();
            #[allow(clippy::cast_possible_wrap)]
            let flags = flags as i32;
            for i in 0..MAX_OVERFLOW_LISTS {
                if next >= prims.len() {
                    break;
                }
                let name = CString::new(format!("##swqols_overlay_{i}")).unwrap_or_default();
                sys::igSetNextWindowPos(sys::ImVec2::new(0.0, 0.0), ALWAYS, sys::ImVec2::zero());
                sys::igSetNextWindowSize(sys::ImVec2::new(size[0], size[1]), ALWAYS);
                if sys::igBegin(name.as_ptr(), std::ptr::null_mut(), flags) {
                    next = draw_prims(sys::igGetWindowDrawList(), &prims, next, size);
                }
                sys::igEnd();
            }
        }
        prims.len() - next
    }
}

/// Draws `prims[from..]` into `dl` until it holds [`VTX_BUDGET`] vertices; returns where it stopped.
unsafe fn draw_prims(dl: *mut sys::ImDrawList, prims: &[Prim], from: usize, size: [f32; 2]) -> usize {
    if dl.is_null() {
        return prims.len();
    }
    let v = |p: [f32; 2]| sys::ImVec2::new(p[0], p[1]);
    // the whole screen, so a window's padding doesn't clip the overlay
    sys::ImDrawList_PushClipRect(dl, sys::ImVec2::zero(), v(size), false);
    let mut i = from;
    while i < prims.len() && (*dl).VtxBuffer.Size < VTX_BUDGET {
        match &prims[i] {
            Prim::Line(a, b, col, thickness) => sys::ImDrawList_AddLine(dl, v(*a), v(*b), *col, *thickness),
            Prim::Circle(c, r, col, true) => sys::ImDrawList_AddCircleFilled(dl, v(*c), *r, *col, 0),
            Prim::Circle(c, r, col, false) => sys::ImDrawList_AddCircle(dl, v(*c), *r, *col, 0, 2.0),
            Prim::Text(p, col, text) => {
                let s = text.as_ptr().cast::<std::ffi::c_char>();
                sys::ImDrawList_AddText_Vec2(dl, v(*p), *col, s, s.add(text.len()));
            },
            Prim::Poly(points, col) => {
                let points: Vec<sys::ImVec2> = points.iter().map(|&p| v(p)).collect();
                #[allow(clippy::cast_possible_wrap)]
                sys::ImDrawList_AddConvexPolyFilled(dl, points.as_ptr(), points.len() as i32, *col);
            },
        }
        i += 1;
    }
    sys::ImDrawList_PopClipRect(dl);
    i
}

// ---------------------------------------------------------------------------------------
// colours

/// RGB (each 0..=1) of a hue/saturation/value colour (each 0..=1; the hue wraps).
#[must_use]
pub fn hsv(h: f32, s: f32, v: f32) -> (f32, f32, f32) {
    let h = h.fract() * 6.0;
    let c = v * s;
    let x = c * (1.0 - ((h % 2.0) - 1.0).abs());
    let (r, g, b) = match h as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    (r + v - c, g + v - c, b + v - c)
}

pub const RED: [f32; 4] = [1.0, 0.2, 0.2, 0.9];
pub const GREEN: [f32; 4] = [0.2, 1.0, 0.3, 0.95];
pub const ORANGE: [f32; 4] = [1.0, 0.6, 0.1, 0.95];
pub const GREY: [f32; 4] = [0.75, 0.75, 0.75, 0.8];
pub const MAGENTA: [f32; 4] = [1.0, 0.2, 1.0, 0.95];
pub const CYAN: [f32; 4] = [0.2, 0.9, 1.0, 0.9];
pub const AXIS: [[f32; 4]; 3] = [[1.0, 0.25, 0.25, 1.0], [0.3, 1.0, 0.3, 1.0], [0.35, 0.55, 1.0, 1.0]];

// ---------------------------------------------------------------------------------------
// screen-space geometry

/// Convex hull of screen points (monotone chain).
#[must_use]
pub fn convex_hull(mut pts: Vec<[f32; 2]>) -> Vec<[f32; 2]> {
    pts.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
    pts.dedup();
    if pts.len() < 3 {
        return pts;
    }
    let cross = |o: [f32; 2], a: [f32; 2], b: [f32; 2]| (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0]);
    let mut hull: Vec<[f32; 2]> = Vec::with_capacity(pts.len() * 2);
    for pass in 0..2 {
        let start = hull.len();
        let iter: Box<dyn Iterator<Item = &[f32; 2]>> =
            if pass == 0 { Box::new(pts.iter()) } else { Box::new(pts.iter().rev()) };
        for &p in iter {
            while hull.len() >= start + 2 && cross(hull[hull.len() - 2], hull[hull.len() - 1], p) <= 0.0 {
                hull.pop();
            }
            hull.push(p);
        }
        hull.pop();
    }
    hull
}

/// Whether `p` is inside the convex polygon `poly` (either winding).
#[must_use]
pub fn in_convex(poly: &[[f32; 2]], p: [f32; 2]) -> bool {
    if poly.len() < 3 {
        return false;
    }
    // which side of the edges the point has been on so far (None: only on edge lines)
    let mut side: Option<bool> = None;
    for i in 0..poly.len() {
        let (a, b) = (poly[i], poly[(i + 1) % poly.len()]);
        let c = (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]);
        if c.abs() > 1e-6 {
            if side.is_some_and(|s| s != (c > 0.0)) {
                return false;
            }
            side = Some(c > 0.0);
        }
    }
    true
}
