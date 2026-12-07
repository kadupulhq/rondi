#![cfg(unix)]
//! Differentials for resize and restore against pinned RRDtool 1.11.0.

mod common;

use std::io::Write;
use std::path::Path;

const BASE: &[&str] = &[
    "create",
    "base.rrd",
    "--start",
    "1000000000",
    "--step",
    "10",
    "DS:a:GAUGE:20:U:U",
    "DS:b:COUNTER:20:0:U",
    "RRA:AVERAGE:0.5:1:5",
    "RRA:MAX:0.5:2:4",
];

// D2: RRDtool checks the reserved name, the argument count, the
// action and the row count in that order, parses both numbers like C
// strtol with base 0 and ignores trailing text; the RRA checks follow the
// open (resize.md RZ-3, RZ-4).
#[test]
fn d2_resize_argument_checks_follow_rrdtool_order_and_text() {
    let Some(sides) = common::Sides::new(&[BASE], &[]) else {
        return;
    };
    for args in [
        &["resize", "resize.rrd", "0", "GROW"][..],
        &["resize", "resize.rrd"],
        &["resize", "base.rrd", "0", "GROW"],
        &["resize", "base.rrd", "0", "BAD", "0"],
        &["resize", "base.rrd", "0", "grow", "1"],
        &["resize", "base.rrd", "0", "GROW", "0"],
        &["resize", "base.rrd", "0", "SHRINK", "-3"],
        &["resize", "missing.rrd", "9", "GROW", "1"],
        &["resize", "base.rrd", "-1", "GROW", "1"],
        &["resize", "base.rrd", "5", "GROW", "1"],
        &["resize", "base.rrd", "1", "SHRINK", "4"],
        &["resize", "base.rrd", "0", "GROW", "2abc"],
        &["resize", "base.rrd", "x", "GROW", "0x2"],
    ] {
        sides.assert_same(args);
        sides.assert_same_file("resize.rrd");
        for dir in [&sides.up, &sides.ro] {
            let _ = std::fs::remove_file(dir.join("resize.rrd"));
        }
    }
}

/// Restored files carry a random rra_ptr; compare
/// them in logical row order.
fn assert_same_restored(sides: &common::Sides, name: &str) {
    let up = std::fs::read(sides.up.join(name)).ok();
    let ro = std::fs::read(sides.ro.join(name)).ok();
    assert_eq!(ro.is_some(), up.is_some(), "{name} exists on one side only");
    if let (Some(up), Some(ro)) = (up, ro) {
        assert!(
            common::masked_rrd(&ro) == common::masked_rrd(&up),
            "{name} differs"
        );
    }
}

const SOURCE: &[&[&str]] = &[
    &[
        "create",
        "s.rrd",
        "--start",
        "1000000000",
        "--step",
        "10",
        "DS:a:GAUGE:20:0:100",
        "DS:b:COUNTER:20:U:U",
        "RRA:AVERAGE:0.5:1:5",
        "RRA:MAX:0.5:2:4",
    ],
    &[
        "update",
        "s.rrd",
        "1000000010:5:100",
        "1000000020:50:300",
        "1000000030:7:310",
    ],
    &["dump", "s.rrd", "s.xml"],
];

