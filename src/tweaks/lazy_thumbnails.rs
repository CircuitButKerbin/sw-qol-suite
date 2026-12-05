//! Loads vehicle/file browser preview images when they're first drawn instead of all at once.
//!
//! Entering the workbench builds the vehicle browser (`c_ui_vehicle_editor_load_vehicle_view`,
//! refresh `FUN_140621580`): it lists `data/vehicles`, the backups and the presets and makes a
//! `c_ui_element_file_thumbnail` per file. Each thumbnail's `set_preview(thumb, ctx, path, mode)`
//! (`FUN_1402528e0`) creates a `c_ui_element_image` for `<file>.png` and calls its init
//! (vtable `+0x08`, `FUN_1402476e0`) right away, which reads and decodes the PNG
//! (`FUN_1401f2e60`, must be 512x512) and uploads it as a 512x512 texture (`FUN_1401ad4a0`).
//! With hundreds of saved vehicles that's hundreds of PNG decodes and 1 MB uploads on the main
//! thread, which is the hang.
//!
//! While `set_preview` runs we skip the image's init and remember the image. The image draw
//! (vtable `+0x20`, `FUN_140247980`) simply returns while it has no texture, so nothing breaks;
//! when a remembered image is drawn we run the real init then, a few per frame. Together with
//! the scroll list culling only the thumbnails on screen ever get loaded.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::Mutex;

use crate::internals::aob;
use retour::GenericDetour;

use super::settings::toggle::ToggleBuilder;
use super::{Attached, Defaults, Member};
use crate::internals::ui::{self, has_texture};
use crate::mem::{rd, readable, FnSlot};

const PER_FRAME_DEFAULTS: Defaults<u32> = Defaults::new(3, 3);

static ENABLED: AtomicBool = AtomicBool::new(false);
static PER_FRAME: AtomicU32 = AtomicU32::new(3);
// Loads done since the last frame.
static LOADED_THIS_FRAME: AtomicU32 = AtomicU32::new(0);

// The UI context `set_preview` passes on to the image's init (its `+0x08` is the resource
// manager the texture is created in). It's the UI manager singleton.
static UI_CTX: AtomicUsize = AtomicUsize::new(0);
static IMAGE_VTABLE: AtomicUsize = AtomicUsize::new(0);
// Images whose init we skipped and haven't run yet.
static PENDING: Mutex<Option<HashSet<usize>>> = Mutex::new(None);
// Set while `set_preview` runs, i.e. while the image init call should be skipped.
static IN_SET_PREVIEW: AtomicBool = AtomicBool::new(false);

type SetPreviewFn = extern "C" fn(*mut u8, usize, usize, u32);
type InitFn = extern "C" fn(*mut u8, usize);
type DrawFn = extern "C" fn(*mut u8, usize, usize, usize, f32, f32);
static SET_PREVIEW_FN: FnSlot<SetPreviewFn> = FnSlot::new();
static INIT_FN: FnSlot<InitFn> = FnSlot::new();
static DRAW_FN: FnSlot<DrawFn> = FnSlot::new();

/// Runs the real init for `img` if it's still waiting for one.
unsafe fn load_now(img: usize) -> bool {
    let ctx = UI_CTX.load(Ordering::Relaxed);
    let removed = PENDING
        .lock()
        .ok()
        .and_then(|mut p| p.as_mut().map(|p| p.remove(&img)))
        .unwrap_or(false);
    if !removed || ctx == 0 {
        return false;
    }
    if rd::<usize>(img) != IMAGE_VTABLE.load(Ordering::Relaxed) || has_texture(img) {
        return false;
    }
    INIT_FN.get()(img as *mut u8, ctx);
    true
}

extern "C" fn set_preview_hook(thumb: *mut u8, ctx: usize, path: usize, mode: u32) {
    unsafe {
        if !ENABLED.load(Ordering::Relaxed) || thumb.is_null() {
            SET_PREVIEW_FN.get()(thumb, ctx, path, mode);
            return;
        }
        UI_CTX.store(ctx, Ordering::Relaxed);
        IN_SET_PREVIEW.store(true, Ordering::Relaxed);
        SET_PREVIEW_FN.get()(thumb, ctx, path, mode);
        IN_SET_PREVIEW.store(false, Ordering::Relaxed);

        let img = rd::<usize>(thumb as usize + ui::off::THUMB_IMAGE);
        if img != 0 && !has_texture(img) {
            IMAGE_VTABLE.store(rd::<usize>(img), Ordering::Relaxed);
            if let Ok(mut p) = PENDING.lock() {
                p.get_or_insert_with(HashSet::new).insert(img);
            }
        }
    }
}

