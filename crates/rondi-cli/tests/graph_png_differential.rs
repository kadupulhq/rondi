#![cfg(unix)]
//! Differential tests of the PNG that `graph` writes against pinned RRDtool
//! 1.11.0 (`docs/compatibility/graph-png.md`): the same graph is drawn by
//! both and the pixels are compared within a tolerance, because the two
//! rasterisers cannot agree to the last bit of coverage (PN-8).

#[macro_use]
mod common;

use common::Sides;
use std::path::Path;

/// A decoded image: straight RGBA, 4 bytes a pixel.
struct Image {
    width: usize,
    height: usize,
    rgba: Vec<u8>,
}

fn decode(path: &Path) -> Image {
    let file = std::fs::File::open(path).unwrap_or_else(|error| panic!("{path:?}: {error}"));
    let mut reader = png::Decoder::new(std::io::BufReader::new(file))
        .read_info()
        .unwrap();
    let mut bytes = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut bytes).unwrap();
    let (width, height) = (info.width as usize, info.height as usize);
    let rgba = match info.color_type {
        png::ColorType::Rgba => bytes,
        png::ColorType::Rgb => bytes
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|pixel| [pixel[0], pixel[1], pixel[2], 255])
            .collect(),
        other => panic!("unexpected PNG colour type {other:?}"),
    };
    Image {
        width,
        height,
        rgba,
    }
}

/// The share of pixels (0 to 1) that differ by more than 16 in any channel.
fn share_differing(a: &Image, b: &Image) -> f64 {
    let differing = a
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(b.rgba.as_chunks::<4>().0)
        .filter(|(p, q)| p.iter().zip(q.iter()).any(|(x, y)| x.abs_diff(*y) > 16))
        .count();
    differing as f64 / (a.width * a.height) as f64
}

/// The luma of an image laid over white.
fn luma(image: &Image) -> Vec<f64> {
    image
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .map(|pixel| {
            let alpha = f64::from(pixel[3]) / 255.0;
            let channel = |at: usize| f64::from(pixel[at]) * alpha + 255.0 * (1.0 - alpha);
            0.299 * channel(0) + 0.587 * channel(1) + 0.114 * channel(2)
        })
        .collect()
}

/// Summed-area table of `values` mapped through `map`.
fn integral(values: &[f64], width: usize, map: impl Fn(usize, f64) -> f64) -> Vec<f64> {
    let height = values.len() / width;
    let mut sums = vec![0.0; (width + 1) * (height + 1)];
    for y in 0..height {
        let mut run = 0.0;
        for x in 0..width {
            run += map(y * width + x, values[y * width + x]);
            sums[(y + 1) * (width + 1) + x + 1] = sums[y * (width + 1) + x + 1] + run;
        }
    }
    sums
}

/// The mean structural similarity of the luma of two images of one size,
/// over uniform 7 by 7 windows.
fn mean_ssim(a: &Image, b: &Image) -> f64 {
    const WINDOW: usize = 7;
    let (width, height) = (a.width, a.height);
    let (la, lb) = (luma(a), luma(b));
    let sum_a = integral(&la, width, |_, x| x);
    let sum_b = integral(&lb, width, |_, x| x);
    let sum_aa = integral(&la, width, |_, x| x * x);
    let sum_bb = integral(&lb, width, |_, x| x * x);
    let sum_ab = integral(&la, width, |at, x| x * lb[at]);
    let window = |sums: &[f64], y: usize, x: usize| {
        let at = |dy: usize, dx: usize| sums[(y + dy) * (width + 1) + x + dx];
        at(WINDOW, WINDOW) - at(0, WINDOW) - at(WINDOW, 0) + at(0, 0)
    };
    let n = (WINDOW * WINDOW) as f64;
    let (c1, c2) = ((0.01_f64 * 255.0).powi(2), (0.03_f64 * 255.0).powi(2));
    let (rows, columns) = (height - WINDOW + 1, width - WINDOW + 1);
    let mut total = 0.0;
    for y in 0..rows {
        for x in 0..columns {
            let (ma, mb) = (window(&sum_a, y, x) / n, window(&sum_b, y, x) / n);
            let va = window(&sum_aa, y, x) / n - ma * ma;
            let vb = window(&sum_bb, y, x) / n - mb * mb;
            let covariance = window(&sum_ab, y, x) / n - ma * mb;
            total += ((2.0 * ma * mb + c1) * (2.0 * covariance + c2))
                / ((ma * ma + mb * mb + c1) * (va + vb + c2));
        }
    }
    total / (rows * columns) as f64
}

