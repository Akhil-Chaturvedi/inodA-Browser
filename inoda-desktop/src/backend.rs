//! tiny-skia `RendererBackend` implementation for the desktop shell
//! (implementation-plan task 0.5).
//!
//! Renders into a CPU `tiny_skia::Pixmap` that can either be presented through
//! minifb (task 0.6) or encoded to PNG (task 0.10). Glyphs are rasterized with
//! `cosmic_text::SwashCache` — the cache keyed by `CacheKey` (font, glyph,
//! size, quantized subpixel position) satisfies the "draw_glyphs (cached)"
//! requirement; raster results are reused across frames and runs.
//!
//! Glyph placement follows the exact math of `cosmic_text::Buffer::draw`:
//! the engine's `draw_glyphs(x, y, ..)` receives the run origin where `y` is
//! the line BASELINE (`abs_y + run.line_y`), so per glyph:
//! `screen = physical(glyph, (x, y)) + (placement.left, -placement.top)`.
//! Swash masks are 1-byte alpha (`Format::Alpha`); color images (emoji) are
//! straight RGBA. Both are alpha-composited onto the premultiplied pixmap.
//!
//! `draw_image` draws a placeholder box: decoding image bytes is the host's
//! job (see inoda-core README), and the decode cache is wired in the image
//! tasks (plan 2.x), not here.
//!
//! Task 0.18 uses the same bundled-only `FontSystem` for layout and swash
//! rasterization, including the standalone `--render-test` artifact. Task 0.16
//! tracks glyph requests and unique cache keys; the byte estimate includes
//! fixed key/image records and raster payloads, not allocator/hash capacity.

use cosmic_text::{Buffer, CacheKey, FontSystem, SwashCache};
use inoda_core::render::{Color, RendererBackend};
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use tiny_skia::{Paint, Pixmap, PremultipliedColorU8, Rect, Stroke, Transform};

#[derive(Debug, Default, Clone, Copy)]
pub struct GlyphCacheStats {
    pub requests: u64,
    pub unique_glyphs: u64,
    pub estimate_bytes: usize,
}

pub struct SkiaBackend {
    pub pixmap: Pixmap,
    // The same FontSystem instance the shell uses for layout: font ids in the
    // shaped buffers are only meaningful inside this database.
    font_system: Rc<RefCell<FontSystem>>,
    swash_cache: SwashCache,
    seen_glyph_keys: HashSet<CacheKey>,
    glyph_requests: u64,
    glyph_cache_estimate_bytes: usize,
}

impl SkiaBackend {
    pub fn new(width: u32, height: u32, font_system: Rc<RefCell<FontSystem>>) -> Self {
        Self {
            pixmap: Pixmap::new(width, height).expect("pixmap allocation"),
            font_system,
            swash_cache: SwashCache::new(),
            seen_glyph_keys: HashSet::new(),
            glyph_requests: 0,
            glyph_cache_estimate_bytes: 0,
        }
    }

    pub fn glyph_cache_stats(&self) -> GlyphCacheStats {
        GlyphCacheStats {
            requests: self.glyph_requests,
            unique_glyphs: self
                .seen_glyph_keys
                .len()
                .try_into()
                .unwrap_or(u64::MAX),
            estimate_bytes: self.glyph_cache_estimate_bytes,
        }
    }

    pub fn save_png(&self, path: &str) -> Result<(), String> {
        let bytes = self
            .pixmap
            .encode_png()
            .map_err(|e| format!("png encode failed: {e:?}"))?;
        std::fs::write(path, bytes).map_err(|e| format!("png write failed: {e:?}"))
    }
}

fn paint_for(color: Color) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color_rgba8(color.r, color.g, color.b, color.a);
    paint.anti_alias = true;
    paint
}

/// Premultiplied "over": out = src + dst * (1 - src_alpha).
#[inline]
fn over(sr: u8, sg: u8, sb: u8, sa: u8, dst: PremultipliedColorU8) -> PremultipliedColorU8 {
    let inv = 255 - u16::from(sa);
    let mix = |src: u8, dst: u8| (u16::from(src) + u16::from(dst) * inv / 255).min(255) as u8;
    PremultipliedColorU8::from_rgba(
        mix(sr, dst.red()),
        mix(sg, dst.green()),
        mix(sb, dst.blue()),
        (u16::from(sa) + u16::from(dst.alpha()) * inv / 255).min(255) as u8,
    )
    .unwrap_or(dst)
}

