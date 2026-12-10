#![cfg(unix)]
//! Differential tests for arguments of `graph`, `graphv` and `xport` that
//! are not UTF-8, against pinned RRDtool 1.11.0
//! (`docs/compatibility/graph.md` GR-126 to GR-129): data source and file
//! names are bytes, legends, PRINT texts, exports and messages keep the
//! bytes they were given, format strings must be UTF-8, and each byte that
//! is not part of a character is drawn as one U+FFFD.
//!
//! Each case runs both programs in their own copy of the fixtures and
//! compares the status, the lines of standard output that do not depend on
//! the host's fonts, standard error without Pango's warnings, the names of
//! the files written and what an SVG draws. A case that needs a file name
//! the host's file system refuses (APFS accepts only UTF-8 names) is
//! skipped.

#[macro_use]
mod common;

use common::Sides;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::process::Command;

const WINDOW: [&[u8]; 8] = [
    b"--start",
    b"1000000000",
    b"--end",
    b"1000000600",
    b"-w",
    b"200",
    b"-h",
    b"50",
];
const DEF: &[u8] = b"DEF:x=ok.rrd:a:AVERAGE";
const LINE: &[u8] = b"LINE1:x#ff0000:l";

/// What a command did that a test compares.
#[derive(Debug, PartialEq)]
struct Seen {
    status: Option<i32>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    /// The files the command wrote, by name, with what an SVG draws.
    files: Vec<(Vec<u8>, Vec<u8>)>,
}

impl Seen {
    fn show(&self) -> String {
        format!(
            "status {:?}\n stdout: {}\n stderr: {}\n files: {:?}",
            self.status,
            self.stdout.escape_ascii(),
            self.stderr.escape_ascii(),
            self.files
                .iter()
                .map(|(name, drawn)| (name.escape_ascii().to_string(), drawn.len()))
                .collect::<Vec<_>>()
        )
    }
}

fn join(parts: &[&[u8]]) -> Vec<u8> {
    parts.concat()
}

/// `command out.png <window> <extra...>`.
fn graph(command: &[u8], extra: &[&[u8]]) -> Vec<Vec<u8>> {
    let mut args: Vec<Vec<u8>> = vec![command.to_vec(), b"out.png".to_vec()];
    args.extend(WINDOW.iter().map(|word| word.to_vec()));
    args.extend(extra.iter().map(|word| word.to_vec()));
    args
}

/// `graphv out.png <window> <extra...>`.
fn graphv(extra: &[&[u8]]) -> Vec<Vec<u8>> {
    graph(b"graphv", extra)
}

/// `xport --start .. --end .. <extra...>`.
fn xport(extra: &[&[u8]]) -> Vec<Vec<u8>> {
    let mut args: Vec<Vec<u8>> = [
        &b"xport"[..],
        b"--start",
        b"1000000000",
        b"--end",
        b"1000000300",
    ]
    .iter()
    .map(|word| word.to_vec())
    .collect();
    args.extend(extra.iter().map(|word| word.to_vec()));
    args
}

/// One archive of a GAUGE `a`, with ten values.
fn fixture() -> Option<Sides> {
    let mut update = vec!["update".to_owned(), "ok.rrd".to_owned()];
    update.extend((1..=10).map(|n| format!("{}:5", 1_000_000_000 + 60 * n)));
    let update: Vec<&str> = update.iter().map(String::as_str).collect();
    Sides::new(
        &[
            &[
                "create",
                "ok.rrd",
                "--start",
                "1000000000",
                "--step",
                "60",
                "DS:a:GAUGE:120:U:U",
                "RRA:AVERAGE:0.5:1:100",
            ],
            &update,
        ],
        &[],
    )
}

/// A copy of ok.rrd named `file` whose only data source is named `ds`,
/// which `create` would not accept: the name field holds 20 bytes.
fn named(sides: &Sides, file: &str, ds: &[u8]) {
    let mut bytes = std::fs::read(sides.up.join("ok.rrd")).unwrap();
    let end = bytes
        .windows(6)
        .position(|window| window == b"GAUGE\0")
        .unwrap();
    let field = &mut bytes[end - 20..end];
    field.fill(0);
    field[..ds.len()].copy_from_slice(ds);
    sides.write(file, &bytes);
}

/// The names in `dir`, as bytes.
fn names(dir: &Path) -> Vec<Vec<u8>> {
    let mut names: Vec<Vec<u8>> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().as_bytes().to_vec())
        .collect();
    names.sort();
    names
}