// D1: resize opens resize.rrd with create-and-truncate semantics, so an
// existing file is truncated and replaced (RZ-12); the copy matches
// RRDtool, including the warning for a version 0001 file whose output is
// sized for a time_t live head (RZ-17) and the zero-filled output left
// behind by an unsupported version (RZ-14, RZ-18).
#[test]
fn d1_resize_writes_resize_rrd_like_rrdtool() {
    let Some(sides) = common::Sides::new(SOURCE, &[]) else {
        return;
    };
    let base = std::fs::read(sides.up.join("s.rrd")).unwrap();
    let live = 128 + 2 * 120 + 2 * 120;
    let mut legacy = base[..4].to_vec();
    legacy.extend_from_slice(b"0001");
    legacy.extend_from_slice(&base[8..live + 8]);
    legacy.extend_from_slice(&base[live + 16..]);
    sides.write("v1.rrd", &legacy);
    let mut v5 = base.clone();
    v5[4..8].copy_from_slice(b"0005");
    sides.write("v5.rrd", &v5);
    for args in [
        &["resize", "s.rrd", "0", "GROW", "2"][..],
        &["resize", "s.rrd", "0", "SHRINK", "4"],
        &["resize", "s.rrd", "1", "SHRINK", "2"],
        &["resize", "s.rrd", "1", "GROW", "3"],
        &["resize", "v1.rrd", "0", "GROW", "1"],
        &["resize", "v1.rrd", "1", "SHRINK", "1"],
        &["resize", "v5.rrd", "0", "GROW", "1"],
    ] {
        for dir in [&sides.up, &sides.ro] {
            let _ = std::fs::remove_file(dir.join("resize.rrd"));
        }
        sides.assert_same(args);
        sides.assert_same_file("resize.rrd");
    }
}

// D7: restore takes -r and -f.
#[test]
fn d7_restore_accepts_short_options() {
    let Some(sides) = common::Sides::new(SOURCE, &[]) else {
        return;
    };
    sides.assert_same(&["restore", "-r", "s.xml", "r.rrd"]);
    assert_same_restored(&sides, "r.rrd");
    sides.assert_same(&["restore", "-f", "s.xml", "s.rrd"]);
    assert_same_restored(&sides, "s.rrd");
}

// D9: restore converts numbers with RRDtool's number parser (restore.md
// RS-38), whose result can differ from correctly rounded parsing in the
// last bits.
#[test]
fn d9_restore_numbers_use_rrdtool_decimal_conversion() {
    let rows = [
        "1.4507475627e-193",
        "8.2380098498e+188",
        "6.0412473305e-118",
        "-3.2195486218e+05",
        "0.5961240497818927871",
        "2.4791866429e+250",
    ]
    .iter()
    .map(|v| format!("<row><v>{v}</v></row>"))
    .collect::<String>();
    let xml = format!(
        "<rrd><version>0003</version><step>1</step><lastupdate>1000000300</lastupdate>\
         <ds><name>a</name><type>GAUGE</type><minimal_heartbeat>20</minimal_heartbeat>\
         <min>NaN</min><max>NaN</max><last_ds>U</last_ds><value>0.0</value>\
         <unknown_sec>0</unknown_sec></ds><rra><cf>LAST</cf><pdp_per_row>1</pdp_per_row>\
         <params><xff>0.5</xff></params><cdp_prep><ds><primary_value>0.1234567890123456789</primary_value>\
         <secondary_value>0</secondary_value><value>NaN</value>\
         <unknown_datapoints>0</unknown_datapoints></ds></cdp_prep><database>{rows}</database></rra></rrd>"
    );
    let Some(sides) = common::Sides::new(&[], &[("in.xml", xml.as_bytes())]) else {
        return;
    };
    sides.assert_same(&["restore", "in.xml", "out.rrd"]);
    assert_same_restored(&sides, "out.rrd");
}

// D10: restore writes the target "-" to stdout.
#[test]
fn d10_restore_dash_target_writes_stdout() {
    let Some(sides) = common::Sides::new(SOURCE, &[]) else {
        return;
    };
    let [up, ro] = [std::path::Path::new("rrdtool"), sides.rondi()].map(|program| {
        std::process::Command::new(program)
            .args(["restore", "s.xml", "-"])
            .current_dir(&sides.up)
            .output()
            .unwrap()
    });
    assert_eq!(
        (ro.status.code(), &ro.stderr),
        (up.status.code(), &up.stderr)
    );
    assert!(common::masked_rrd(&ro.stdout) == common::masked_rrd(&up.stdout));
}