impl RendererBackend for SkiaBackend {
    fn fill_rect(&mut self, x: f32, y: f32, w: f32, h: f32, color: Color) {
        if let Some(rect) = Rect::from_xywh(x, y, w, h) {
            self.pixmap
                .fill_rect(rect, &paint_for(color), Transform::identity(), None);
        }
    }

    fn stroke_rect(&mut self, x: f32, y: f32, w: f32, h: f32, line_width: f32, color: Color) {
        // tiny-skia 0.12 has no Pixmap::stroke_rect; stroke a rect path instead.
        if let Some(rect) = Rect::from_xywh(x, y, w, h) {
            let mut pb = tiny_skia::PathBuilder::new();
            pb.push_rect(rect);
            if let Some(path) = pb.finish() {
                let mut stroke = Stroke::default();
                stroke.width = line_width;
                self.pixmap.stroke_path(
                    &path,
                    &paint_for(color),
                    &stroke,
                    Transform::identity(),
                    None,
                );
            }
        }
    }

    fn draw_glyphs(
        &mut self,
        x: f32,
        y: f32,
        glyphs: &[cosmic_text::LayoutGlyph],
        size: f32,
        color: Color,
    ) {
        let mut font_system = self.font_system.borrow_mut();
        let pixmap_width = self.pixmap.width() as i32;
        let pixmap_height = self.pixmap.height() as i32;
        // Reject glyphs that cannot reach the target even after swash
        // placement. The margin is deliberately generous for ascenders,
        // descenders, and large font sizes.
        let cull_margin = (size.abs() * 4.0 + 64.0) as i32;
        for glyph in glyphs {
            // Bakes the run origin (x, baseline y) and subpixel quantization
            // into a pixel-aligned position plus a cache key.
            let physical = glyph.physical((x, y), 1.0);
            if physical.x < -cull_margin
                || physical.x > pixmap_width + cull_margin
                || physical.y < -cull_margin
                || physical.y > pixmap_height + cull_margin
            {
                continue;
            }
            self.glyph_requests += 1;
            let new_key = self.seen_glyph_keys.insert(physical.cache_key);
            let image = match self.swash_cache.get_image(&mut font_system, physical.cache_key) {
                Some(image) => image,
                None => continue,
            };
            if new_key {
                // Estimate unique cache payload plus fixed key/image records.
                // Allocator and hash-table capacity overheads are not included.
                self.glyph_cache_estimate_bytes += std::mem::size_of::<CacheKey>()
                    + std::mem::size_of::<cosmic_text::SwashImage>()
                    + image.data.len();
            }

            // Image origin relative to the glyph origin (baseline): swash
            // placement.top is measured downward from the baseline, glyph ink
            // sits above it, hence the negation (matches Buffer::draw).
            let base_x = physical.x + i32::from(image.placement.left);
            let base_y = physical.y - i32::from(image.placement.top);

            let width = image.placement.width as usize;
            let height = image.placement.height as usize;
            let pw = self.pixmap.width() as usize;
            let ph = self.pixmap.height() as usize;
            let pixels = self.pixmap.pixels_mut();

            match image.content {
                SwashMask => {
                    for off_y in 0..height {
                        let py = base_y + off_y as i32;
                        if py < 0 || py >= ph as i32 {
                            continue;
                        }
                        for off_x in 0..width {
                            let px = base_x + off_x as i32;
                            if px < 0 || px >= pw as i32 {
                                continue;
                            }
                            let alpha = u16::from(image.data[off_y * width + off_x]);
                            if alpha == 0 {
                                continue;
                            }
                            // Premultiplied source: scale channels by the
                            // combined source alpha (color alpha x mask).
                            let sa16 = u16::from(color.a) * alpha / 255;
                            let sr = (u16::from(color.r) * sa16 / 255) as u8;
                            let sg = (u16::from(color.g) * sa16 / 255) as u8;
                            let sb = (u16::from(color.b) * sa16 / 255) as u8;
                            let sa = sa16 as u8;
                            let idx = py as usize * pw + px as usize;
                            let dst = pixels[idx];
                            pixels[idx] = over(sr, sg, sb, sa, dst);
                        }
                    }
                }
                SwashColor => {
                    for off_y in 0..height {
                        let py = base_y + off_y as i32;
                        if py < 0 || py >= ph as i32 {
                            continue;
                        }
                        for off_x in 0..width {
                            let px = base_x + off_x as i32;
                            if px < 0 || px >= pw as i32 {
                                continue;
                            }
                            let i = (off_y * width + off_x) * 4;
                            let (r, g, b, a) = (
                                u16::from(image.data[i]),
                                u16::from(image.data[i + 1]),
                                u16::from(image.data[i + 2]),
                                u16::from(image.data[i + 3]),
                            );
                            if a == 0 {
                                continue;
                            }
                            let sa16 = a * u16::from(color.a) / 255;
                            let sr = (r * sa16 / 255) as u8;
                            let sg = (g * sa16 / 255) as u8;
                            let sb = (b * sa16 / 255) as u8;
                            let sa = sa16 as u8;
                            let idx = py as usize * pw + px as usize;
                            let dst = pixels[idx];
                            pixels[idx] = over(sr, sg, sb, sa, dst);
                        }
                    }
                }
                _ => {} // SubpixelMask: not rendered (same as cosmic-text's own TODO)
            }
        }
    }