/// What an SVG document draws, in document order: the path of every
/// stroke, and the number within its font and the position of every
/// glyph.
fn drawn(document: &[u8]) -> Vec<u8> {
    let text = String::from_utf8_lossy(document);
    let attribute = |element: &str, name: &str| {
        let value = element.split_once(&format!(" {name}=\""))?.1;
        Some(value.split_once('"')?.0.to_owned())
    };
    let lines: Vec<String> = text
        .lines()
        .filter_map(|line| {
            if line.starts_with("<path fill=\"none\"") {
                attribute(line, "d")
            } else if let Some(glyph) = line.strip_prefix("<use xlink:href=\"#glyph-") {
                let id = glyph.split_once('"')?.0;
                Some(format!(
                    "{id} {} {}",
                    attribute(line, "x")?,
                    attribute(line, "y")?
                ))
            } else {
                None
            }
        })
        .collect();
    lines.join("\n").into_bytes()
}

/// Standard output without what depends on the host's fonts: the size
/// line, the other keys of `graphv` than legends, PRINT texts and the
/// image info up to its size, and the image itself.
fn stable_stdout(stdout: &[u8]) -> Vec<u8> {
    let kept = |line: &&[u8]| {
        let keyed = line.starts_with(b"legend[")
            || line.starts_with(b"print[")
            || line.starts_with(b"image_info = ");
        let sized = line
            .iter()
            .all(|byte| byte.is_ascii_digit() || *byte == b'x');
        let other_key = line.windows(3).any(|window| window == b" = ");
        let image = line.starts_with(b"\x89PNG") || line.starts_with(b"BLOB_SIZE:");
        keyed || !(sized || other_key || image || line.is_empty())
    };
    let mut out: Vec<Vec<u8>> = stdout
        .split(|byte| *byte == b'\n')
        .filter(kept)
        .map(<[u8]>::to_vec)
        .collect();
    for line in &mut out {
        // The width and height come from the font.
        if let Some(at) = line.windows(3).position(|window| window == b" W=") {
            line.truncate(at);
        }
    }
    out.join(&b'\n')
}

/// Standard error without Pango's warnings, which hold a process number
/// and a time.
fn stable_stderr(stderr: &[u8]) -> Vec<u8> {
    stderr
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty() && !line.starts_with(b"(process:"))
        .collect::<Vec<_>>()
        .join(&b'\n')
}

/// How long a command may run before the test fails instead of hanging.
const TIME_LIMIT: std::time::Duration = std::time::Duration::from_secs(120);

/// `command`'s output, or a failed test if it runs past [`TIME_LIMIT`]:
/// the child is killed first.
fn output_within_limit(command: &mut Command) -> std::process::Output {
    use std::io::Read;
    use std::process::Stdio;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut out = child.stdout.take().unwrap();
    let mut err = child.stderr.take().unwrap();
    let out = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = out.read_to_end(&mut bytes);
        bytes
    });
    let err = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = err.read_to_end(&mut bytes);
        bytes
    });
    let started = std::time::Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if started.elapsed() > TIME_LIMIT {
            let _ = child.kill();
            let _ = child.wait();
            panic!(
                "{:?} ran longer than {TIME_LIMIT:?} and was killed",
                command
            );
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    std::process::Output {
        status,
        stdout: out.join().unwrap(),
        stderr: err.join().unwrap(),
    }
}

fn run(program: &Path, dir: &Path, args: &[Vec<u8>]) -> Seen {
    let before = names(dir);
    let output = output_within_limit(
        Command::new(program)
            .args(args.iter().map(|word| OsStr::from_bytes(word)))
            .current_dir(dir)
            .env("TZ", "UTC")
            .env("LC_ALL", "C")
            .env_remove("RRDCACHED_ADDRESS"),
    );
    let mut files = Vec::new();
    for name in names(dir) {
        if before.contains(&name) {
            continue;
        }
        let path = dir.join(OsStr::from_bytes(&name));
        let svg = name.ends_with(b".svg");
        let content = if svg {
            drawn(&std::fs::read(&path).unwrap())
        } else {
            Vec::new()
        };
        files.push((name, content));
        std::fs::remove_file(path).unwrap();
    }
    Seen {
        status: output.status.code(),
        stdout: stable_stdout(&output.stdout),
        stderr: stable_stderr(&output.stderr),
        files,
    }
}