// D11 and fuzz C6: restore matches tags case-insensitively (RS-13),
// keeps the first white-space-delimited word of a text node, treats any
// text containing "nan" or "inf" as special (RS-37), reads integers
// like C strtoul/strtoll with base 0 (RS-34, RS-35), leaves missing fields
// zero (RS-24), accepts any version and rejects unknown tags, each with
// RRDtool's text.
#[test]
fn d11_restore_xml_reading_matches_the_pull_parser() {
    let Some(sides) = common::Sides::new(SOURCE, &[]) else {
        return;
    };
    let xml = std::fs::read_to_string(sides.up.join("s.xml")).unwrap();
    let variants = [
        xml.replace("<v>7.0000000000e+00</v>", "<v>7.0000000000e+00 junk</v>"),
        xml.replace("<cf>AVERAGE</cf>", "<CF>AVERAGE</CF>"),
        xml.replacen("<v>NaN</v>", "<v>banana</v>", 1),
        xml.replacen("<v>NaN</v>", "<v>-Infinity</v>", 1),
        xml.replace("<step>10</step>", "<step>0x0a</step>"),
        xml.replace("<step>10</step>", "<step>012</step>"),
        xml.replace("<step>10</step>", "<step>-10</step>"),
        xml.replace("<lastupdate>", "<lastupdate>0x")
            .replacen("0x1000000030", "0x3b9aca1e", 1),
        xml.replace("<step>10</step>", "<step>99999999999999999999999</step>"),
        xml.lines()
            .filter(|line| !line.contains("<unknown_sec>"))
            .collect::<Vec<_>>()
            .join("\n"),
        xml.replace("<min>0.0000000000e+00</min>", ""),
        xml.replace("<version>0003</version>", "<version>0004</version>"),
        xml.replace("<version>0003</version>", "<version>00055</version>"),
        xml.replace("<version>0003</version>", ""),
        xml.replace(
            "<unknown_sec> 0 </unknown_sec>",
            "<unknown_sec> 0 </unknown_sec><bogus>1</bogus>",
        ),
        xml.replacen("<xff>5.0000000000e-01</xff>", "", 1),
        xml.replacen(
            "<xff>5.0000000000e-01</xff>",
            "<xff>5.0000000000e-01</xff><bogus>1</bogus>",
            1,
        ),
        xml.replacen("<xff>5.0000000000e-01</xff>", "<xff>q</xff>", 1),
        xml.replacen("<v>NaN</v>", "<v>abc</v>", 1),
        xml.replacen("<v>NaN</v>", "<v>12abc</v>", 1),
        xml.replacen("<v>NaN</v>", "<v/>", 1),
        xml.replacen("<v>NaN</v>", "<v>1<!--c-->2</v>", 1),
        xml.replace("<cf>AVERAGE</cf>", "<cf><![CDATA[x]]>AVERAGE</cf>"),
        xml.replace("<name> a </name>", "<name> abcdefghijklmnopqrstu </name>"),
        xml.replace("<cf>AVERAGE</cf>", "<cf>AVG</cf>"),
        xml.replace("<type> GAUGE </type>", "<type> GAUGES </type>"),
        xml.replacen("</rra>", "</rra><ds><name>c</name></ds>", 1),
        xml.replace("<rrd>", "<rrdx>").replace("</rrd>", "</rrdx>"),
        xml.replacen("</row>", "</row><bogus>1</bogus>", 1),
    ];
    for (index, variant) in variants.iter().enumerate() {
        assert_same_restore(&sides, &format!("v{index}"), variant.as_bytes());
    }
    sides.assert_same(&["restore", "missing.xml", "m.rrd"]);
}

