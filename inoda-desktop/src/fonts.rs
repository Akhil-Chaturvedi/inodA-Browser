//! Deterministic bundled fonts for the desktop shell (task 0.18).
//!
//! The database starts empty and loads only the three committed Regular TTFs;
//! system fonts and host locale never enter shaping. This keeps glyph selection
//! stable across development machines and CI. The OFL license texts and source
//! hashes live beside the font files in `inoda-desktop/fonts/`.

use cosmic_text::FontSystem;

const NOTO_SANS: &[u8] = include_bytes!("../fonts/NotoSans-Regular.ttf");
const NOTO_SANS_MONO: &[u8] = include_bytes!("../fonts/NotoSansMono-Regular.ttf");
const NOTO_SANS_DEVANAGARI: &[u8] = include_bytes!("../fonts/NotoSansDevanagari-Regular.ttf");

/// Construct a font system containing exactly the three bundled font faces.
pub fn bundled_font_system() -> FontSystem {
    let mut database = cosmic_text::fontdb::Database::new();
    database.set_sans_serif_family("Noto Sans");
    database.set_serif_family("Noto Sans");
    database.set_monospace_family("Noto Sans Mono");
    for bytes in [NOTO_SANS, NOTO_SANS_MONO, NOTO_SANS_DEVANAGARI] {
        database.load_font_data(bytes.to_vec());
    }
    FontSystem::new_with_locale_and_db("en-US".to_string(), database)
}

#[cfg(test)]
mod tests {
    use super::bundled_font_system;
    use cosmic_text::{Attrs, Buffer, Metrics, Shaping};

    #[test]
    fn bundled_fonts_shape_devanagari_without_notdef() {
        let mut fonts = bundled_font_system();
        assert_eq!(fonts.locale(), "en-US");
        assert_eq!(fonts.db().len(), 3, "only bundled faces may be loaded");

        let mut buffer = Buffer::new(&mut fonts, Metrics::new(16.0, 19.2));
        buffer.set_text(
            &mut fonts,
            "मोबाइल फ़ोन",
            Attrs::new(),
            Shaping::Advanced,
        );
        buffer.shape_until_scroll(&mut fonts, false);
        let glyphs = buffer
            .layout_runs()
            .flat_map(|run| run.glyphs.iter())
            .collect::<Vec<_>>();
        assert!(!glyphs.is_empty());
        assert!(
            glyphs.iter().all(|glyph| glyph.glyph_id != 0),
            "Devanagari produced a .notdef/tofu glyph"
        );
    }
}