    fn draw_image(&mut self, x: f32, y: f32, w: f32, h: f32, _url: &str) {
        // Placeholder: decode cache arrives with the image tasks (plan 2.x);
        // a visible grey box keeps missing images obvious in measurements
        // instead of silently rendering nothing.
        self.fill_rect(x, y, w, h, Color { r: 0xE8, g: 0xE8, b: 0xE8, a: 0xFF });
        self.stroke_rect(x, y, w, h, 1.0, Color { r: 0x99, g: 0x99, b: 0x99, a: 0xFF });
    }
}

// The two swash content kinds this backend composites, aliased for match
// ergonomics (the types come from cosmic-text's re-exports).
use cosmic_text::SwashContent::{Color as SwashColor, Mask as SwashMask};

/// Compare two PNG files as decoded, premultiplied pixels (task 0.13).
/// Compression metadata is irrelevant; dimensions and every pixel must match.
pub fn compare_png_files(expected_path: &str, actual_path: &str) -> Result<(), String> {
    let expected = Pixmap::load_png(expected_path)
        .map_err(|error| format!("could not decode expected golden {expected_path}: {error:?}"))?;
    let actual = Pixmap::load_png(actual_path)
        .map_err(|error| format!("could not decode actual image {actual_path}: {error:?}"))?;
    compare_pixmaps(&expected, &actual)
}

fn compare_pixmaps(expected: &Pixmap, actual: &Pixmap) -> Result<(), String> {
    if expected.width() != actual.width() || expected.height() != actual.height() {
        return Err(format!(
            "golden dimensions differ: expected {}x{}, actual {}x{}",
            expected.width(),
            expected.height(),
            actual.width(),
            actual.height()
        ));
    }

    let mut differing = 0_usize;
    let mut first = None;
    for (index, (expected_pixel, actual_pixel)) in expected
        .pixels()
        .iter()
        .zip(actual.pixels())
        .enumerate()
    {
        if expected_pixel == actual_pixel {
            continue;
        }
        differing += 1;
        if first.is_none() {
            first = Some((index, *expected_pixel, *actual_pixel));
        }
    }

    if differing == 0 {
        return Ok(());
    }
    let (index, expected_pixel, actual_pixel) = first.expect("a differing pixel was counted");
    let x = index % expected.width() as usize;
    let y = index / expected.width() as usize;
    Err(format!(
        "{differing} differing pixels; first at ({x},{y}): expected rgba({},{},{},{}), actual rgba({},{},{},{})",
        expected_pixel.red(),
        expected_pixel.green(),
        expected_pixel.blue(),
        expected_pixel.alpha(),
        actual_pixel.red(),
        actual_pixel.green(),
        actual_pixel.blue(),
        actual_pixel.alpha(),
    ))
}