/// Writes `xml` as `name.xml` on both sides, restores it from the file and
/// from stdin, and asserts the same exit status, stdout, stderr and output.
fn assert_same_restore(sides: &common::Sides, name: &str, xml: &[u8]) {
    let input = format!("{name}.xml");
    sides.write(&input, xml);
    let target = format!("{name}.rrd");
    let (up, ro) = sides.both(&["restore", &input, &target], &[]);
    assert_eq!(ro, up, "{input}");
    assert_same_restored(sides, &target);
    let target = format!("{name}-stdin.rrd");
    let [up, ro] = [
        (Path::new("rrdtool"), &sides.up),
        (sides.rondi(), &sides.ro),
    ]
    .map(|(program, dir)| {
        let mut child = std::process::Command::new(program)
            .args(["restore", "-", &target])
            .current_dir(dir)
            .env("TZ", "UTC")
            .env("LC_ALL", "C")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        // restore can reject the document and exit before reading all of
        // it; the broken pipe that leaves is not part of the check.
        if let Err(error) = child.stdin.take().unwrap().write_all(xml) {
            assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe, "{error}");
        }
        let output = child.wait_with_output().unwrap();
        (
            output.status.code(),
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    });
    assert_eq!(ro, up, "{input} from stdin");
    assert_same_restored(sides, &target);
}

// Integer fields fail on any errno that the C library's strtoul/strtoll
// leave set. FreeBSD-derived libcs set EINVAL when nothing
// converts, so there a non-numeric or empty integer field is an error;
// glibc leaves errno alone and the field reads as 0.
#[test]
fn restore_integer_fields_follow_the_libc_errno() {
    let Some(sides) = common::Sides::new(SOURCE, &[]) else {
        return;
    };
    let xml = std::fs::read_to_string(sides.up.join("s.xml")).unwrap();
    let variants = [
        ("hb", "<minimal_heartbeat>20<", "<minimal_heartbeat>abc<"),
        ("hbempty", "<minimal_heartbeat>20<", "<minimal_heartbeat><"),
        ("step", "<step>10<", "<step>abc<"),
        ("last", "<lastupdate>1000000030<", "<lastupdate>abc<"),
        ("ppr", "<pdp_per_row>1<", "<pdp_per_row>x<"),
        ("usec", "<unknown_sec> 0 <", "<unknown_sec> x <"),
        ("udp", "<unknown_datapoints>0<", "<unknown_datapoints>x<"),
    ];
    for (name, from, to) in variants {
        assert!(xml.contains(from), "{from}");
        assert_same_restore(&sides, name, xml.replacen(from, to, 1).as_bytes());
    }
}

// libxml2 detects a UTF-8 byte order mark and skips it, so a dump saved
// with one restores like the plain file.
#[test]
fn restore_skips_a_utf8_byte_order_mark() {
    let Some(sides) = common::Sides::new(SOURCE, &[]) else {
        return;
    };
    let mut xml = b"\xef\xbb\xbf".to_vec();
    xml.extend_from_slice(&std::fs::read(sides.up.join("s.xml")).unwrap());
    assert_same_restore(&sides, "bom", &xml);
    let bare = std::fs::read_to_string(sides.up.join("s.xml")).unwrap();
    let bare = &bare[bare.find("<rrd>").unwrap()..];
    let mut xml = b"\xef\xbb\xbf".to_vec();
    xml.extend_from_slice(bare.as_bytes());
    assert_same_restore(&sides, "bom-bare", &xml);
}

// Content after </rrd> is a libxml2 parse error ("Extra content at the end
// of the document"), raised when the reader reaches the input chunk holding
// it. A named file reaches that chunk while still inside the last RRA, so
// the restore fails mid-archive and then also on the next row; stdin
// arrives a line at a time and fails only after </rra>, leaving the error
// set on a parse that succeeds, so the file is written (RS-59).
// Trailing white space and comments are allowed.
#[test]
fn restore_rejects_content_after_the_root_element() {
    let Some(sides) = common::Sides::new(SOURCE, &[]) else {
        return;
    };
    let xml = std::fs::read(sides.up.join("s.xml")).unwrap();
    let root = String::from_utf8_lossy(&xml);
    let root = &root[root.find("<rrd>").unwrap()..];
    for (name, tail) in [
        ("ws", "\n\n  \n".to_owned()),
        ("comment", "<!-- c -->\n".to_owned()),
        ("pi", "<?pi x?>\n".to_owned()),
        ("element", "<x/>\n".to_owned()),
        ("text", "junk\n".to_owned()),
        ("char", "x".to_owned()),
        ("second", root.to_owned()),
    ] {
        let mut variant = xml.clone();
        variant.extend_from_slice(tail.as_bytes());
        assert_same_restore(&sides, &format!("tail-{name}"), &variant);
    }
}