/// Runs `args` on both sides, asserts the same result and that RRDtool's
/// status is `status`, and returns what RRDtool printed on standard error.
fn same(sides: &Sides, args: &[Vec<u8>], status: i32) -> Vec<u8> {
    let up = run(Path::new("rrdtool"), &sides.up, args);
    let ro = run(sides.rondi(), &sides.ro, args);
    let shown: Vec<String> = args
        .iter()
        .map(|word| word.escape_ascii().to_string())
        .collect();
    assert_eq!(up.status, Some(status), "RRDtool: {shown:?}\n{}", up.show());
    assert!(
        ro == up,
        "{shown:?}\nrondi {}\nupstream {}",
        ro.show(),
        up.show()
    );
    up.stderr
}

/// Whether the host can hold a file named `name`.
fn holds(dir: &Path, name: &[u8]) -> bool {
    let path = dir.join(OsStr::from_bytes(name));
    let held = std::fs::write(&path, b"").is_ok();
    let _ = std::fs::remove_file(path);
    held
}

// GR-126: a DEF's data source name is a byte string, cut to its first 19
// bytes and compared by bytes with the file's.
#[test]
fn data_source_names_are_compared_as_bytes() {
    let Some(sides) = fixture() else { return };
    named(&sides, "n_ff.rrd", b"\xff\xfe");
    named(&sides, "n_20.rrd", b"aaaaaaaaaaaaaaaaaa\xc3\xa9");
    named(&sides, "n_20b.rrd", &[0xff; 20]);
    let def = |file: &[u8], ds: &[u8]| join(&[b"DEF:x=", file, b":", ds, b":AVERAGE"]);
    let cases: [(&[u8], &[u8], i32); 11] = [
        (b"n_ff.rrd", b"\xff\xfe", 0),
        (b"n_ff.rrd", b"\xfe\xff", 1),
        (b"n_ff.rrd", b"\xef\xbf\xbd\xef\xbf\xbd", 1),
        (b"n_ff.rrd", b"\xff", 1),
        (b"n_20b.rrd", &[0xff; 20], 0),
        (b"n_20b.rrd", &[0xff; 19], 0),
        (b"n_20.rrd", b"aaaaaaaaaaaaaaaaaa\xc3\xa9", 0),
        (b"n_20.rrd", b"aaaaaaaaaaaaaaaaaa\xc3", 0),
        (b"ok.rrd", &[0xff; 20], 1),
        (b"ok.rrd", b"abcdefghijklmnopqr\xc3\xa9", 1),
        (b"ok.rrd", b"abcdefghijklmnopq\xf0\x9f\x98\x80", 1),
    ];
    for (file, ds, status) in cases {
        let def = def(file, ds);
        same(&sides, &graphv(&[&def, LINE]), status);
        let mut export = xport(&[&def]);
        export.push(b"XPORT:x:l".to_vec());
        same(&sides, &export, status);
    }
    // The message holds the first 19 bytes, which can end inside a
    // character.
    let message = same(
        &sides,
        &graphv(&[&def(b"ok.rrd", b"abcdefghijklmnopqr\xc3\xa9"), LINE]),
        1,
    );
    assert_eq!(
        message,
        b"ERROR: No DS called 'abcdefghijklmnopqr\xc3' in 'ok.rrd'"
    );
}

// GR-126: a DEF's file and the output file are named by their bytes.
#[test]
fn file_names_are_bytes() {
    let Some(sides) = fixture() else { return };
    let missing = graphv(&[b"DEF:x=\xffgone.rrd:a:AVERAGE", LINE]);
    let message = same(&sides, &missing, 1);
    assert_eq!(
        message,
        b"ERROR: opening '\xffgone.rrd': No such file or directory"
    );
    let long = join(&[b"DEF:x=", &[0xff; 300], b".rrd:a:AVERAGE"]);
    same(&sides, &graphv(&[&long, LINE]), 1);
    let bytes_name: &[u8] = b"f\xff.rrd";
    if holds(&sides.up, bytes_name) && holds(&sides.ro, bytes_name) {
        let contents = std::fs::read(sides.up.join("ok.rrd")).unwrap();
        for dir in [&sides.up, &sides.ro] {
            std::fs::write(dir.join(OsStr::from_bytes(bytes_name)), &contents).unwrap();
        }
        // Two names that differ in a byte are two files.
        same(&sides, &graphv(&[b"DEF:x=f\xff.rrd:a:AVERAGE", LINE]), 0);
        same(
            &sides,
            &graphv(&[b"DEF:x=f\xef\xbf\xbd.rrd:a:AVERAGE", LINE]),
            1,
        );
        let mut export = xport(&[b"DEF:x=f\xff.rrd:a:AVERAGE"]);
        export.push(b"XPORT:x:l".to_vec());
        same(&sides, &export, 0);
    }
    let output: &[u8] = b"o\xffut.png";
    if holds(&sides.up, output) && holds(&sides.ro, output) {
        let mut args = graphv(&[DEF, LINE]);
        args[1] = output.to_vec();
        same(&sides, &args, 0);
        args[0] = b"graph".to_vec();
        args.extend([b"--imginfo".to_vec(), b"<IMG SRC=%s W=%lu H=%lu>".to_vec()]);
        same(&sides, &args, 0);
    }
}