/// The tolerance of a case (PN-8): the most pixels that may differ by more
/// than 16 in a channel, as a share, and the least mean SSIM.
#[derive(Clone, Copy)]
struct Tolerance {
    differing: f64,
    ssim: f64,
}

/// Graphs without text: only the rasteriser differs. Measured on macOS,
/// Linux arm64 and Linux amd64 alike, at most 0.37% of pixels differ and
/// the SSIM is at least 0.9993; the limits leave room for the edge
/// coverage of other curves.
const SHAPES: Tolerance = Tolerance {
    differing: 0.01,
    ssim: 0.995,
};

/// A graph with a black dashed grid at fractional zoom, which has more
/// edges per pixel. Fitted along the line, as RRDtool does (PN-5), it
/// measures 0.43% differing on macOS and 0.68% on Linux, and SSIM 0.9945 and
/// 0.9838; unfitted, 1.54% and 0.9798 on macOS. The share is what tells them
/// apart.
const BLACK_GRID: Tolerance = Tolerance {
    differing: 0.01,
    ssim: 0.98,
};

/// Whole graphs: the glyphs add the difference of two text renderers.
/// Measured at most 1.21% differing and a least SSIM of 0.9797 (Linux; macOS
/// is closer); the limits are about twice the pixel share and leave 0.01 of
/// SSIM.
const WHOLE: Tolerance = Tolerance {
    differing: 0.025,
    ssim: 0.97,
};

/// Whether this host has the fonts the cases were probed with: the pinned
/// image, which sets `RONDI_REQUIRE_ORACLE`, or macOS with its stock fonts.
/// Elsewhere (GitHub's hosted runners) RRDtool takes its text from whatever
/// fonts are installed and Rondi reads none.
fn known_fonts() -> bool {
    cfg!(target_os = "macos") || std::env::var_os("RONDI_REQUIRE_ORACLE").is_some()
}

/// The tolerance for a case without text on this host. On a host that is
/// not pinned, RRDtool is built against that host's own Cairo and draws
/// some shapes differently (a 5 px line over a translucent area: 1.0% of
/// pixels and SSIM 0.983 against Rondi on a hosted runner, 0.37% and 0.9993
/// in the pinned image), so the looser whole-graph limits apply there.
fn on_this_host(pinned: Tolerance) -> Tolerance {
    if known_fonts() { pinned } else { WHOLE }
}

fn sides() -> Option<Sides> {
    let mut update = vec!["update".to_owned(), "m.rrd".to_owned()];
    for row in 0..60_u32 {
        let phase = f64::from(row) / 7.0;
        let value = if row % 23 == 11 {
            "U".to_owned()
        } else {
            format!("{:.3}", 5.0 + 4.0 * phase.sin() + f64::from(row % 5) * 0.2)
        };
        update.push(format!("{}:{value}", 1_000_000_020 + 60 * row));
    }
    let update: Vec<&str> = update.iter().map(String::as_str).collect();
    Sides::new(
        &[
            &[
                "create",
                "m.rrd",
                "--start",
                "999999960",
                "--step",
                "60",
                "DS:v:GAUGE:120:U:U",
                "RRA:AVERAGE:0.5:1:60",
            ],
            &update,
        ],
        &[],
    )
}