// The "line"/"ling" numbers are libxml2's parser line number: how far
// the parser has consumed, which depends on where each 512-byte chunk (or
// stdin line) ends and on the reader reading ahead before it hands
// out a node's only text child. Every value in the dump is made invalid in
// turn so each lands at a different place relative to those boundaries.
#[test]
fn restore_error_lines_follow_the_parser() {
    let Some(sides) = common::Sides::new(SOURCE, &[]) else {
        return;
    };
    let xml = std::fs::read_to_string(sides.up.join("s.xml")).unwrap();
    let mut cases = 0;
    let mut rest = 0;
    while let Some(offset) = xml[rest..].find('>') {
        let start = rest + offset + 1;
        rest = start;
        let Some(length) = xml[start..].find('<') else {
            break;
        };
        let value = &xml[start..start + length];
        if value.trim().is_empty() || !xml[start + length..].starts_with("</") {
            continue;
        }
        let variant = format!("{}zz{}", &xml[..start], &xml[start + length..]);
        assert_same_restore(&sides, &format!("value{cases}"), variant.as_bytes());
        cases += 1;
    }
    assert!(cases > 30, "{cases}");
}

// Malformed XML fails inside libxml2, whose message RRDtool reports
// as "error reading/parsing XML: ..." (newlines turned into spaces). For a
// named file libxml2 also prints "file:line: parser error : ..." and the
// offending line to stderr first; for stdin RRDtool silences it.
#[test]
fn restore_reports_libxml2_parse_errors() {
    let Some(sides) = common::Sides::new(SOURCE, &[]) else {
        return;
    };
    let xml = std::fs::read(sides.up.join("s.xml")).unwrap();
    let text = String::from_utf8_lossy(&xml).into_owned();
    let mut variants: Vec<(String, Vec<u8>)> = vec![
        ("empty".into(), Vec::new()),
        ("blank".into(), b"\n\n".to_vec()),
        ("text".into(), b"hello world\n".to_vec()),
        (
            "mismatch".into(),
            text.replacen("</step>", "</stp>", 1).into_bytes(),
        ),
        (
            "unclosed".into(),
            text.replacen("</step>", "</step", 1).into_bytes(),
        ),
        (
            "lt".into(),
            text.replacen("<step>10", "<step>10<", 1).into_bytes(),
        ),
        (
            "entity".into(),
            text.replacen("<step>10", "<step>&nope;10", 1).into_bytes(),
        ),
        (
            "charref".into(),
            text.replacen("<step>10", "<step>&#1;10", 1).into_bytes(),
        ),
        (
            "cdata-end".into(),
            text.replacen("<step>10", "<step>1]]>0", 1).into_bytes(),
        ),
        (
            "hyphens".into(),
            text.replacen("<!-- Seconds", "<!-- Sec -- onds", 1)
                .into_bytes(),
        ),
        (
            "attr".into(),
            text.replacen("<step>", "<step a='1' a='2'>", 1)
                .into_bytes(),
        ),
        (
            "decl".into(),
            text.replacen("version=\"1.0\"", "version=\"2.0\"", 1)
                .into_bytes(),
        ),
        (
            "encoding".into(),
            text.replacen("utf-8", "no-such-charset", 1).into_bytes(),
        ),
    ];
    for cut in [100, 1000, 1500, 2000, xml.len() - 20] {
        variants.push((format!("cut{cut}"), xml[..cut].to_vec()));
    }
    for (name, variant) in &variants {
        assert_same_restore(&sides, name, variant);
    }
}