// GR-127: legends of graphv, PRINT texts and their messages keep bytes.
#[test]
fn legends_and_prints_keep_their_bytes() {
    let Some(sides) = fixture() else { return };
    let legends: [&[u8]; 8] = [
        b"\xff\xfe",
        b"\xc0\xaf|\xed\xa0\x80|\xf4\x90\x80\x80|\x80",
        b"end\xe2\x82",
        b"\xff",
        b"caf\xc3\xa9 \xf0\x9f\x98\x80",
        b"q\"b\\ \x01",
        b"\xef\xbf\xbe\xef\xbf\xbf",
        b"a\xc3\x28b",
    ];
    for legend in legends {
        same(
            &sides,
            &graphv(&[DEF, &join(&[b"LINE1:x#ff0000:", legend])]),
            0,
        );
        same(
            &sides,
            &graphv(&[DEF, LINE, &join(&[b"COMMENT:C", legend, b"\\n"])]),
            0,
        );
        same(
            &sides,
            &graphv(&[DEF, &join(&[b"HRULE:3#ff0000:H", legend])]),
            0,
        );
    }
    // A legend is cut at its 200th byte, inside a character if need be.
    let long = join(&[b"LINE1:x#ff0000:a", "\u{e9}".repeat(101).as_bytes()]);
    same(&sides, &graphv(&[DEF, &long]), 0);
    // A GPRINT text the 197-byte cut leaves inside a character.
    let wide = join(&[b"GPRINT:v:%lf", "\u{e9}".repeat(95).as_bytes()]);
    same(&sides, &graphv(&[DEF, b"VDEF:v=x,AVERAGE", &wide]), 0);
}

// GR-128: a value format with a byte that is not part of a UTF-8 character
// is refused, with the format in the message as it was given.
#[test]
fn formats_with_invalid_bytes_are_refused() {
    let Some(sides) = fixture() else { return };
    let vdef: &[u8] = b"VDEF:v=x,AVERAGE";
    for format in [
        &b"P\xff%lfP"[..],
        b"%lf \xff end",
        b"%c \xff",
        b"%\xff",
        b"%l\xff",
        b"\xc3%lf",
        b"%lf\xf0\x9f",
    ] {
        for element in [&b"PRINT:v:"[..], b"GPRINT:v:"] {
            let element = join(&[element, format]);
            same(&sides, &graphv(&[DEF, vdef, &element]), 1);
            same(&sides, &graph(b"graph", &[DEF, vdef, &element]), 1);
            let mut export = xport(&[DEF, vdef]);
            export.push(element);
            export.push(b"XPORT:x:l".to_vec());
            same(&sides, &export, 1);
        }
    }
    same(
        &sides,
        &graphv(&[DEF, vdef, b"PRINT:v:caf\xc3\xa9 %lf \xe2\x82\xac"]),
        0,
    );
    for option in [&b"--left-axis-format"[..], b"--right-axis-format"] {
        same(&sides, &graphv(&[option, b"\xff", DEF, LINE]), 1);
        same(&sides, &graphv(&[option, b"%lf\xc3", DEF, LINE]), 1);
    }
    same(
        &sides,
        &graphv(&[b"--imginfo", b"<IMG SRC=\xff%s W=%lu H=%lu>", DEF, LINE]),
        1,
    );
    same(
        &sides,
        &graphv(&[
            b"--imginfo",
            b"caf\xc3\xa9 <IMG SRC=%s W=%lu H=%lu>",
            DEF,
            LINE,
        ]),
        0,
    );
}

// GR-127: legends of xport in XML and JSON are written as the bytes given.
#[test]
fn xport_writes_legends_as_given() {
    let Some(sides) = fixture() else { return };
    for legend in [
        &b"L\xff\xfeL"[..],
        b"\xc0\xaf|\xed\xa0\x80|\xf4\x90\x80\x80|\x80",
        b"caf\xc3\xa9 \xf0\x9f\x98\x80",
        b"q\"b\\ <&> \x01\x1f/\x7f",
        b"\xff",
    ] {
        let element = join(&[b"XPORT:x:", legend]);
        let mut xml = xport(&[DEF]);
        xml.push(element.clone());
        same(&sides, &xml, 0);
        let mut json = xport(&[b"--json", DEF]);
        json.push(element);
        same(&sides, &json, 0);
    }
}

