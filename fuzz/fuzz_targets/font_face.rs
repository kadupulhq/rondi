//! Font data through the paths graph text uses: the font search's reading
//! of names and styles, then loading a face behind Rondi's checks, shaping
//! and measuring text, and drawing glyph outlines.
#![no_main]
use libfuzzer_sys::fuzz_target;
use rondi::font::Face;

/// Text that reaches the shaper's main paths: Latin with kerning pairs,
/// combining marks, tabs, Arabic and Devanagari, and characters a face
/// usually lacks.
const TEXTS: &[&str] = &[
    "Hlxgo AVATo 0123",
    "e\u{301}\tcafé fi ffl",
    "\u{627}\u{644}\u{639}\u{631}\u{628}\u{64a}\u{629}",
    "\u{915}\u{94d}\u{937}\u{93f}",
    "日本\u{200d}\u{fe0f}",
];

fuzz_target!(|data: &[u8]| {
    // The first byte picks a face of a collection and a text size; the
    // rest is the font file.
    let Some((&pick, font)) = data.split_first() else {
        return;
    };
    // Panics the font guard catches must still reach libFuzzer's hook.
    rondi::font::report_caught_panics();
    let _ = rondi::font::search_faces(font);
    let index = u32::from(pick & 0x03);
    let size = [5.5, 7.0, 8.0, 40.0][usize::from(pick >> 2 & 0x03)];
    let Ok(face) = Face::from_bytes(font.to_vec(), index) else {
        return;
    };
    for text in TEXTS {
        let words = rondi::ArgText::from_text(text);
        let shaped = face.shape(&words, size);
        assert_eq!(shaped.len(), text.chars().count());
        let _ = face.width(&words, size, 32.0, 16.0);
        for ch in text.chars() {
            let _ = face.outline(ch, size);
        }
        // Glyphs from substitution, which the character map never gives.
        for glyph in shaped.iter().flat_map(|shaped| &shaped.glyphs) {
            let _ = face.glyph_outline(glyph.id, size);
        }
    }
    let _ = face.line_height(size);
});
