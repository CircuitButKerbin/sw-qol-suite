//! A vehicle as the game writes it to a file (`vehicle.xml`), and moving it in voxel space.
//! Build 1.15.33.
//!
//! The workbench's export (in its UI event handler `FUN_140861cf0`) writes the vehicle with
//! `FUN_140525e20(vehicle, scene + 0x6568, scene + 0xbb888, &text)`, `scene` being the editor's
//! [`crate::internals::editor::off::ED_SCENE`]: the same XML the save menu writes. `text` is the
//! game's growable string (`{data, size u32, capacity u32}`, zeroed for empty); its buffer comes
//! from the game's aligned allocator and goes back with its `free` (`FUN_140a679c8`).
//!
//! Voxel positions in that XML: each component's `<vp x y z/>` and each logic link's
//! `<voxel_pos_0/>` and `<voxel_pos_1/>`; a missing attribute is 0. Nothing else in the file is
//! in voxels (`<position>` and `<pos>` are microcontroller layouts).

#![allow(clippy::must_use_candidate)]

use std::fmt::Write as _;

/// Offsets.
pub mod off {
    /// The scene fields `FUN_140525e20` takes, added to the editor's scene.
    pub const SCENE_WRITE_A: usize = 0x6568;
    pub const SCENE_WRITE_B: usize = 0xbb888;
    /// `mm_string`: the vehicle's name (the load copies the chosen entry's name here).
    pub const VEHICLE_NAME: usize = 0x300;
    /// The game's growable string: `char*` data, `u32` size, `u32` capacity.
    pub const TEXT_DATA: usize = 0x0;
    pub const TEXT_SIZE: usize = 0x8;
    pub const TEXT_LEN: usize = 0x10;
}

/// Elements whose `x`, `y`, `z` are voxel positions.
const VOXEL_TAGS: [&str; 3] = ["vp", "voxel_pos_0", "voxel_pos_1"];

/// Calls `f` with each voxel-position tag in `xml`: the byte range of its attributes (after the
/// name, up to `/>` or `>`) and the position they give.
fn voxel_tags(xml: &str, mut f: impl FnMut(std::ops::Range<usize>, [i32; 3])) {
    let bytes = xml.as_bytes();
    let mut i = 0;
    while let Some(at) = xml[i..].find('<').map(|k| k + i) {
        i = at + 1;
        let name_end = xml[i..]
            .find(|c: char| c.is_whitespace() || c == '/' || c == '>')
            .map_or(xml.len(), |k| k + i);
        if !VOXEL_TAGS.contains(&&xml[i..name_end]) {
            continue;
        }
        let Some(close) = xml[name_end..].find('>').map(|k| k + name_end) else { break };
        let end = if close > name_end && bytes[close - 1] == b'/' { close - 1 } else { close };
        let mut pos = [0i32; 3];
        for (name, value) in attributes(&xml[name_end..end]) {
            if let Some(k) = ["x", "y", "z"].iter().position(|&a| a == name) {
                pos[k] = value.trim().parse().unwrap_or(0);
            }
        }
        f(name_end..end, pos);
        i = close + 1;
    }
}

/// `name="value"` pairs in an attribute list.
fn attributes(s: &str) -> Vec<(&str, &str)> {
    let mut out = vec![];
    let mut rest = s;
    while let Some(eq) = rest.find('=') {
        let name = rest[..eq].trim();
        let after = &rest[eq + 1..];
        let Some(q1) = after.find('"') else { break };
        let Some(q2) = after[q1 + 1..].find('"') else { break };
        out.push((name, &after[q1 + 1..q1 + 1 + q2]));
        rest = &after[q1 + 2 + q2..];
    }
    out
}

/// The smallest and largest component positions (`<vp>`), or `None` for no components.
pub fn bounds(xml: &str) -> Option<([i32; 3], [i32; 3])> {
    let mut out: Option<([i32; 3], [i32; 3])> = None;
    let mut seen_vp = |range: std::ops::Range<usize>, p: [i32; 3]| {
        // only components count: logic links end on them anyway
        if xml[..range.start].ends_with("<vp") {
            let (lo, hi) = out.get_or_insert((p, p));
            for k in 0..3 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
    };
    voxel_tags(xml, &mut seen_vp);
    out
}

/// The move that puts the middle of `lo..=hi` at the origin (rounding toward the lower voxel).
pub fn recentre_by(lo: [i32; 3], hi: [i32; 3]) -> [i32; 3] {
    [0, 1, 2].map(|k| {
        let mid = (i64::from(lo[k]) + i64::from(hi[k])).div_euclid(2);
        i32::try_from(-mid).unwrap_or(0)
    })
}

/// `xml` with every voxel position moved by `by`. Other attributes are kept, in their order.
pub fn shift(xml: &str, by: [i32; 3]) -> String {
    let mut out = String::with_capacity(xml.len() + xml.len() / 8);
    let mut copied = 0;
    voxel_tags(xml, |range, p| {
        out.push_str(&xml[copied..range.start]);
        for (name, value) in attributes(&xml[range.clone()]) {
            if !["x", "y", "z"].contains(&name) {
                let _ = write!(out, " {name}=\"{value}\"");
            }
        }
        for (k, axis) in ["x", "y", "z"].iter().enumerate() {
            let _ = write!(out, " {axis}=\"{}\"", p[k].wrapping_add(by[k]));
        }
        copied = range.end;
    });
    out.push_str(&xml[copied..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const XML: &str = r#"<vehicle><bodies><body unique_id="2"><components>
<c><o r="1,0,0,0,1,0,0,0,1" bc="648C47"><vp x="-69" y="246" z="-133"/></o></c>
<c d="connector_slider_track"><o><vp x="-57" y="255" z="-117"/><logic_slots><slot/></logic_slots></o></c>
<c><o><vp y="250"/></o></c>
</components></body></bodies>
<logic_node_links><logic_node_link type="0"><voxel_pos_0 x="-57" y="255" z="-117"/><voxel_pos_1 x="-69" y="246"/></logic_node_link></logic_node_links>
<nodes><n><node><position z="1"/></node></n></nodes></vehicle>"#;

    #[test]
    fn bounds_of_the_components() {
        assert_eq!(bounds(XML), Some(([-69, 246, -133], [0, 255, 0])));
        assert_eq!(recentre_by([-69, 246, -133], [-57, 255, -117]), [63, -250, 125]);
    }

    #[test]
    fn shifts_voxels_and_nothing_else() {
        let out = shift(XML, [1, -250, 2]);
        assert!(out.contains(r#"<vp x="-68" y="-4" z="-131"/>"#), "{out}");
        assert!(out.contains(r#"<vp x="-56" y="5" z="-115"/>"#));
        // a missing axis was 0
        assert!(out.contains(r#"<vp x="1" y="0" z="2"/>"#));
        assert!(out.contains(r#"<voxel_pos_1 x="-68" y="-4" z="2"/>"#));
        // other attributes, other elements and microcontroller positions are left alone
        assert!(out.contains(r#"<o r="1,0,0,0,1,0,0,0,1" bc="648C47">"#));
        assert!(out.contains(r#"<position z="1"/>"#));
        assert!(out.contains("<logic_slots><slot/></logic_slots>"));
        assert_eq!(bounds(&out), Some(([-68, -4, -131], [1, 5, 2])));
    }
}
