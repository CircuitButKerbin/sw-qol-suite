//! The overlay's fonts.
//!
//! Dear `ImGui`'s built-in font only has ASCII and Latin-1, and draws `?` for everything else. So
//! text in other scripts (a translation, or names read from a game running in another language)
//! came out as rows of question marks. The game ships Noto Sans for its own UI; this merges the
//! glyphs the built-in font lacks from it, so Latin text looks as it always did and the rest is
//! readable.
//!
//! Chinese, Japanese and Korean are a separate, much bigger font (tens of thousands of glyphs,
//! a noticeable pause and tens of MB of texture to load), so those are only merged when asked for.

use hudhook::imgui::{Context, FontConfig, FontGlyphRanges, FontSource};

/// The game's fonts, relative to its directory.
const NOTO: &str = "rom/graphics/fonts/noto.ttf";
const NOTO_CJK: &str = "rom/graphics/fonts/noto_cjk.otf";

/// Pixel size the merged fonts are drawn at: about the height of the built-in 13px font's capitals.
const SIZE: f32 = 14.0;

/// What Noto Sans adds to the built-in font, as inclusive pairs ending in 0.
static EXTRA_RANGES: [u32; 17] = [
    0x0100, 0x024f, // Latin Extended-A and -B
    0x0370, 0x03ff, // Greek
    0x0400, 0x052f, // Cyrillic and its supplement
    0x0e00, 0x0e7f, // Thai
    0x1e00, 0x1eff, // Latin Extended Additional (Vietnamese)
    0x2000, 0x206f, // general punctuation (dashes, quotes, ellipsis)
    0x20a0, 0x20cf, // currency symbols
    0x2100, 0x214f, // letterlike symbols (numero sign)
    0,
];

static CJK_RANGES: [u32; 15] = [
    0x2e80, 0x2fdf, // radicals
    0x3000, 0x30ff, // CJK punctuation, hiragana, katakana
    0x31f0, 0x31ff, // katakana extensions
    0x3400, 0x4dbf, // ideographs, extension A
    0x4e00, 0x9fff, // ideographs
    0xac00, 0xd7a3, // hangul syllables
    0xff00, 0xffef, // full-width forms
    0,
];

/// Sets up the font atlas: the built-in font, plus the game's Noto Sans for other scripts, plus
/// (if `cjk`) its CJK font. Call from `ImguiRenderLoop::initialize`, before the atlas is built.
///
/// If a font can't be read the atlas is left with what could be loaded (at worst the built-in
/// font alone) and the error says which.
pub fn setup(ctx: &mut Context, cjk: bool) -> anyhow::Result<()> {
    let read = |path: &str| std::fs::read(path).map_err(|e| anyhow::anyhow!("Couldn't read the game's font {path}: {e}"));
    let noto = read(NOTO);
    let noto_cjk = if cjk { Some(read(NOTO_CJK)) } else { None };

    let mut sources = vec![FontSource::DefaultFontData { config: None }];
    if let Ok(data) = &noto {
        sources.push(FontSource::TtfData {
            data,
            size_pixels: SIZE,
            config: Some(FontConfig {
                glyph_ranges: FontGlyphRanges::from_slice(&EXTRA_RANGES),
                ..FontConfig::default()
            }),
        });
    }
    if let Some(Ok(data)) = &noto_cjk {
        sources.push(FontSource::TtfData {
            data,
            size_pixels: SIZE,
            config: Some(FontConfig {
                glyph_ranges: FontGlyphRanges::from_slice(&CJK_RANGES),
                // tens of thousands of glyphs: don't multiply the texture by oversampling
                oversample_h: 1,
                oversample_v: 1,
                pixel_snap_h: true,
                ..FontConfig::default()
            }),
        });
    }
    ctx.fonts().add_font(&sources);

    noto.map(drop)?;
    noto_cjk.map_or(Ok(()), |r| r.map(drop))
}
