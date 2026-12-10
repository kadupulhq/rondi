#![cfg(unix)]
//! Differential tests for text in characters the selected font lacks
//! (`docs/compatibility/graph-svg.md` SV-141, defect RD-029) against pinned
//! RRDtool 1.11.0: the `graphv` coordinates and image sizes of legends
//! whose characters come from other installed faces, are boxes of their
//! code point, are controls or have no width, and the glyphs and boxes an
//! SVG graph draws for them.
//!
//! Which face has which character is the host's font set, so the cases
//! run only on Linux with the fonts of the pinned image (DejaVu Sans,
//! Sans Mono and Serif) and only where `RONDI_REQUIRE_ORACLE` is set, as
//! the image sets it. macOS takes such characters from the system's
//! fonts (RD-029) and is not compared; hosted CI runners have other fonts.

#[macro_use]
mod common;

use common::Sides;

/// `graphv` results are compared in these lines.
const KEPT: [&str; 5] = [
    "image_width",
    "image_height",
    "graph_",
    "coords[",
    "legend[",
];

fn sides() -> Option<Sides> {
    if !cfg!(target_os = "linux") || std::env::var_os("RONDI_REQUIRE_ORACLE").is_none() {
        eprintln!("skipping: the pinned image's fonts are not known on this host");
        return None;
    }
    Sides::new(
        &[
            &[
                "create",
                "t.rrd",
                "--start",
                "1000000000",
                "--step",
                "300",
                "DS:v:GAUGE:600:U:U",
                "RRA:AVERAGE:0.5:1:50",
            ],
            &[
                "update",
                "t.rrd",
                "1000000300:1",
                "1000000600:2",
                "1000000900:3",
                "1000001200:4",
            ],
        ],
        &[],
    )
}

const ENV: &[(&str, &str)] = &[("LC_ALL", "C.UTF-8")];

/// The arguments every case starts with.
fn base<'a>(command: &'a str, extra: &[&'a str], items: &[&'a str]) -> Vec<&'a str> {
    let mut args = vec![command];
    if command == "graph" {
        args.extend(["-", "--imgformat", "SVG"]);
    } else {
        args.push("/dev/null");
    }
    args.extend([
        "--pango-markup",
        "--start",
        "1000000000",
        "--end",
        "1000001200",
        "--width",
        "200",
        "--height",
        "50",
    ]);
    args.extend_from_slice(extra);
    args.push("DEF:v=t.rrd:v:AVERAGE");
    args.extend_from_slice(items);
    args
}

fn kept(stdout: &str) -> Vec<&str> {
    stdout
        .lines()
        .filter(|line| KEPT.iter().any(|prefix| line.starts_with(prefix)))
        .collect()
}

/// A legend item with the two-space prefix `LINE1` gives it.
fn line(text: &str) -> String {
    format!("LINE1:v#ff0000:{text}")
}

/// Asserts that both sides report the same sizes and legend boxes.
fn assert_same_boxes(sides: &Sides, id: &str, extra: &[&str], items: &[&str]) {
    let args = base("graphv", extra, items);
    let (up, ro) = sides.both(&args, ENV);
    assert_eq!(up.status, Some(0), "{id}: {}", up.stderr);
    assert_eq!(ro.status, up.status, "{id}: {}", ro.stderr);
    let up = kept(&up.stdout);
    assert!(up.iter().any(|line| line.starts_with("coords[")), "{id}");
    assert_eq!(kept(&ro.stdout), up, "{id}");
}

/// The number, position and fill of every glyph an SVG document draws and
/// the outline of every box, in document order. Glyph outlines are not
/// compared (SV-60).
fn drawn(document: &str) -> Vec<String> {
    let attribute = |element: &str, name: &str| {
        let value = element.split_once(&format!(" {name}=\""))?.1;
        Some(value.split_once('"')?.0.to_owned())
    };
    document
        .lines()
        .filter_map(|line| {
            if line.contains("stroke-miterlimit=\"2\"") {
                Some(format!(
                    "box {:?} {:?}",
                    attribute(line, "d"),
                    attribute(line, "transform")
                ))
            } else if let Some(glyph) = line.strip_prefix("<use xlink:href=\"#glyph-") {
                Some(format!(
                    "{} {:?} {:?}",
                    glyph.split_once('"')?.0,
                    attribute(line, "x"),
                    attribute(line, "y")
                ))
            } else {
                None
            }
        })
        .collect()
}