/// Draws `elements` after `options` on both sides and asserts the PNGs
/// agree in size and, within `tolerance`, in pixels.
fn assert_close(sides: &Sides, options: &[&str], elements: &[&str], tolerance: Tolerance) {
    let mut command = vec![
        "graph",
        "g.png",
        "--start",
        "1000000000",
        "--end",
        "1000003600",
        "--width",
        "300",
        "--height",
        "100",
        "DEF:x=m.rrd:v:AVERAGE",
    ];
    command.extend_from_slice(options);
    command.extend_from_slice(elements);
    let (up, ro) = sides.both(&command, &[]);
    let case = format!("{options:?} {elements:?}");
    assert_eq!(up.status, Some(0), "{case}: {}", up.stderr);
    assert_eq!(ro.status, up.status, "{case}: {}", ro.stderr);
    let (up, ro) = (
        decode(&sides.up.join("g.png")),
        decode(&sides.ro.join("g.png")),
    );
    assert_eq!((ro.width, ro.height), (up.width, up.height), "{case}");
    let differing = share_differing(&ro, &up);
    let ssim = mean_ssim(&ro, &up);
    assert!(
        differing <= tolerance.differing && ssim >= tolerance.ssim,
        "{case}: {:.3}% of pixels differ (at most {:.3}%), SSIM {ssim:.4} (at least {})",
        differing * 100.0,
        tolerance.differing * 100.0,
        tolerance.ssim
    );
}

/// PN-8: the plot of a graph, with its grid and data, is drawn to within
/// edge coverage of RRDtool's. The cases hold no text; `--only-graph` leaves
/// the image to the plot, the other cases switch the text off.
#[test]
fn plots_match_within_edge_coverage() {
    let Some(sides) = sides() else { return };
    let only: &[&str] = &["--only-graph"];
    let bare: &[&str] = &["--x-grid", "none", "--y-grid", "none"];
    let cases: Vec<(Vec<&str>, &[&str])> = vec![
        (vec![], &["LINE1:x#ff0000"]),
        (vec![], &["LINE2:x#0000ff", "LINE1:x#00ff00"]),
        (vec![], &["AREA:x#00ff0080", "LINE1:x#000000"]),
        (
            vec![],
            &["CDEF:h=x,2,/", "AREA:h#ff0000", "AREA:h#0000ff:STACK"],
        ),
        // PN-10: gradients between stops of different colour and alpha.
        (vec![], &["AREA:x#ff000080#0000ff10"]),
        (vec![], &["AREA:x#00ff0000#ff0000ff"]),
        (vec![], &["AREA:x#ff0000ff#00ff0000"]),
        (vec![], &["AREA:x#00ff00ff#ff0000ff:gradheight=-40"]),
        (vec!["--slope-mode"], &["AREA:x#ff000080", "LINE3:x#0000ff"]),
        (
            vec![],
            &["TICK:x#00000040:0.2", "HRULE:5#ff0000:dashes=4,2"],
        ),
        (vec!["--no-gridfit"], &["LINE1:x#ff0000"]),
        // PN-5: the dashed grid at fractional zoom.
        (
            vec!["--zoom", "1.5"],
            &["LINE1:x#ff0000", "VRULE:1000001800#0000ff"],
        ),
        (vec!["--zoom", "1.5", "--width", "200"], &["LINE1:x#ff0000"]),
        // PN-1, PN-3: alpha in the background, so RGBA and straight colour.
        (
            vec!["--color", "BACK#00000000", "--color", "CANVAS#ff000080"],
            &["LINE1:x#0000ff"],
        ),
        (
            vec!["--color", "BACK#00000000", "--color", "CANVAS#00000000"],
            &["AREA:x#00ff0040", "LINE2:x#ff000080"],
        ),
    ];
    for (options, elements) in cases {
        let mut all: Vec<&str> = only.to_vec();
        all.extend(options);
        assert_close(&sides, &all, elements, on_this_host(SHAPES));
    }
    // PN-4: data is clipped to the graph area, and the margin stays bare.
    let mut clipped = vec!["--rigid", "--upper-limit", "6", "--lower-limit", "4"];
    clipped.extend_from_slice(bare);
    assert_close(
        &sides,
        &clipped,
        &["LINE5:x#0000ff", "AREA:x#ff000040"],
        on_this_host(SHAPES),
    );
    // PN-5: the dashes of the grid at fractional zoom start on a pixel edge;
    // the labels are blank and the grid black so that a shifted dash shows.
    let dashed = [
        "--zoom",
        "1.5",
        "--x-grid",
        "MINUTE:5:MINUTE:10:MINUTE:10:0: ",
        "--y-grid",
        "none",
        "--color",
        "GRID#000000",
        "--color",
        "MGRID#000000",
    ];
    assert_close(
        &sides,
        &dashed,
        &["LINE1:x#ff0000"],
        on_this_host(BLACK_GRID),
    );
    // PN-1: a background with alpha around the whole image.
    let mut around = vec!["--color", "BACK#00000000"];
    around.extend_from_slice(bare);
    assert_close(&sides, &around, &["LINE1:x#0000ff"], on_this_host(SHAPES));
}