// GR-126, GR-127: a message that quotes an argument quotes its bytes.
#[test]
fn messages_quote_argument_bytes() {
    let Some(sides) = fixture() else { return };
    let elements: [&[u8]; 14] = [
        b"LINE1:\xff#ff0000:l",
        b"CDEF:y=\xff,2,*",
        b"VDEF:y=\xff,AVERAGE",
        b"VDEF:v=x,\xff",
        b"GPRINT:\xff:AVERAGE:%lf",
        b"SHIFT:\xff:0",
        b"\xffLINE",
        b"LINEx\xff:x",
        b"DEF:z=ok.rrd:a:AVERAGE:\xff",
        b"DEF:z=ok.rrd:a:AVERAGE:step=\xff",
        b"DEF:z=ok.rrd:a:AVERAGE:reduce=\xff",
        b"DEF:z=ok.rrd:a:\xff",
        b"DEF:\xff",
        b"LINE1:x#ff0000:l:dashes=\xff",
    ];
    for element in elements {
        same(&sides, &graphv(&[DEF, element]), 1);
        let mut export = xport(&[DEF]);
        export.push(element.to_vec());
        same(&sides, &export, 1);
    }
    // A name made of bytes may be defined and used.
    same(
        &sides,
        &graphv(&[b"DEF:\xff=ok.rrd:a:AVERAGE", b"LINE1:\xff#ff0000:l"]),
        0,
    );
    let long = join(&[b"LINE1:", &[0xff; 40], b"#ff0000:l"]);
    same(&sides, &graphv(&[DEF, &long]), 1);
    let options: [&[&[u8]]; 7] = [
        &[b"--legend-position", b"\xff"],
        &[b"--font-render-mode", b"\xff"],
        &[b"-a", b"\xff"],
        &[b"--units", b"\xff"],
        &[b"--slope-mode", b"\xff"],
        &[b"-u", b"\xff"],
        &[b"--tabwidth", b"\xff"],
    ];
    for option in options {
        let mut extra = option.to_vec();
        extra.extend([DEF, LINE]);
        same(&sides, &graphv(&extra), 1);
    }
}

// GR-129: each byte that is not part of a character is drawn as one
// U+FFFD, so the glyphs equal those of that many replacement characters.
#[test]
fn drawn_text_has_a_replacement_for_each_byte() {
    let Some(sides) = fixture() else { return };
    let texts: [&[u8]; 7] = [
        b"T\xffT",
        b"T\xff\xfeT",
        b"T\xe2\x82T",
        b"T\xf0\x9f\x98T",
        b"T\xed\xa0\x80T",
        b"T\xf8\x88\x80\x80\x80T",
        b"T\xc3\x28T",
    ];
    for text in texts {
        for option in [&b"--title"[..], b"--vertical-label", b"--watermark"] {
            let mut args = graph(b"graph", &[option, text, DEF, LINE]);
            args[1] = b"out.svg".to_vec();
            args.splice(2..2, [b"-a".to_vec(), b"SVG".to_vec()]);
            same(&sides, &args, 0);
        }
        let legend = join(&[b"LINE1:x#ff0000:", text]);
        let mut args = graph(b"graph", &[DEF, &legend]);
        args[1] = b"out.svg".to_vec();
        args.splice(2..2, [b"-a".to_vec(), b"SVG".to_vec()]);
        same(&sides, &args, 0);
    }
}

/// U+10FF80, U+10FFFF and U+10FFBF: genuine characters that the byte
/// carrier of the implementation spells with private-use code points.
const RANGE: [&[u8]; 3] = [
    b"\xf4\x8f\xbe\x80",
    b"\xf4\x8f\xbf\xbf",
    b"\xf4\x8f\xbe\xbf",
];