/// Asserts that both sides draw the same glyphs and boxes.
fn assert_same_drawing(sides: &Sides, id: &str, extra: &[&str], items: &[&str]) {
    let args = base("graph", extra, items);
    let (up, ro) = sides.both(&args, ENV);
    assert_eq!(up.status, Some(0), "{id}: {}", up.stderr);
    assert_eq!(ro.status, up.status, "{id}: {}", ro.stderr);
    let up = drawn(&up.stdout);
    assert!(!up.is_empty(), "{id}");
    let ro = drawn(&ro.stdout);
    // Only what differs is shown: the rest of the graph is the same.
    let only = |this: &[String], other: &[String]| -> Vec<String> {
        this.iter()
            .filter(|item| !other.contains(item))
            .cloned()
            .collect()
    };
    assert!(
        ro == up,
        "{id}: RRDtool only {:#?}, Rondi only {:#?}",
        only(&up, &ro),
        only(&ro, &up)
    );
}

/// Legends of one item, as `cases.txt` of the specification has them:
/// (id, extra arguments, legend text).
const SINGLE: &[(&str, &[&str], &str)] = &[
    ("han-leading", &[], "日"),
    ("han-embedded", &[], "A日A"),
    ("han-3chars", &[], "日本語"),
    ("hangul-word", &[], "한국어"),
    ("thai-word", &[], "ไทย"),
    ("thai-mark-alone", &[], "A\u{e31}A"),
    ("thai-base-plus-mark", &[], "A\u{e01}\u{e31}A"),
    ("astral-han-6digit", &[], "A\u{20000}A"),
    ("max-codepoint-10FFFF", &[], "A\u{10ffff}A"),
    ("private-use-E000", &[], "A\u{e000}A"),
    ("private-use-plane15-F0000", &[], "A\u{f0000}A"),
    ("noncharacter-FFFF", &[], "A\u{ffff}A"),
    ("unassigned-0378", &[], "A\u{378}A"),
    ("control-0001", &[], "A\u{1}A"),
    ("control-DEL", &[], "A\u{7f}A"),
    ("control-C1-0085", &[], "A\u{85}A"),
    ("hebrew-word-leading", &[], "שלום"),
    ("hebrew-word-embedded", &[], "AשלוםA"),
    ("emoji-grin-1F600", &[], "A😀A"),
    ("emoji-party-1F389", &[], "A🎉A"),
    ("emoji-zwj-family", &[], "A👨\u{200d}👩\u{200d}👧A"),
    ("emoji-flag-US", &[], "A🇺🇸A"),
    ("heart-plus-VS16", &[], "A\u{2764}\u{fe0f}A"),
    ("zero-width-set", &[], "A\u{200b}\u{200d}\u{feff}\u{ad}A"),
    ("combining-FE20", &[], "A\u{fe20}A"),
    ("ideographic-space-3000", &[], "A\u{3000}A"),
    ("carriage-return", &[], "A\rA"),
    ("hex-box-size-6", &["--font", "LEGEND:6"], "A日A"),
    ("hex-box-size-12", &["--font", "LEGEND:12"], "A日A"),
    ("hex-box-size-20", &["--font", "LEGEND:20"], "A日A"),
    ("hex-box-sans-face", &["--font", "LEGEND:0:Sans"], "A日A"),
    ("markup-bold-han", &[], "<b>日</b>"),
    ("big-han", &[], "<big>日</big>"),
    ("small-han", &[], "<small>日</small>"),
    ("lf-trailing", &[], "A\n"),
    ("crlf-trailing", &[], "A\r\n"),
    ("lf-lead", &[], "\nA"),
    ("three-lines", &[], "AAAA\nBB\nC"),
    ("second-line-longer", &[], "A\nBBBBBBBB"),
    ("second-line-box", &[], "A\n日"),
    ("box-first-line", &[], "日\nA"),
    ("ps-embedded", &[], "A\u{2029}A"),
    ("ls-embedded", &[], "A\u{2028}A"),
    ("ls-trailing", &[], "A\u{2028}"),
    ("lflf-trailing", &[], "A\n\n"),
    ("crcr-trailing", &[], "A\r\r"),
    ("ls-then-cr", &[], "A\u{2028}\r"),
    ("box-between-lines", &[], "A\r日\rA"),
    ("keycap", &[], "A1\u{fe0f}\u{20e3}A"),
    ("math-bold-a", &[], "A\u{1d400}A"),
    ("braille", &[], "A\u{2800}A"),
    ("leading-braille", &[], "\u{2800}"),
];