/// PN-8: whole graphs, text and frame included, stay close to RRDtool's.
#[test]
fn whole_graphs_match_within_the_text_tolerance() {
    if !known_fonts() {
        return;
    }
    let Some(sides) = sides() else { return };
    let cases: [(&[&str], &[&str]); 4] = [
        (
            &["--title", "Load", "--vertical-label", "units"],
            &["LINE1:x#ff0000:load"],
        ),
        (&[], &["AREA:x#00ff0080:area", "GPRINT:x:AVERAGE:%6.2lf"]),
        (&["--border", "0"], &["LINE2:x#0000ff:line"]),
        (&["--zoom", "2"], &["LINE1:x#ff0000:load", "HRULE:5#00ff00"]),
    ];
    for (options, elements) in cases {
        assert_close(&sides, options, elements, WHOLE);
    }
}

/// PN-1, PN-2: an opaque graph is written as RGB and a background with
/// alpha as RGBA, each with the background chunk RRDtool writes.
#[test]
fn colour_type_and_background_chunk_match() {
    let Some(sides) = sides() else { return };
    for options in [
        &["--border", "0"][..],
        &["--color", "CANVAS#ff000080"],
        &["--color", "BACK#ff000080"],
    ] {
        let mut command = vec![
            "graph",
            "g.png",
            "--start",
            "1000000000",
            "--end",
            "1000003600",
            "--only-graph",
            "DEF:x=m.rrd:v:AVERAGE",
            "LINE1:x#ff0000",
        ];
        command.extend_from_slice(options);
        let (up, ro) = sides.both(&command, &[]);
        assert_eq!(up.status, Some(0), "{options:?}: {}", up.stderr);
        assert_eq!(ro.status, Some(0), "{options:?}: {}", ro.stderr);
        let header = |side: &Path| {
            let bytes = std::fs::read(side.join("g.png")).unwrap();
            (
                bytes[16..29].to_vec(),
                chunk_names(&bytes),
                chunk_body(&bytes, b"bKGD"),
            )
        };
        assert_eq!(header(&sides.ro), header(&sides.up), "{options:?}");
    }
}

/// The distinct chunk names of a PNG file, in order.
fn chunk_names(bytes: &[u8]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    let mut at = 8;
    while at + 8 <= bytes.len() {
        let length = u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
        let name = String::from_utf8_lossy(&bytes[at + 4..at + 8]).into_owned();
        if names.last() != Some(&name) {
            names.push(name);
        }
        at += 12 + length;
    }
    names
}

/// The body of the first chunk called `name`.
fn chunk_body(bytes: &[u8], name: &[u8; 4]) -> Option<Vec<u8>> {
    let mut at = 8;
    while at + 8 <= bytes.len() {
        let length = u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
        if &bytes[at + 4..at + 8] == name {
            return Some(bytes[at + 8..at + 8 + length].to_vec());
        }
        at += 12 + length;
    }
    None
}