// GR-127, GR-129: a genuine character in the range the implementation
// spells bytes with is text like any other.
#[test]
fn characters_beyond_the_carrier_are_text() {
    let Some(sides) = fixture() else { return };
    let vdef: &[u8] = b"VDEF:v=x,AVERAGE";
    for ch in RANGE {
        // Legends, comments and rules.
        same(
            &sides,
            &graphv(&[DEF, &join(&[b"LINE1:x#ff0000:a", ch, b"b"])]),
            0,
        );
        same(
            &sides,
            &graphv(&[DEF, LINE, &join(&[b"COMMENT:", ch, b"\\n"])]),
            0,
        );
        // Variable names.
        same(
            &sides,
            &graphv(&[
                &join(&[b"DEF:", ch, b"=ok.rrd:a:AVERAGE"]),
                &join(&[b"LINE1:", ch, b"#ff0000:l"]),
            ]),
            0,
        );
        // PRINT and GPRINT formats, also where the 200-byte cut falls.
        for format in [
            join(&[b"PRINT:v:", ch, b" %lf ", ch]),
            join(&[b"GPRINT:v:%lf", ch, ch]),
            join(&[b"PRINT:v:%lf%s", ch]),
        ] {
            same(&sides, &graphv(&[DEF, vdef, &format]), 0);
            let mut export = xport(&[DEF, vdef]);
            export.push(format);
            export.push(b"XPORT:x:l".to_vec());
            same(&sides, &export, 0);
        }
        // The format is cut inside a character, which RRDtool then refuses,
        // and one the cut leaves whole is kept.
        let cut = join(&[b"GPRINT:v:%lf", &ch.repeat(60)]);
        same(&sides, &graphv(&[DEF, vdef, &cut]), 1);
        let whole = join(&[b"GPRINT:v:%lf", &ch.repeat(49), b"x"]);
        same(&sides, &graphv(&[DEF, vdef, &whole]), 0);
        let long = join(&[b"LINE1:x#ff0000:a", &ch.repeat(60)]);
        same(&sides, &graphv(&[DEF, &long]), 0);
        // A data source name.
        named(&sides, "n_range.rrd", ch);
        let def = join(&[b"DEF:x=n_range.rrd:", ch, b":AVERAGE"]);
        same(&sides, &graphv(&[&def, LINE]), 0);
        // Messages that quote them.
        same(
            &sides,
            &graphv(&[DEF, &join(&[b"LINE1:", ch, b"#ff0000:l"])]),
            1,
        );
        same(&sides, &graphv(&[&join(&[b"--", ch])]), 1);
    }
}

// GR-127: a long option name is cut to 47 bytes of message, so the cut can
// fall inside a character, and the quote closes only if it is reached.
#[test]
fn long_option_names_are_cut_by_bytes() {
    let Some(sides) = fixture() else { return };
    for name in [
        join(&[b"--", "\u{e9}".repeat(30).as_bytes()]),
        join(&[b"--", "a\u{e9}".repeat(15).as_bytes()]),
        join(&[b"--", &[0xff; 40]]),
        join(&[b"--", &b"a".repeat(28), b"\xff"]),
        join(&[b"--", &b"a".repeat(28), RANGE[1]]),
        join(&[b"--", &RANGE[0].repeat(12)]),
        join(&[b"--", &b"a".repeat(27), b"\xc3\xa9=x"]),
    ] {
        same(&sides, &graphv(&[&name, DEF, LINE]), 1);
        same(&sides, &xport(&[&name, DEF, b"XPORT:x:l"]), 1);
    }
}

// GR-127: time and duration formats write the bytes they were given.
#[test]
fn time_and_duration_formats_keep_bytes() {
    let Some(sides) = fixture() else { return };
    let vdef: &[u8] = b"VDEF:t=x,LAST";
    let maxima: &[u8] = b"VDEF:m=x,MAXIMUM";
    for literal in [&b"\xff"[..], RANGE[0], RANGE[1], b"caf\xc3\xa9"] {
        for element in [
            join(&[b"PRINT:t:", literal, b"%Y", literal, b":strftime"]),
            join(&[b"GPRINT:t:", literal, b"%H:%M", literal, b":strftime"]),
            join(&[b"PRINT:m:", literal, b"%H", literal, b":duration"]),
            join(&[b"GPRINT:m:", literal, b"%Mm", literal, b":valstrftime"]),
            join(&[b"PRINT:m:", literal, b"%S", literal, b":valduration"]),
        ] {
            let up = run(
                Path::new("rrdtool"),
                &sides.up,
                &graphv(&[DEF, vdef, maxima, &element]),
            );
            let ro = run(
                sides.rondi(),
                &sides.ro,
                &graphv(&[DEF, vdef, maxima, &element]),
            );
            assert!(
                up == ro,
                "{}\nrondi {}\nupstream {}",
                element.escape_ascii(),
                ro.show(),
                up.show()
            );
        }
    }
    // Axis label formats are text.
    for format in [&b"%H%\xc3\xa9"[..], RANGE[0], b"%Y-%m"] {
        same(
            &sides,
            &graphv(&[
                b"--x-grid",
                &join(&[b"HOUR:1:HOUR:2:HOUR:2:0:", format]),
                DEF,
                LINE,
            ]),
            0,
        );
    }
}