// Deliberate divergence: a parse error that leaves the reader on a
// comment or white space (an end-tag mismatch on the next stdin line) makes
// RRDtool retry forever (restore.md RS-15a). Rondi gives up and reports the
// libxml2 error.
#[test]
fn restore_stops_where_rrdtool_spins_after_a_parse_error() {
    let Some(sides) = common::Sides::new(SOURCE, &[]) else {
        return;
    };
    let xml = std::fs::read_to_string(sides.up.join("s.xml")).unwrap();
    let xml = xml.replacen("<step>10</step>", "<step><!-- c -->\n</stp>", 1);
    let mut child = std::process::Command::new(sides.rondi())
        .args(["restore", "-", "spin.rrd"])
        .current_dir(&sides.ro)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    // restore can reject the document and exit before reading all of it;
    // the broken pipe that leaves is not part of the check.
    if let Err(error) = child.stdin.take().unwrap().write_all(xml.as_bytes()) {
        assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe, "{error}");
    }
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        String::from_utf8_lossy(&output.stderr),
        "ERROR: error reading/parsing XML: Opening and ending tag mismatch: step line 6 and stp \n"
    );
    assert!(!sides.ro.join("spin.rrd").exists());
}

// An RRA without rows (restore.md RS-63): on aarch64 RRDtool fails with an
// allocation error; on x86-64 it dies with SIGFPE, which Rondi does not
// imitate.
#[test]
fn restore_rejects_an_empty_database() {
    let Some(sides) = common::Sides::new(SOURCE, &[]) else {
        return;
    };
    let xml = std::fs::read_to_string(sides.up.join("s.xml")).unwrap();
    let start = xml.find("<database>").unwrap() + "<database>".len();
    let end = xml.find("</database>").unwrap();
    let variant = format!("{}{}", &xml[..start], &xml[end..]);
    if cfg!(target_arch = "aarch64") {
        assert_same_restore(&sides, "emptydb", variant.as_bytes());
        return;
    }
    sides.write("emptydb.xml", variant.as_bytes());
    let (up, ro) = sides.both(&["restore", "emptydb.xml", "emptydb.rrd"], &[]);
    assert_eq!(up.status, None, "{up:?}");
    assert_eq!(ro.status, Some(1));
    assert_eq!(
        ro.stderr,
        "ERROR: restore of an RRA without rows is not supported\n"
    );
    assert!(!sides.ro.join("emptydb.rrd").exists());
}

// restore writes the target in place: it creates a missing target with
// mode 0666 less the umask, fails on an existing one without -f, and keeps
// the inode with -f (RS-54, RS-55, RS-57).
#[test]
fn restore_writes_the_target_in_place() {
    use std::os::unix::fs::MetadataExt;
    let Some(sides) = common::Sides::new(SOURCE, &[]) else {
        return;
    };
    sides.assert_same(&["restore", "s.xml", "s.rrd"]);
    for dir in [&sides.up, &sides.ro] {
        std::fs::copy(dir.join("s.rrd"), dir.join("t.rrd")).unwrap();
    }
    let inode = |dir: &std::path::Path| std::fs::metadata(dir.join("t.rrd")).unwrap().ino();
    let before = (inode(&sides.up), inode(&sides.ro));
    sides.assert_same(&["restore", "-f", "s.xml", "t.rrd"]);
    assert_eq!((inode(&sides.up), inode(&sides.ro)), before);
    assert_same_restored(&sides, "t.rrd");
    let mode =
        |dir: &std::path::Path| std::fs::metadata(dir.join("new.rrd")).unwrap().mode() & 0o777;
    for (program, dir) in [
        ("rrdtool".to_owned(), &sides.up),
        (sides.rondi().display().to_string(), &sides.ro),
    ] {
        let status = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg("umask 027; exec \"$0\" restore s.xml new.rrd")
            .arg(program)
            .current_dir(dir)
            .status()
            .unwrap();
        assert!(status.success());
    }
    assert_eq!(mode(&sides.up), 0o640);
    assert_eq!(mode(&sides.ro), 0o640);
}