#[test]
fn single_legends_have_the_boxes_of_rrdtool() {
    let Some(sides) = sides() else { return };
    for &(id, extra, text) in SINGLE {
        assert_same_boxes(&sides, id, extra, &[&line(text)]);
    }
}

#[test]
fn other_legend_items_have_the_boxes_of_rrdtool() {
    let Some(sides) = sides() else { return };
    let a = line("A");
    let cases: &[(&str, &[&str])] = &[
        ("comment-han", &[a.as_str(), "COMMENT:日"]),
        ("gprint-han", &[a.as_str(), "GPRINT:v:AVERAGE:日 %3.1lf"]),
        (
            "hebrew-space-after-leading-run",
            &["LINE1:v#ff0000", "COMMENT:א A"],
        ),
        (
            "hebrew-space-mid-string",
            &["LINE1:v#ff0000", "COMMENT:Aא A"],
        ),
        (
            "two-lines-han",
            &["LINE1:v#ff0000:日\\l", "LINE1:v#ff0000:日\\l"],
        ),
        (
            "two-lines-han-A",
            &["LINE1:v#ff0000:日\\l", "LINE1:v#ff0000:A\\l"],
        ),
        (
            "two-lines-A",
            &["LINE1:v#ff0000:A\\l", "LINE1:v#ff0000:B\\l"],
        ),
    ];
    for &(id, items) in cases {
        assert_same_boxes(&sides, id, &[], items);
    }
}

/// Legends with spaces beside characters of another face (SV-141,
/// "Spaces"): (id, extra arguments, item). The first item of each is a
/// `LINE`, so the item measured has a box of its own.
const SPACED: &[(&str, &[&str], &str)] = &[
    (
        "kadupul-gprint",
        &["--font", "LEGEND:8:Courier"],
        "GPRINT:v:AVERAGE:Average\\: 日本語 한국어 ไทย שלום%8.0lf",
    ),
    (
        "kadupul-gprint-two-decimals",
        &["--font", "LEGEND:8:Courier"],
        "GPRINT:v:AVERAGE:Average\\: 日本語 한국어 ไทย שלום%8.2lf",
    ),
    ("hebrew-three-words", &[], "COMMENT:א א א"),
    ("hebrew-trailing-space", &[], "COMMENT:וו וו "),
    ("hebrew-then-digits", &[], "COMMENT:ab שלום    12"),
    ("hebrew-then-letters", &[], "COMMENT:ab שלום    ab"),
    ("hebrew-then-full-stop", &[], "COMMENT:שלום  ."),
    ("hebrew-around-full-stop", &[], "COMMENT:שלום . שלום"),
    ("hebrew-digit-then-hebrew", &[], "COMMENT:12 שלום"),
    (
        "hebrew-in-sans",
        &["--font", "LEGEND:12:Sans"],
        "COMMENT:ab שלום  12",
    ),
    (
        "hebrew-at-12-points",
        &["--font", "LEGEND:12:Courier"],
        "COMMENT:ab שלום  12",
    ),
    ("tifinagh-trailing", &[], "COMMENT:ⴰ  "),
    ("tifinagh-then-digit", &[], "COMMENT:ⴰ  12"),
    ("tifinagh-words", &[], "COMMENT:ⴰ ⴰ ⴰ"),
    ("tifinagh-after-letter", &[], "COMMENT:a ⴰ "),
    ("braille-then-letter", &[], "COMMENT:⠁  a"),
    ("emoji-beside-spaces", &[], "COMMENT:ⴰ  😀"),
    ("mark-before-spaces", &[], "COMMENT:a\u{34f}  "),
    ("tab-after-hebrew", &[], "COMMENT:שלום\\t  12"),
    (
        "tab-after-hebrew-in-ltr-text",
        &[],
        "COMMENT:ab שלום\\t  ab",
    ),
    ("tab-after-tifinagh", &[], "COMMENT:ⴰ\\t  12"),
    // Cases a random comparison found that the first form of the rule got
    // wrong (SV-141 unsettled 27): a mark beside a space, and Arabic, an
    // emoji modifier, a bold face and a tab after right-to-left text, which
    // keep the earlier rule.
    ("mark-then-spaces-then-letter", &[], "COMMENT:x\u{34f} b"),
    ("hebrew-after-arabic", &[], "COMMENT:مرحبا  שלום"),
    // Text split into several markup spans keeps the earlier rule, which
    // is what RRDtool gives here (the new rule gave 121 against 86).
    (
        "two-spans-keep-the-earlier-rule",
        &["--pango-markup", "--font", "LEGEND:12:DejaVu Sans Mono"],
        "COMMENT:ab 3<span>.5    א   Max</span>",
    ),
    (
        "hebrew-point-then-space",
        &["--font", "DEFAULT:10:DejaVu Serif Bold"],
        "GPRINT:v:AVERAGE:t\u{5b0} \u{5b0}%lf",
    ),
    (
        "arabic-after-hebrew-digits-before",
        &["--font", "DEFAULT:16:DejaVu Serif"],
        "GPRINT:v:AVERAGE:%lfם مر",
    ),
    (
        "emoji-modifier-hebrew-arabic",
        &["--pango-markup", "--font", "DEFAULT:14:DejaVu Serif"],
        "COMMENT:\u{1f3fd}ו سل",
    ),
    (
        "bold-hebrew-then-braille",
        &["--font", "DEFAULT:10:DejaVu Sans Mono Bold"],
        "COMMENT:[א ⠁⠃",
    ),
    (
        "tab-after-arabic",
        &["--font", "DEFAULT:7:DejaVu Sans Mono Oblique"],
        "COMMENT:ا\\t ",
    ),
    (
        "tab-after-hebrew-in-markup",
        &["--pango-markup", "--font", "DEFAULT:16:DejaVu Serif Bold"],
        "COMMENT:ד\\t ",
    ),
];