// GR-129: a genuine character the carrier would spell is the one character
// it is. On Linux with the pinned image's fonts it is a six-digit hex box
// as any character the faces lack (graph-svg.md SV-141), and a legend
// draws as RRDtool draws it. Elsewhere Pango's box is not reproduced, so
// Rondi is compared with itself: the glyphs of a title are as many as its
// characters.
#[test]
fn a_character_beyond_the_carrier_is_one_character() {
    let Some(sides) = fixture() else { return };
    if cfg!(target_os = "linux") && std::env::var_os("RONDI_REQUIRE_ORACLE").is_some() {
        for ch in RANGE {
            for item in [
                join(&[b"COMMENT:T", ch, b"T"]),
                join(&[b"LINE1:x#ff0000:T", ch, b"T"]),
                join(&[b"LINE1:x#ff0000:T", ch, ch, b"T"]),
            ] {
                let mut args = graph(b"graph", &[DEF, &item]);
                args[1] = b"out.svg".to_vec();
                args.splice(2..2, [b"-a".to_vec(), b"SVG".to_vec()]);
                same(&sides, &args, 0);
                same(&sides, &graphv(&[DEF, &item]), 0);
            }
        }
        return;
    }
    let glyphs = |title: &[u8]| {
        let mut args = graph(b"graph", &[b"--title", title, DEF, LINE]);
        args[1] = b"out.svg".to_vec();
        args.splice(2..2, [b"-a".to_vec(), b"SVG".to_vec()]);
        let output = output_within_limit(
            Command::new(sides.rondi())
                .args(args.iter().map(|word| OsStr::from_bytes(word)))
                .current_dir(&sides.ro)
                .env("TZ", "UTC")
                .env("LC_ALL", "C"),
        );
        assert!(output.status.success());
        let svg = std::fs::read_to_string(sides.ro.join("out.svg")).unwrap();
        std::fs::remove_file(sides.ro.join("out.svg")).unwrap();
        svg.lines()
            .filter(|line| line.starts_with("<use xlink:href=\"#glyph-"))
            .count()
    };
    let plain = glyphs(b"TeT");
    for ch in RANGE {
        assert_eq!(glyphs(&join(&[b"T", ch, b"T"])), plain);
        assert_eq!(glyphs(&join(&[b"T", ch, ch, b"T"])), plain + 1);
    }
    // Bytes that are not characters are one glyph each.
    assert_eq!(glyphs(b"T\xff\xfeT"), plain + 1);
}

/// `text` with each `from` replaced by `to`.
fn replace(text: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < text.len() {
        if text[at..].starts_with(from) {
            out.extend_from_slice(to);
            at += from.len();
        } else {
            out.push(text[at]);
            at += 1;
        }
    }
    out
}

/// A path for a unix socket that fits `sun_path` (104 bytes on macOS, with
/// its NUL), in the temporary directory or else in `/tmp`; `None`, with the
/// reason on standard error, if neither is short enough.
fn socket_path() -> Option<std::path::PathBuf> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let name = format!(
        "rd028-{}-{}.sock",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    );
    for dir in [std::env::temp_dir(), std::path::PathBuf::from("/tmp")] {
        let path = dir.join(&name);
        if path.as_os_str().len() < 100 {
            return Some(path);
        }
    }
    eprintln!("skipped: no directory gives a socket path under 100 bytes");
    None
}

/// What a program sent to a daemon that refuses every request, and what it
/// printed.
fn daemon_requests(program: &Path, dir: &Path, args: &[Vec<u8>]) -> Option<(Vec<u8>, Seen)> {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;
    use std::sync::{Arc, Mutex};
    let socket = socket_path()?;
    let _ = std::fs::remove_file(&socket);
    let listener = UnixListener::bind(&socket).unwrap();
    listener.set_nonblocking(true).unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let thread = {
        let (seen, done) = (seen.clone(), done.clone());
        std::thread::spawn(move || {
            while !done.load(std::sync::atomic::Ordering::SeqCst) {
                let Ok((stream, _)) = listener.accept() else {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                    continue;
                };
                stream.set_nonblocking(false).unwrap();
                let mut writer = stream.try_clone().unwrap();
                let mut reader = BufReader::new(stream);
                let mut line = Vec::new();
                while reader.read_until(b'\n', &mut line).unwrap_or(0) > 0 {
                    seen.lock().unwrap().extend_from_slice(&line);
                    line.clear();
                    if writer.write_all(b"-1 no such file\n").is_err() {
                        break;
                    }
                }
            }
        })
    };
    let address = [b"unix:", socket.as_os_str().as_bytes()].concat();
    let mut args = args.to_vec();
    for word in &mut args {
        if word == b"ADDRESS" {
            *word = address.clone();
        }
    }
    let result = run(program, dir, &args);
    done.store(true, std::sync::atomic::Ordering::SeqCst);
    thread.join().unwrap();
    let _ = std::fs::remove_file(&socket);
    // The requests name the file by its path, which holds the directory.
    let requests = seen.lock().unwrap().clone();
    let canonical = dir.canonicalize().unwrap();
    let prefix = [canonical.as_os_str().as_bytes(), b"/"].concat();
    let requests = replace(&requests, &prefix, b"DIR/");
    Some((requests, result))
}