extern "C" fn init_hook(img: *mut u8, ctx: usize) {
    // Only the preview image created inside `set_preview` is skipped; the thumbnail's
    // other parts (background button etc.) init normally.
    if IN_SET_PREVIEW.load(Ordering::Relaxed) && ENABLED.load(Ordering::Relaxed) {
        return;
    }
    INIT_FN.get()(img, ctx);
}

extern "C" fn draw_hook(img: *mut u8, ctx: usize, render: usize, r9: usize, x: f32, y: f32) {
    unsafe {
        let addr = img as usize;
        if addr != 0
            && !has_texture(addr)
            && LOADED_THIS_FRAME.load(Ordering::Relaxed) < PER_FRAME.load(Ordering::Relaxed)
            && load_now(addr)
        {
            LOADED_THIS_FRAME.fetch_add(1, Ordering::Relaxed);
        }
        DRAW_FN.get()(img, ctx, render, r9, x, y);
    }
}

pub struct LazyThumbnailsTweak {
    _set_preview: GenericDetour<SetPreviewFn>,
    _init: GenericDetour<InitFn>,
    _draw: GenericDetour<DrawFn>,
}

impl Member for LazyThumbnailsTweak {
    fn attach<'b, 'r>(toggle: ToggleBuilder<'b, 'r>) -> Attached<'b, 'r, Self> {
        let region = toggle.builder().region;

        // c_ui_element_file_thumbnail::set_preview(this, ctx, path, mode)
        // c_ui_element_image::init(this, ctx): returns early if any texture is set
        // c_ui_element_image::draw(this, ctx, render, _, x, y)
        let set_preview = aob::THUMBNAIL_SET_PREVIEW.find(region)?;
        let init = aob::IMAGE_INIT.find(region)?;
        let draw = aob::IMAGE_DRAW.find(region)?;

        // SAFETY: each pattern matches the entry of the function its type describes.
        let (set_preview, init, draw) = unsafe {
            let sp = SET_PREVIEW_FN.detour(set_preview, set_preview_hook)?;
            let it = INIT_FN.detour(init, init_hook)?;
            let dr = DRAW_FN.detour(draw, draw_hook)?;
            it.enable()?;
            dr.enable()?;
            sp.enable()?;
            (sp, it, dr)
        };

        Ok((
            Self { _set_preview: set_preview, _init: init, _draw: draw },
            toggle.on_value_changed(|v| ENABLED.store(v, Ordering::Relaxed)),
        ))
    }

    fn settings(builder: &mut super::TweakBuilder) -> anyhow::Result<()> {
        builder
            .slider("Previews Loaded Per Frame", PER_FRAME_DEFAULTS, 1, 20)
            .tooltip(
                "How many previews may load in one frame while scrolling.\n\
                 Lower is smoother, higher fills the list in faster.",
            )
            .config_key("previews_per_frame")
            .on_value_changed(|v| PER_FRAME.store(v, Ordering::Relaxed))
            .disabled_when(|| !ENABLED.load(Ordering::Relaxed))
            .build()
    }

    fn constant_render(&mut self, _ui: &hudhook::imgui::Ui) -> anyhow::Result<()> {
        LOADED_THIS_FRAME.store(0, Ordering::Relaxed);
        Ok(())
    }

    fn uninit(&mut self) -> anyhow::Result<()> {
        // Once the hooks are gone nothing would load the remaining previews, so load them now
        // (this runs on the render thread, like the original init would have).
        ENABLED.store(false, Ordering::Relaxed);
        let pending: Vec<usize> = PENDING
            .lock()
            .ok()
            .and_then(|p| p.as_ref().map(|p| p.iter().copied().collect()))
            .unwrap_or_default();
        for img in pending {
            // These were recorded when their thumbnail was created and the game may have freed
            // them since, so only touch ones that are still mapped (`load_now` then checks the
            // vtable before treating it as an image).
            if readable(img, ui::off::IMAGE_PROBE_LEN) {
                unsafe {
                    load_now(img);
                }
            }
        }
        Ok(())
    }
}