#[test]
fn spaces_beside_another_face_have_the_widths_of_rrdtool() {
    let Some(sides) = sides() else { return };
    for &(id, extra, item) in SPACED {
        assert_same_boxes(&sides, id, extra, &["LINE1:v#ff0000:a", item]);
    }
}

#[test]
fn a_title_does_not_depend_on_its_characters() {
    let Some(sides) = sides() else { return };
    assert_same_boxes(&sides, "title-han", &["-t", "日"], &[&line("A")]);
}

#[test]
fn wrapped_legends_have_the_heights_of_rrdtool() {
    let Some(sides) = sides() else { return };
    for (id, text) in [
        ("wrap8-A", "AAAAAA"),
        ("wrap8-han", "日本語日本語"),
        ("wrap8-hangul", "한국어한국어"),
        ("wrap8-thai", "ไทยไทย"),
        ("wrap8-hebrew", "שלוםשלום"),
        ("wrap8-emoji", "😀😀😀😀"),
    ] {
        let items: Vec<String> = (1..=8)
            .map(|number| format!("LINE1:v#ff00{number}{number}:{text}{number}"))
            .collect();
        let items: Vec<&str> = items.iter().map(String::as_str).collect();
        assert_same_boxes(&sides, id, &[], &items);
    }
}

#[test]
fn a_long_legend_of_boxes_has_the_width_of_rrdtool() {
    let Some(sides) = sides() else { return };
    let text = "日".repeat(30);
    assert_same_boxes(
        &sides,
        "legend-han",
        &["--font", "LEGEND:12"],
        &[&line(&text)],
    );
}