// D12, an intentional divergence: RRDtool does not truncate, so restoring
// over a longer file keeps its tail (RS-56). Rondi truncates the target
// to the restored length.
#[test]
fn d12_restore_over_a_longer_file_truncates_it() {
    let Some(sides) = common::Sides::new(SOURCE, &[]) else {
        return;
    };
    let mut longer = std::fs::read(sides.ro.join("s.rrd")).unwrap();
    longer.extend_from_slice(&[0xab; 4096]);
    sides.write("t.rrd", &longer);
    sides.assert_same(&["restore", "-f", "s.xml", "t.rrd"]);
    let up = std::fs::read(sides.up.join("t.rrd")).unwrap();
    let ro = std::fs::read(sides.ro.join("t.rrd")).unwrap();
    assert_eq!(up.len(), longer.len());
    assert_eq!(ro.len(), longer.len() - 4096);
    assert!(common::masked_rrd(&ro) == common::masked_rrd(&up[..ro.len()]));
}

// A restore target, a dump output file and resize.rrd are written through
// a symbolic or hard link, as RRDtool does (cli.md CLI-80, resize.md RZ-12).
#[test]
fn outputs_follow_links() {
    let Some(sides) = common::Sides::new(SOURCE, &[]) else {
        return;
    };
    for dir in [&sides.up, &sides.ro] {
        for victim in ["v1", "v2", "v3", "v4"] {
            std::fs::write(dir.join(victim), b"keep").unwrap();
        }
        std::os::unix::fs::symlink("v1", dir.join("link.rrd")).unwrap();
        std::os::unix::fs::symlink("v2", dir.join("link.xml")).unwrap();
        std::fs::hard_link(dir.join("v3"), dir.join("hard.rrd")).unwrap();
        std::os::unix::fs::symlink("v4", dir.join("resize.rrd")).unwrap();
    }
    for args in [
        &["restore", "s.xml", "link.rrd"][..],
        &["restore", "-f", "s.xml", "link.rrd"],
        &["restore", "-f", "s.xml", "hard.rrd"],
        &["dump", "s.rrd", "link.xml"],
        &["resize", "s.rrd", "0", "GROW", "1"],
    ] {
        sides.assert_same(args);
    }
    assert_same_restored(&sides, "v1");
    assert_same_restored(&sides, "v3");
    sides.assert_same_file("v2");
    sides.assert_same_file("v4");
    assert!(
        std::fs::symlink_metadata(sides.ro.join("resize.rrd"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
}

// Rondi policy, not RRDtool behavior: resize.rrd naming the input through
// a symbolic or hard link is refused before anything is truncated, where
// RRDtool destroys the input (resize.md RZ-13, COMPATIBILITY_DEFECTS.md
// ID-005).
#[test]
fn resize_refuses_to_overwrite_its_input() {
    let Some(sides) = common::Sides::new(SOURCE, &[]) else {
        return;
    };
    let original = std::fs::read(sides.ro.join("s.rrd")).unwrap();
    for link in ["symbolic", "hard"] {
        let output = sides.ro.join("resize.rrd");
        if link == "symbolic" {
            std::os::unix::fs::symlink("s.rrd", &output).unwrap();
        } else {
            std::fs::hard_link(sides.ro.join("s.rrd"), &output).unwrap();
        }
        let result = std::process::Command::new(sides.rondi())
            .args(["resize", "s.rrd", "0", "GROW", "1"])
            .current_dir(&sides.ro)
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(1), "{link}: {result:?}");
        assert_eq!(
            String::from_utf8_lossy(&result.stderr),
            "ERROR: refusing to write resize.rrd over its input\n",
            "{link}"
        );
        assert_eq!(
            std::fs::read(sides.ro.join("s.rrd")).unwrap(),
            original,
            "{link}"
        );
        std::fs::remove_file(&output).unwrap();
    }
}
