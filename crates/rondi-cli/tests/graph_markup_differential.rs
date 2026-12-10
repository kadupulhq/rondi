#![cfg(unix)]
//! Differential tests for `--pango-markup` text that does not parse as
//! markup (`docs/compatibility/graph-svg.md` SV-138) against pinned RRDtool
//! 1.11.0: where each legend text is placed, the size `graphv` reports for
//! it and where the glyphs of every text are drawn.
//!
//! RRDtool also prints warnings from its markup parser on standard error,
//! with a time and a process number. Rondi prints none, so standard error
//! is not compared.

#[macro_use]
mod common;

use common::Sides;

const RANGE: &[&str] = &[
    "--start",
    "1000000000",
    "--end",
    "1000000180",
    "--width",
    "300",
    "--height",
    "80",
    "--pango-markup",
    "DEF:x=m.rrd:ab:AVERAGE",
];

fn sides() -> Option<Sides> {
    Sides::new(
        &[
            &[
                "create",
                "m.rrd",
                "--start",
                "999999940",
                "--step",
                "60",
                "DS:ab:GAUGE:120:U:U",
                "RRA:AVERAGE:0.5:1:10",
            ],
            &[
                "update",
                "m.rrd",
                "1000000000:1",
                "1000000060:3",
                "1000000120:2",
                "1000000180:4",
            ],
        ],
        &[],
    )
}

/// Every glyph an SVG document draws, in document order: its number
/// within its font, which tells the characters of one text apart, and its
/// position.
fn glyphs(document: &str) -> Vec<(String, String, String)> {
    let attribute = |element: &str, name: &str| {
        let value = element.split_once(&format!(" {name}=\""))?.1;
        Some(value.split_once('"')?.0.to_owned())
    };
    document
        .split("<use xlink:href=\"#glyph-")
        .skip(1)
        .filter_map(|rest| {
            let element = rest.split_once("/>")?.0;
            Some((
                element.split_once('"')?.0.to_owned(),
                attribute(element, "x")?,
                attribute(element, "y")?,
            ))
        })
        .collect()
}

/// Asserts that RRDtool and Rondi report the same sizes and legend boxes
/// and draw the same glyphs at the same places.
fn assert_same_text(sides: &Sides, args: &[&str]) {
    fn joined<'a>(head: &[&'a str], args: &[&'a str]) -> Vec<&'a str> {
        [head, RANGE, args].concat()
    }
    let with = |head| joined(head, args);
    let (up, ro) = sides.both(&with(&["graphv", "/dev/null", "--imgformat", "SVG"]), &[]);
    assert_eq!(up.status, Some(0), "{args:?}: {}", up.stderr);
    assert_eq!(
        (ro.status, ro.stdout.as_str()),
        (up.status, up.stdout.as_str()),
        "{args:?}"
    );
    let (up, ro) = sides.both(&with(&["graph", "-", "--imgformat", "SVG"]), &[]);
    assert_eq!(ro.status, up.status, "{args:?}");
    let (up, ro) = (glyphs(&up.stdout), glyphs(&ro.stdout));
    assert_eq!(ro, up, "{args:?}");
}

const LINE: &str = "LINE1:x#f00";
const NO_TAG: &str = "--disable-rrdtool-tag";
const BAD: &str = "LINE1:x#f00:Abc<>";

#[test]
fn a_legend_text_that_does_not_parse_is_the_text_laid_out_before_it() {
    let Some(sides) = sides() else { return };
    let cases: &[&[&str]] = &[
        // Alone, it is the tag; without the tag, the empty title.
        &[BAD],
        &[NO_TAG, BAD],
        &[NO_TAG, "-t", "TTTT", BAD],
        &["-W", "WWWWWW", BAD],
        &["-t", "TTTT", "-v", "VVVVV", "-W", "WWWWWW", BAD],
        &[NO_TAG, "-v", "VVVVV", BAD],
        // After another item it is that item's text, or the `o` that
        // sizes the item's box.
        &["LINE1:x#f00:Abcdef", "LINE1:x#00f:Xy<>"],
        &[
            "LINE1:x#f00:Abcdefghij",
            "LINE1:x#00f:Xy<>",
            "LINE1:x#0f0:Q<>",
        ],
        &["COMMENT:Hello", "LINE1:x#00f:Xy<>"],
        &["LINE1:x#f00:Abcdef", "COMMENT:Zz<>"],
        &["LINE1:x#f00:Abcdef\\n", "COMMENT:Zz<>"],
        &["LINE1:x#f00:Abcdef", "COMMENT:Zz<>", "LINE1:x#00f:Defg"],
        &["LINE1:x#f00:", "COMMENT:Zz<>"],
        &[NO_TAG, "COMMENT:Hello", "COMMENT:Zz<>", LINE],
        &[
            "COMMENT:Hello\\n",
            "COMMENT:  \\n",
            "LINE1:x#00f:Xy<>",
            "GPRINT:x:AVERAGE:Avg %lf",
        ],
        &[
            "LINE1:x#f00:Abcdef",
            "GPRINT:x:AVERAGE:<>%lf",
            "LINE1:x#00f:Second",
        ],
        // The text before keeps its markup.
        &[LINE, "COMMENT:<b>Bold</b>", "COMMENT:Zed<>"],
        &[LINE, "COMMENT:<big>Big</big>", "COMMENT:Zed<>"],
        &["-W", "<big><big>WW</big></big>", BAD],
        &[
            "COMMENT:<big><big><big>Tall</big></big></big>\\l",
            "COMMENT:Ab<>\\l",
            "COMMENT:X\\l",
            LINE,
        ],
    ];
    for args in cases {
        assert_same_text(&sides, args);
    }
}