#[test]
fn boxes_and_other_faces_are_drawn_where_rrdtool_draws_them() {
    let Some(sides) = sides() else { return };
    // The glyphs of Hebrew are placed in visual order by RRDtool, which
    // Rondi does not do (SV-141), so no right-to-left text is drawn here.
    for (id, extra, text) in [
        ("box", &[][..], "A日A"),
        ("six-digit-box", &[], "A\u{20000}A"),
        ("control-box", &[], "A\u{1}A"),
        ("emoji", &[], "A😀A"),
        ("heart", &[], "A\u{2764}\u{fe0f}A"),
        ("box-size-6", &["--font", "LEGEND:6"], "A日A"),
        ("box-size-12", &["--font", "LEGEND:12"], "A日A"),
        ("box-size-20", &["--font", "LEGEND:20"], "A日A"),
        ("box-sans", &["--font", "LEGEND:0:Sans"], "A日A"),
        ("two-boxes", &[], "日A日"),
        ("big-box", &[], "A<big>日</big>A"),
    ] {
        assert_same_drawing(&sides, id, extra, &[&line(text)]);
    }
}

#[test]
fn text_with_line_breaks_is_drawn_where_rrdtool_draws_it() {
    let Some(sides) = sides() else { return };
    for (id, extra, text) in [
        ("lf", &[][..], "A\nB"),
        ("cr", &[], "A\rB"),
        ("crlf", &[], "A\r\nB"),
        ("ls", &[], "A\u{2028}B"),
        ("ps", &[], "A\u{2029}B"),
        ("three", &[], "A\nBB\nC"),
        ("empty-between", &[], "A\n\nC"),
        ("trailing-lf", &[], "A\n"),
        ("markup-lf", &["--pango-markup"], "A\nB"),
        ("markup-span", &["--pango-markup"], "A <b>x\ny</b> B"),
        ("box-line-2", &[], "A\n日B"),
        ("box-line-1", &[], "日B\nA"),
        ("boxes-only-lines", &[], "日\n日"),
    ] {
        assert_same_drawing(&sides, id, extra, &[&line(text)]);
        assert_same_boxes(&sides, id, extra, &[&line(text)]);
    }
    let comment = "COMMENT:A\nB";
    assert_same_drawing(&sides, "comment-lf", &[], &["LINE1:v#ff0000", comment]);
    assert_same_drawing(&sides, "watermark-lf", &["-W", "A\nB"], &["LINE1:v#ff0000"]);
}

#[test]
fn italic_markup_widens_each_box_as_rrdtool_does() {
    let Some(sides) = sides() else { return };
    for (id, text) in [
        ("italic", "x <i>日</i>"),
        ("italic-two", "x <i>日日</i>"),
        ("italic-six-digits", "x <i>\u{20000}</i>"),
        ("italic-span", "x <span style=\"italic\">日</span>"),
        ("italic-oblique", "x <span style=\"oblique\">日</span>"),
        ("bold", "x <b>日</b>"),
    ] {
        let extra = ["--pango-markup"];
        assert_same_boxes(&sides, id, &extra, &[&line(text)]);
        assert_same_drawing(&sides, id, &extra, &[&line(text)]);
    }
}

#[test]
fn a_title_with_a_line_feed_has_the_height_of_rrdtool() {
    let Some(sides) = sides() else { return };
    for (id, title) in [
        ("lf", "A\nB"),
        ("lf-trailing", "A\n"),
        ("crlf-trailing", "A\r\n"),
        ("cr", "A\rB"),
        ("ls", "A\u{2028}B"),
        ("ps", "A\u{2029}B"),
        ("three", "A\nB\nC"),
        ("literal", "A\\nB"),
    ] {
        assert_same_boxes(&sides, id, &["-t", title], &[&line("A")]);
    }
}

#[test]
fn lines_of_boxes_and_lone_marks_have_the_sizes_of_rrdtool() {
    let Some(sides) = sides() else { return };
    for size in ["6", "8", "12", "16", "20", "28", "40"] {
        let font = format!("LEGEND:{size}");
        for (id, text) in [
            ("boxes-only", "日"),
            ("boxes-and-letter", "日A"),
            ("lone-mark", "\u{301}"),
            ("mark-after-box", "日\u{301}"),
            ("mark-then-letter", "\u{300}A"),
        ] {
            let id = format!("{id}-{size}");
            assert_same_boxes(&sides, &id, &["--font", &font], &[&line(text)]);
        }
    }
    // The circle a lone mark gets and the mark after it are drawn.
    assert_same_drawing(
        &sides,
        "lone-mark-drawn",
        &["--font", "LEGEND:12"],
        &[&line("\u{301}")],
    );
}
