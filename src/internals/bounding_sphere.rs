//! The bounding sphere the renderer fits around a camera's view (`FUN_14018fe50`, called from
//! `FUN_1406d0070`, which builds an orthographic camera around it: probably the sun's shadow
//! camera). stormworks-internals `notes/far-position-hangs.md`.
//!
//! Offsets are for 1.15.33.

/// The game's points: 8 of `f64 × 3`.
pub const POINT_COUNT: usize = 8;
pub const POINTS_SIZE: usize = POINT_COUNT * 24;

pub mod off {
    /// Output: `f64 × 3` centre.
    pub const OUT_CENTRE: usize = 0x0;
    /// Output: `f32` radius.
    pub const OUT_RADIUS: usize = 0x18;
}

/// How many times larger than the step between doubles at the points the points' spread must
/// be for the game's fit to be safe. The game's fit (Ritter's) restarts after every growth of
/// the sphere and grows it by at least about a 4000th of its radius each time (a point counts
/// as outside past `r² · 1.001`); when that is not more than the step between doubles there,
/// the centre does not move and the same point is outside forever. 2¹⁶ leaves a wide margin.
const SAFE_SPREAD_IN_STEPS: f64 = 65536.0;

pub type Points = [[f64; 3]; POINT_COUNT];

/// Whether the game's fit can be trusted to end for `points`: all finite, or with a NaN (every
/// comparison is then false and it ends at once), and spread over many more than the step
/// between doubles at their magnitude.
#[must_use]
pub fn game_fit_ends(points: &Points) -> bool {
    if points.iter().flatten().any(|c| !c.is_finite()) {
        // NaN ends at once; ±inf makes every distance and the radius infinite, and
        // `inf < inf` is false: the game's loop does not restart either.
        return true;
    }
    let (lo, hi) = bounds(points);
    let spread = (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f64::max);
    let magnitude = points.iter().flatten().map(|c| c.abs()).fold(0.0, f64::max);
    // the gap between doubles near `magnitude` is at most `magnitude · 2⁻⁵²`
    spread > magnitude * f64::EPSILON * SAFE_SPREAD_IN_STEPS
}

/// A sphere around all of `points`: the centre of their box, and a radius out to the farthest
/// one, rounded up to an `f32`. Larger than the game's fit by up to √3, but always computed in
/// one pass.
#[must_use]
pub fn enclosing_sphere(points: &Points) -> ([f64; 3], f32) {
    let (lo, hi) = bounds(points);
    let centre = [0, 1, 2].map(|a| lo[a] * 0.5 + hi[a] * 0.5);
    let r = points
        .iter()
        .map(|p| (0..3).map(|a| (p[a] - centre[a]).powi(2)).sum::<f64>().sqrt())
        .fold(0.0, f64::max);
    #[allow(clippy::cast_possible_truncation)]
    let mut radius = r as f32;
    if f64::from(radius) < r {
        radius = radius.next_up();
    }
    (centre, radius)
}

fn bounds(points: &Points) -> ([f64; 3], [f64; 3]) {
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    for p in points {
        for a in 0..3 {
            lo[a] = lo[a].min(p[a]);
            hi[a] = hi[a].max(p[a]);
        }
    }
    (lo, hi)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The corners from the hung game (8e17 m out): two values 4 m apart on y.
    fn hung() -> Points {
        let a = [8.165_759_272_899_919_4e17, -18_825_486_294_198_876.0, -2.161_482_228_274_508_5e17];
        let b = [a[0], -18_825_486_294_198_872.0, a[2]];
        [a, a, a, a, b, b, b, b]
    }

    /// A view frustum near the origin: a 1 m near plane and a 2 km far plane.
    fn frustum(at: f64) -> Points {
        let mut p = [[0.0; 3]; 8];
        for (i, c) in p.iter_mut().enumerate() {
            let (half, z) = if i < 4 { (0.5, 0.1) } else { (1000.0, 2000.0) };
            let sx = if i & 1 == 0 { -half } else { half };
            let sy = if i & 2 == 0 { -half } else { half };
            *c = [at + sx, at * 0.5 + sy, at + z];
        }
        p
    }

    #[test]
    fn hung_points_are_refused() {
        assert!(!game_fit_ends(&hung()));
    }

    #[test]
    fn ordinary_views_go_to_the_game() {
        assert!(game_fit_ends(&frustum(0.0)));
        assert!(game_fit_ends(&frustum(5.0e6)));
        assert!(game_fit_ends(&frustum(1.0e9)));
    }

    #[test]
    fn non_finite_points_go_to_the_game() {
        let mut p = frustum(0.0);
        p[3][1] = f64::NAN;
        assert!(game_fit_ends(&p));
    }

    #[test]
    fn enclosing_sphere_holds_every_point() {
        for p in [hung(), frustum(0.0), frustum(1.0e9)] {
            let (c, r) = enclosing_sphere(&p);
            for q in &p {
                let d = (0..3).map(|a| (q[a] - c[a]).powi(2)).sum::<f64>().sqrt();
                assert!(d <= f64::from(r), "{d} > {r}");
            }
        }
    }
}