#[test]
fn a_legend_text_that_does_not_parse_is_placed_by_its_line() {
    let Some(sides) = sides() else { return };
    let cases: &[&[&str]] = &[
        // The first item of a line takes the room of the last text of the
        // line that parses.
        &[BAD, "LINE1:x#00f:Defg\\l"],
        &[BAD, "LINE1:x#00f:Defg"],
        &[BAD, "LINE1:x#00f:Defghijklmnop"],
        &[BAD, "LINE1:x#00f:Defg\\j"],
        &[BAD, "LINE1:x#00f:Defg\\c"],
        &[BAD, "LINE1:x#00f:Defg\\r"],
        &[BAD, "LINE1:x#00f:Aaaa", "LINE1:x#0f0:Bbbbbb"],
        &[BAD, "COMMENT:Hello"],
        &["LINE1:x#00f:Defg", BAD],
        &[BAD, "LINE1:x#00f:De<>\\l", "LINE1:x#0f0:Defg\\l"],
        &[BAD, "LINE1:x#00f:Zz\\l", "LINE1:x#0f0:Defgh\\l"],
        &["COMMENT:Hello", BAD, "LINE1:x#00f:Defg\\l"],
        &["COMMENT:Abc<>", "LINE1:x#00f:Defg\\l"],
        // With no text that parses it is the `0` that sized the y axis,
        // which is not laid out without y labels and a units length.
        &[BAD, "LINE1:x#00f:Def<>\\l"],
        &["--y-grid", "none", BAD, "LINE1:x#00f:Def<>\\l"],
        &["--y-grid", "none", "-L", "5", BAD, "LINE1:x#00f:Def<>\\l"],
        &[
            "--y-grid",
            "none",
            "--x-grid",
            "none",
            BAD,
            "LINE1:x#00f:Def<>\\l",
        ],
        &["COMMENT:Abc<>", "COMMENT:Def<>\\l", LINE],
        // Other legend places and orders.
        &[
            "--legend-position=north",
            "COMMENT:Hello",
            "LINE1:x#00f:Xy<>",
        ],
        &[
            "--legend-position=east",
            "COMMENT:Hello\\n",
            "LINE1:x#00f:Xy<>",
        ],
        &["--legend-position=east", BAD, "LINE1:x#00f:Def<>\\l"],
        &["--legend-position=north", BAD, "LINE1:x#00f:Def<>\\l"],
        &[
            "--legend-direction=bottomup",
            "LINE1:x#f00:Abcdef\\n",
            "LINE1:x#00f:Xy<>\\n",
            "COMMENT:Third",
        ],
        &[
            "--legend-direction=bottomup",
            "LINE1:x#f00:Ab<>\\n",
            "COMMENT:Hello\\n",
            "COMMENT:Third",
        ],
        &["-g", BAD, "LINE1:x#00f:Def<>\\l"],
        &["-D", BAD, "LINE1:x#00f:Def<>\\l"],
    ];
    for args in cases {
        assert_same_text(&sides, args);
    }
}

#[test]
fn other_texts_that_do_not_parse_are_the_text_laid_out_before_them() {
    let Some(sides) = sides() else { return };
    let cases: &[&[&str]] = &[
        &["-t", "TT<>", "LINE1:x#f00:Abcdef"],
        &["-v", "VV<>", "LINE1:x#f00:Abcdef"],
        &["-W", "WW<>", "LINE1:x#f00:Abcdef"],
        &[
            "-t",
            "TT<>",
            "-v",
            "VVV<>",
            "-W",
            "WWWW<>",
            "LINE1:x#f00:Abcdef",
            "COMMENT:C<>",
        ],
        &["-t", "TT<>", "-v", "VVVVV", LINE],
        &[NO_TAG, "-W", "WW<>", LINE],
        &[NO_TAG, "-t", "TTTT", "-W", "WW<>", LINE],
        &[NO_TAG, "-t", "TT<>", "-v", "VVVVV", BAD],
        &["--right-axis", "1:0", "--right-axis-label", "RR<>", LINE],
        &["-t", "A & B", LINE],
        &["LINE1:x#f00:In & Out", "LINE1:x#00f:Total"],
        &[
            "-v",
            "bits/s <in>",
            "LINE1:x#f00:a<b",
            "GPRINT:x:LAST:%lf%s\\l",
        ],
        // An unknown colour name is markup that does not parse.
        &[
            "LINE1:x#f00:Abcdef",
            "COMMENT:<span foreground=\"nocolour\">x</span>",
        ],
        // Comments and the like parse and draw nothing.
        &["COMMENT:a<!-- x > y -->z<?pi > ?>b", LINE],
        &["COMMENT:p<![CDATA[a<b>]]>q<!DOCTYPE d>r", LINE],
        &["COMMENT:<![CDATA[a]]>", LINE],
        // `lang`, since an unknown font name selects a face that depends
        // on the fonts of the host.
        &["COMMENT:<span lang=\"a>b\">x</span>&# 65;&#+66;", LINE],
        &["COMMENT:Hello", "COMMENT:<!x>q"],
        // Entities in an attribute value are read before the value.
        &[
            "COMMENT:<span size=\"&#50;&#48;480\">x</span>y",
            "COMMENT:<span font-size=\"20480\">z</span>",
            LINE,
        ],
    ];
    for args in cases {
        assert_same_text(&sides, args);
    }
}