/// Renders the task 0.5 exit artifact: a filled rect, a stroked rect, and a
/// line of shaped text, encoded to PNG.
pub fn run_render_test(out_path: &str) -> Result<(), String> {
    let font_system = Rc::new(RefCell::new(crate::fonts::bundled_font_system()));
    let mut backend = SkiaBackend::new(240, 320, font_system.clone());

    backend.fill_rect(0.0, 0.0, 240.0, 320.0, Color { r: 0xFF, g: 0xFF, b: 0xFF, a: 0xFF });
    backend.fill_rect(20.0, 20.0, 120.0, 60.0, Color { r: 0x3D, g: 0x7E, b: 0xDB, a: 0xFF });
    backend.stroke_rect(160.0, 20.0, 60.0, 60.0, 2.0, Color { r: 0x33, g: 0x33, b: 0x33, a: 0xFF });

    let text = "inoda render test 0.5";
    let mut buffer = Buffer::new(
        &mut font_system.borrow_mut(),
        cosmic_text::Metrics::new(16.0, 20.0),
    );
    buffer.set_text(
        &mut font_system.borrow_mut(),
        text,
        cosmic_text::Attrs::new(),
        cosmic_text::Shaping::Advanced,
    );
    buffer.shape_until_scroll(&mut font_system.borrow_mut(), false);
    for run in buffer.layout_runs() {
        backend.draw_glyphs(
            20.0,
            120.0 + run.line_y,
            run.glyphs,
            16.0,
            Color { r: 0x22, g: 0x22, b: 0x22, a: 0xFF },
        );
    }

    backend.save_png(out_path)
}

#[cfg(test)]
mod tests {
    use super::{compare_pixmaps, SkiaBackend};
    use cosmic_text::{Attrs, Buffer, Metrics, Shaping};
    use inoda_core::render::{Color, RendererBackend};
    use std::cell::RefCell;
    use std::rc::Rc;
    use tiny_skia::{Pixmap, PremultipliedColorU8};

    #[test]
    fn glyph_cache_counters_track_unique_rasters() {
        let fonts = Rc::new(RefCell::new(crate::fonts::bundled_font_system()));
        let mut backend = SkiaBackend::new(240, 320, fonts.clone());
        let mut buffer = Buffer::new(&mut fonts.borrow_mut(), Metrics::new(16.0, 19.2));
        buffer.set_text(&mut fonts.borrow_mut(), "AA", Attrs::new(), Shaping::Advanced);
        buffer.shape_until_scroll(&mut fonts.borrow_mut(), false);
        let mut entries_after_first_pass = 0;
        for pass in 0..2 {
            for run in buffer.layout_runs() {
                backend.draw_glyphs(
                    0.0,
                    run.line_y,
                    run.glyphs,
                    16.0,
                    Color {
                        r: 0,
                        g: 0,
                        b: 0,
                        a: 255,
                    },
                );
            }
            if pass == 0 {
                entries_after_first_pass = backend.glyph_cache_stats().unique_glyphs;
            }
        }
        let stats = backend.glyph_cache_stats();
        assert_eq!(stats.requests, 4);
        // The two A glyphs have different quantized subpixel x positions.
        assert!(entries_after_first_pass >= 1);
        assert_eq!(stats.unique_glyphs, entries_after_first_pass);
        assert!(stats.estimate_bytes > 0);
    }

    #[test]
    fn golden_compare_accepts_equal_pixels_and_rejects_drift() {
        let expected = Pixmap::new(2, 2).expect("expected pixmap");
        let mut actual = Pixmap::new(2, 2).expect("actual pixmap");
        assert!(compare_pixmaps(&expected, &actual).is_ok());

        actual.pixels_mut()[0] = PremultipliedColorU8::from_rgba(1, 2, 3, 255)
            .expect("valid premultiplied pixel");
        let error = compare_pixmaps(&expected, &actual).expect_err("drift must fail");
        assert!(error.contains("1 differing pixels"));
        assert!(error.contains("first at (0,0)"));
    }

    #[test]
    fn golden_compare_rejects_dimension_changes() {
        let expected = Pixmap::new(2, 2).expect("expected pixmap");
        let actual = Pixmap::new(1, 2).expect("actual pixmap");
        let error = compare_pixmaps(&expected, &actual).expect_err("dimensions must match");
        assert!(error.contains("expected 2x2, actual 1x2"));
    }
}