// GR-126, GR-127: a daemon is asked for the file by its bytes, and a
// message that quotes the daemon's address keeps its bytes.
#[test]
fn daemon_requests_and_messages_keep_bytes() {
    let Some(sides) = fixture() else { return };
    let files: [&[u8]; 4] = [
        b"\xffgone.rrd",
        b"x\xf4\x8f\xbf\xbf.rrd",
        b"x\xf4\x8f\xbe\x80.rrd",
        b"caf\xc3\xa9.rrd",
    ];
    for file in files {
        let def = join(&[b"DEF:x=", file, b":a:AVERAGE"]);
        for args in [
            graphv(&[b"--daemon", b"ADDRESS", &def, LINE]),
            xport(&[b"--daemon", b"ADDRESS", &def, b"XPORT:x:l"]),
        ] {
            let Some((up_seen, up)) = daemon_requests(Path::new("rrdtool"), &sides.up, &args)
            else {
                return;
            };
            let Some((ro_seen, ro)) = daemon_requests(sides.rondi(), &sides.ro, &args) else {
                return;
            };
            assert!(
                !up_seen.is_empty() && !ro_seen.is_empty(),
                "no request was logged for {}: rrdtool {:?}, rondi {:?}",
                file.escape_ascii(),
                up_seen.escape_ascii().to_string(),
                ro_seen.escape_ascii().to_string()
            );
            assert_eq!(
                ro_seen.escape_ascii().to_string(),
                up_seen.escape_ascii().to_string(),
                "requests for {}",
                file.escape_ascii()
            );
            // The socket path is in the messages, and differs.
            assert_eq!(ro.status, up.status, "{}\n{}", ro.show(), up.show());
        }
    }
    // An address that is not one, quoted in the message.
    for address in [
        &b"[\xff"[..],
        b"[\xf4\x8f\xbf\xbf",
        b"[a]\xff",
        b"[a]\xf4\x8f\xbf\xbf",
        b"[\xf4\x8f\xbe\x80x",
    ] {
        same(&sides, &graphv(&[b"--daemon", address, DEF, LINE]), 1);
        same(
            &sides,
            &xport(&[b"--daemon", address, DEF, b"XPORT:x:l"]),
            1,
        );
    }
}

// GR-126: a message about a file names it by its bytes, whatever the file
// holds: an empty one fails to map, one without the cookie is not an RRD
// file. The name may hold a genuine character of U+10FF80 to U+10FFFF,
// which is text, or a byte that is not a character.
#[test]
fn messages_about_a_file_name_its_bytes() {
    let Some(sides) = fixture() else { return };
    let names: [&[u8]; 5] = [
        b"f\xf4\x8f\xbf\xbf.rrd",
        b"f\xf4\x8f\xbe\x80.rrd",
        b"f\xff.rrd",
        b"f\xef\xbf\xbd.rrd",
        b"caf\xc3\xa9.rrd",
    ];
    let contents: [&[u8]; 3] = [b"", b"not an rrd file, but long enough to read", b"RRD"];
    for name in names {
        // A host that refuses the name (APFS takes only UTF-8) skips it.
        if !holds(&sides.up, name) || !holds(&sides.ro, name) {
            continue;
        }
        for content in contents {
            for dir in [&sides.up, &sides.ro] {
                std::fs::write(dir.join(OsStr::from_bytes(name)), content).unwrap();
            }
            let def = join(&[b"DEF:x=", name, b":a:AVERAGE"]);
            same(&sides, &graphv(&[&def, LINE]), 1);
            same(&sides, &xport(&[&def, b"XPORT:x:l"]), 1);
        }
        for dir in [&sides.up, &sides.ro] {
            std::fs::remove_file(dir.join(OsStr::from_bytes(name))).unwrap();
        }
    }
}
