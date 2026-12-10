//! Font specifications through the paths `--font` names, `RRD_DEFAULT_FONT`
//! and markup font attributes take: parsing the family list, style words
//! and size, merging two descriptions, and choosing a face from the host's
//! font index.
#![no_main]
use libfuzzer_sys::fuzz_target;
use rondi::font::Description;

fuzz_target!(|data: &[u8]| {
    // Panics the font guard catches must still reach libFuzzer's hook.
    rondi::font::report_caught_panics();
    let text = String::from_utf8_lossy(data);
    // The second half, after a NUL, is a description merged over the first,
    // as a markup span changes the font of its text.
    let (first, second) = text.split_once('\0').unwrap_or((&text, ""));
    let base = Description::parse(first);
    assert!(base.families.len() <= rondi::font::MAX_FAMILIES);
    assert!(base.families.iter().all(|family| !family.is_empty()));
    if let Some(size) = base.size {
        assert!(size.is_finite() && size >= 0.0);
    }
    let merged = base.merged(&Description::parse(second));
    // Choosing a face walks the host's font directories once per process
    // and then only looks names up, so what this reaches depends on the
    // host's fonts; the parser above does not.
    let face = rondi::font::select(&merged);
    let _ = face.advances(&rondi::ArgText::from_text("Hlxgo"), 8.0);
});
