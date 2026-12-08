//! Replays the SVG vectors in `data/graph_svg_vectors.json`.
//!
//! The vectors were captured from RRDtool 1.11.0 by
//! `scripts/graph-svg-vectors.py` and are described in
//! `docs/compatibility/graph-svg.md` (rules SV-n). The table's `expect` is
//! the pinned Linux aarch64 container; `expect_platform` holds the macOS
//! and Linux x86_64 results where they differ.
//!
//! Both sides are normalized as the capture script does (SV-60 to SV-64):
//! every glyph outline becomes `{outline}`, the empty masks some hosts write
//! for blank glyphs are dropped, `source-N` ids are renumbered in order of
//! appearance, the size after `BLOB_SIZE:` is checked against the document
//! length and becomes `*`, and the work directory becomes `{CWD}`. PDF and
//! EPS vectors are samples for the feasibility section of the
//! specification: Rondi refuses both formats, which is what is checked
//! here. Every SVG vector must match unless `PENDING` lists it, with the
//! reason, for this host.
#![cfg(unix)]

#[macro_use]
mod common;

use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

const VECTORS: &str = include_str!("data/graph_svg_vectors.json");
const FILE_TIME_SECS: u64 = 1_000_000_000;

/// Hosts whose expectations a pending entry covers.
const ALL: &[&str] = &["linux-aarch64", "linux-x86_64", "macos"];
const LINUX: &[&str] = &["linux-aarch64", "linux-x86_64"];

/// Vectors Rondi's SVG renderer does not match yet, the hosts whose
/// expectation it misses, and why. Each is still run: a pending vector
/// that starts to match fails the test so that it is removed from here.
const PENDING: &[(&str, &[&str], &str)] = &[
    (
        "svg-doc-001",
        &["linux-aarch64", "macos"],
        "SV-81: these hosts label one more y line just below the top of the autoscaled range",
    ),
    (
        "svg-doc-003",
        &["linux-aarch64", "macos"],
        "SV-81: these hosts label one more y line just below the top of the autoscaled range",
    ),
    (
        "svg-line-027",
        ALL,
        "SV-81: an extra labelled y line in an autoscaled range",
    ),
    (
        "svg-line-034",
        ALL,
        "SV-81: an extra labelled y line in an autoscaled range",
    ),
    (
        "svg-area-040",
        ALL,
        "SV-81: an extra labelled y line in an autoscaled range",
    ),
    ("svg-doc-012", ALL, "--alt-y-grid is not implemented"),
    (
        "svg-doc-013",
        ALL,
        "the logarithmic y grid is not implemented",
    ),
    (
        "svg-doc-014",
        ALL,
        "the right axis grid and labels are not implemented",
    ),
    (
        "svg-text-062",
        ALL,
        "the right axis grid and labels are not implemented",
    ),
    (
        "svg-doc-021",
        ALL,
        "graphs too low for labels: RRDtool labels every line and writes empty runs",
    ),
    (
        "svg-area-046",
        ALL,
        "gradient areas under --slope-mode are not implemented",
    ),
    (
        "svg-text-058",
        ALL,
        "SV-83: fonts named by --font are not read",
    ),
    (
        "svg-text-059",
        &["macos"],
        "SV-83: fonts named by --font are not read",
    ),
    ("svg-text-060", ALL, "SV-83: RRD_DEFAULT_FONT is not read"),
    (
        "svg-text-061",
        ALL,
        "--pango-markup weights and styles are not drawn",
    ),
    (
        "svg-doc-018",
        LINUX,
        "SV-80: host font metrics of zoomed text; Rondi follows the macOS ones",
    ),
    (
        "svg-doc-019",
        LINUX,
        "SV-80: host font metrics of zoomed text; Rondi follows the macOS ones",
    ),
    (
        "svg-out-065",
        LINUX,
        "graph.md GR-81: zoomed legend coords differ by host; Rondi follows macOS",
    ),
    (
        "svg-raxis-079",
        ALL,
        "SV-27, SV-105 to SV-110: right-axis labels and third axis are not drawn",
    ),
    (
        "svg-raxis-080",
        ALL,
        "SV-111: right-axis labels and vertical label are not drawn",
    ),
    (
        "svg-raxis-081",
        ALL,
        "SV-105 to SV-110: right-axis labels are not drawn",
    ),
    (
        "svg-raxis-082",
        ALL,
        "SV-105 to SV-110: right-axis labels are not drawn",
    ),
    (
        "svg-raxis-083",
        ALL,
        "SV-105 to SV-110: right-axis labels are not drawn",
    ),
    (
        "svg-raxis-084",
        ALL,
        "SV-105 to SV-110: right-axis labels are not drawn",
    ),
    (
        "svg-raxis-085",
        ALL,
        "SV-105 to SV-110: right-axis labels are not drawn",
    ),
    (
        "svg-raxis-086",
        ALL,
        "SV-105 to SV-110: right-axis labels are not drawn",
    ),
    (
        "svg-raxis-087",
        ALL,
        "SV-105 to SV-110: right-axis labels are not drawn",
    ),
    (
        "svg-raxis-088",
        ALL,
        "SV-105 to SV-110: right-axis labels are not drawn",
    ),
    (
        "svg-raxis-089",
        ALL,
        "SV-105 to SV-110: right-axis labels are not drawn",
    ),
    (
        "svg-raxis-090",
        ALL,
        "SV-105 to SV-110: right-axis labels are not drawn",
    ),
    (
        "svg-raxis-091",
        ALL,
        "SV-105 to SV-110: right-axis labels are not drawn",
    ),
    (
        "svg-raxis-092",
        ALL,
        "SV-105 to SV-110: right-axis labels are not drawn",
    ),
    (
        "svg-raxis-093",
        ALL,
        "SV-105 to SV-110: right-axis labels are not drawn",
    ),
    (
        "svg-raxis-094",
        ALL,
        "SV-105 to SV-110: right-axis labels are not drawn",
    ),
    (
        "svg-raxis-095",
        ALL,
        "SV-105 to SV-110: right-axis labels are not drawn",
    ),
    (
        "svg-raxis-096",
        ALL,
        "SV-105 to SV-110: right-axis labels are not drawn",
    ),
    (
        "svg-raxis-097",
        ALL,
        "SV-105 to SV-110: right-axis labels are not drawn",
    ),
    (
        "svg-raxis-098",
        ALL,
        "SV-105 to SV-110: right-axis labels are not drawn",
    ),
    (
        "svg-raxis-099",
        ALL,
        "SV-105 to SV-110: right-axis labels are not drawn",
    ),
    (
        "svg-raxis-100",
        ALL,
        "SV-105 to SV-110: right-axis labels are not drawn",
    ),
    (
        "svg-raxis-101",
        ALL,
        "SV-105 to SV-110: right-axis labels are not drawn",
    ),
    (
        "svg-raxis-102",
        ALL,
        "SV-105 to SV-110: right-axis labels are not drawn",
    ),
    (
        "svg-raxis-103",
        ALL,
        "SV-105 to SV-110: right-axis labels are not drawn",
    ),
    (
        "svg-raxis-104",
        ALL,
        "SV-111: the right vertical label is not drawn",
    ),
    (
        "svg-raxis-105",
        ALL,
        "SV-27, SV-105: the third axis line and arrow are not drawn",
    ),
    (
        "svg-raxis-106",
        ALL,
        "SV-111: right-axis labels and vertical label are not drawn",
    ),
    (
        "svg-raxis-107",
        ALL,
        "SV-111: right-axis labels and vertical label are not drawn",
    ),
    (
        "svg-raxis-108",
        ALL,
        "SV-111: right-axis labels and vertical label are not drawn",
    ),
    (
        "svg-raxis-109",
        ALL,
        "SV-111: right-axis labels and vertical label are not drawn",
    ),
    (
        "svg-raxis-110",
        ALL,
        "SV-111: right-axis labels and vertical label are not drawn",
    ),
    (
        "svg-raxis-111",
        ALL,
        "SV-111: right-axis labels and vertical label are not drawn",
    ),
    (
        "svg-raxis-112",
        ALL,
        "SV-111: right-axis labels and vertical label are not drawn",
    ),
    (
        "svg-raxis-113",
        ALL,
        "SV-105 to SV-110: right-axis labels are not drawn",
    ),
    (
        "svg-raxis-114",
        ALL,
        "SV-111: right-axis labels and vertical label are not drawn",
    ),
    (
        "svg-raxis-115",
        ALL,
        "SV-108, SV-112: right-axis labels and --alt-y-grid are not drawn",
    ),
    (
        "svg-raxis-116",
        ALL,
        "SV-110: right-axis labels and the logarithmic grid are not drawn",
    ),
    (
        "svg-alty-117",
        ALL,
        "SV-112 to SV-115: --alt-y-grid is not implemented",
    ),
    (
        "svg-alty-118",
        ALL,
        "SV-112 to SV-115: --alt-y-grid is not implemented",
    ),
    (
        "svg-alty-119",
        ALL,
        "SV-112 to SV-115: --alt-y-grid is not implemented",
    ),
    (
        "svg-alty-120",
        ALL,
        "SV-112 to SV-115: --alt-y-grid is not implemented",
    ),
    (
        "svg-alty-121",
        ALL,
        "SV-112 to SV-115: --alt-y-grid is not implemented",
    ),
    (
        "svg-alty-122",
        ALL,
        "SV-112 to SV-115: --alt-y-grid is not implemented",
    ),
    (
        "svg-alty-123",
        ALL,
        "SV-112 to SV-115: --alt-y-grid is not implemented",
    ),
    (
        "svg-alty-124",
        ALL,
        "SV-112 to SV-115: --alt-y-grid is not implemented",
    ),
    (
        "svg-alty-125",
        ALL,
        "SV-112 to SV-115: --alt-y-grid is not implemented",
    ),
    (
        "svg-alty-126",
        ALL,
        "SV-112 to SV-115: --alt-y-grid is not implemented",
    ),
    (
        "svg-alty-127",
        ALL,
        "SV-112 to SV-115: --alt-y-grid is not implemented",
    ),
    (
        "svg-alty-128",
        ALL,
        "SV-112 to SV-115: --alt-y-grid is not implemented",
    ),
    (
        "svg-alty-129",
        ALL,
        "SV-112 to SV-115: --alt-y-grid is not implemented",
    ),
    (
        "svg-alty-130",
        ALL,
        "SV-112 to SV-115: --alt-y-grid is not implemented",
    ),
    (
        "svg-alty-131",
        ALL,
        "SV-112 to SV-115: --alt-y-grid is not implemented",
    ),
    (
        "svg-alty-132",
        ALL,
        "SV-112 to SV-115: --alt-y-grid is not implemented",
    ),
    (
        "svg-alty-134",
        ALL,
        "SV-112 to SV-115: --alt-y-grid is not implemented",
    ),
    (
        "svg-alty-135",
        ALL,
        "SV-112 to SV-115: --alt-y-grid is not implemented",
    ),
    (
        "svg-alty-136",
        ALL,
        "SV-112 to SV-115: --alt-y-grid is not implemented",
    ),
    (
        "svg-alty-137",
        ALL,
        "SV-112 to SV-115: --alt-y-grid is not implemented",
    ),
    (
        "svg-alty-138",
        ALL,
        "SV-112 to SV-115: --alt-y-grid is not implemented",
    ),
    (
        "svg-alty-139",
        ALL,
        "SV-112 to SV-115: --alt-y-grid is not implemented",
    ),
    (
        "svg-alty-140",
        ALL,
        "SV-115: --alt-y-grid with --y-grid is not implemented",
    ),
    (
        "svg-alty-141",
        ALL,
        "SV-112 to SV-115: --alt-y-grid is not implemented",
    ),
    (
        "svg-alty-142",
        ALL,
        "SV-112, SV-116: --alt-y-grid is not implemented",
    ),
    (
        "svg-alty-143",
        ALL,
        "SV-112, SV-116: --alt-y-grid is not implemented",
    ),
    (
        "svg-alty-144",
        ALL,
        "SV-113: --alt-y-grid is not implemented (and unsettled here)",
    ),
    (
        "svg-alty-145",
        ALL,
        "SV-109, SV-112: right axis and --alt-y-grid are not drawn",
    ),
    (
        "svg-grid-146",
        ALL,
        "SV-116: lines within half a pixel outside the graph are not drawn",
    ),
];

/// The pending reason of a vector on this host.
fn pending_here(id: &str) -> Option<&'static str> {
    let host = platform_key().unwrap_or("linux-aarch64");
    PENDING
        .iter()
        .find(|(pending, hosts, _)| *pending == id && hosts.contains(&host))
        .map(|(_, _, reason)| *reason)
}

/// The policy text Rondi prints for `--imgformat PDF` and `EPS` (RD-006,
/// graph.md GR-93), which stay refused.
const REFUSED: &str = "RRDtool graph format ";

struct Vector {
    id: String,
    env: Vec<(String, String)>,
    steps: Vec<Step>,
    tags: Vec<String>,
    rules: String,
    expect: Value,
    expect_platform: Value,
}

struct Step {
    args: Vec<String>,
    inspect: Vec<String>,
}

/// The `expect_platform` key for this host; Linux aarch64 uses `expect`.
fn platform_key() -> Option<&'static str> {
    if cfg!(target_os = "linux") && cfg!(target_arch = "x86_64") {
        Some("linux-x86_64")
    } else if cfg!(target_os = "macos") {
        Some("macos")
    } else {
        None
    }
}

impl Vector {
    fn tagged(&self, tag: &str) -> bool {
        self.tags.iter().any(|t| t == tag)
    }

    fn frozen(&self) -> Option<&Value> {
        if self.tagged("unstable") {
            return None;
        }
        platform_key()
            .and_then(|key| self.expect_platform.get(key))
            .or(Some(&self.expect))
    }

    /// The vector format the vector asks for, if any (SVG, PDF or EPS,
    /// matched exactly as RRDtool matches `--imgformat`).
    fn vector_format(&self) -> Option<&str> {
        self.steps.iter().find_map(|step| {
            step.args.windows(2).find_map(|pair| {
                let is_option = pair[0] == "--imgformat" || pair[0] == "-a";
                (is_option && matches!(pair[1].as_str(), "SVG" | "PDF" | "EPS"))
                    .then_some(pair[1].as_str())
            })
        })
    }

    /// PDF and EPS samples are compared by signature only.
    fn sample(&self) -> bool {
        matches!(self.vector_format(), Some("PDF" | "EPS"))
    }
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .map(|item| item.as_str().unwrap().to_owned())
                .collect()
        })
        .unwrap_or_default()
}

fn load() -> (Value, Vec<Vector>) {
    let table: Value = serde_json::from_str(VECTORS).expect("graph_svg_vectors.json parses");
    let vectors = table["vectors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|case| Vector {
            id: case["id"].as_str().unwrap().to_owned(),
            env: case
                .get("env")
                .and_then(Value::as_object)
                .map(|env| {
                    env.iter()
                        .map(|(k, v)| (k.clone(), v.as_str().unwrap().to_owned()))
                        .collect()
                })
                .unwrap_or_default(),
            steps: case["steps"]
                .as_array()
                .unwrap()
                .iter()
                .map(|step| Step {
                    args: strings(&step["args"]),
                    inspect: strings(&step["inspect"]),
                })
                .collect(),
            tags: strings(&case["tags"]),
            rules: case["rules"].as_str().unwrap_or_default().to_owned(),
            expect: case.get("expect").cloned().unwrap_or(Value::Null),
            expect_platform: case.get("expect_platform").cloned().unwrap_or(Value::Null),
        })
        .collect();
    (table, vectors)
}

/// SV-60: the body of every glyph definition becomes `{outline}`.
fn collapse_glyphs(text: &str) -> String {
    const OPEN: &str = "<g id=\"glyph-";
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(OPEN) {
        let Some(head_end) = rest[start..].find(">\n").map(|end| start + end + 1) else {
            break;
        };
        let Some(close) = rest[head_end..].find("</g>\n").map(|end| head_end + end) else {
            break;
        };
        out.push_str(&rest[..head_end]);
        out.push_str("{outline}</g>\n");
        rest = &rest[close + "</g>\n".len()..];
    }
    out.push_str(rest);
    out
}

/// SV-61: an empty image and the mask that uses it are dropped when no
/// element refers to the mask any more.
fn drop_unused_masks(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut lines = text.split_inclusive('\n').peekable();
    let mut pending: Vec<&str> = Vec::new();
    while let Some(line) = lines.next() {
        let image = line.starts_with("<image id=\"source-")
            && line.ends_with("\" x=\"0\" y=\"0\" width=\"0\" height=\"0\"/>\n");
        if !image {
            out.push_str(line);
            continue;
        }
        pending.clear();
        pending.push(line);
        for _ in 0..3 {
            if let Some(next) = lines.next() {
                pending.push(next);
            }
        }
        let mask = pending
            .get(1)
            .and_then(|line| line.strip_prefix("<mask id=\""))
            .and_then(|line| line.strip_suffix("\">\n"));
        // The mask must use the image it follows.
        let source = line
            .strip_prefix("<image id=\"")
            .and_then(|rest| rest.split_once('"'))
            .map(|(id, _)| id);
        let shaped = pending.len() == 4
            && source.is_some_and(|id| pending[2] == format!("<use xlink:href=\"#{id}\"/>\n"))
            && pending[3] == "</mask>\n";
        match mask {
            Some(id) if shaped && !text.contains(&format!("url(#{id})")) => {}
            _ => pending.iter().for_each(|line| out.push_str(line)),
        }
    }
    out
}

/// SV-62: `source-N` ids are renumbered from 0 in order of appearance.
fn renumber_sources(text: &str) -> String {
    const KEY: &str = "source-";
    let mut order: HashMap<String, usize> = HashMap::new();
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(index) = rest.find(KEY) {
        let after = &rest[index + KEY.len()..];
        let digits = after.bytes().take_while(u8::is_ascii_digit).count();
        out.push_str(&rest[..index + KEY.len()]);
        if digits > 0 {
            let next = order.len();
            let number = *order.entry(after[..digits].to_owned()).or_insert(next);
            out.push_str(&number.to_string());
        }
        rest = &after[digits..];
    }
    out.push_str(rest);
    out
}

fn normalize_svg(text: &str) -> String {
    renumber_sources(&drop_unused_masks(&collapse_glyphs(text)))
}

/// SV-63: every `BLOB_SIZE:<n>` counts the bytes of the document that
/// follows it, up to and including its closing `</svg>` line.
fn check_blob_sizes(data: &[u8]) {
    const KEY: &[u8] = b"BLOB_SIZE:";
    const END: &[u8] = b"</svg>\n";
    let find = |haystack: &[u8], needle: &[u8]| {
        haystack
            .windows(needle.len())
            .position(|window| window == needle)
    };
    let mut rest = data;
    while let Some(index) = find(rest, KEY) {
        let after = &rest[index + KEY.len()..];
        let digits = after.iter().take_while(|b| b.is_ascii_digit()).count();
        rest = &after[digits..];
        let Some(document) = rest.strip_prefix(b"\n") else {
            continue;
        };
        let size: usize = std::str::from_utf8(&after[..digits])
            .unwrap()
            .parse()
            .unwrap();
        let length = find(document, END).map(|end| end + END.len());
        assert_eq!(
            Some(size),
            length,
            "BLOB_SIZE:{size} does not match the document length"
        );
    }
}

/// `BLOB_SIZE:<digits>` becomes `BLOB_SIZE:*`.
fn blob_size(text: &str) -> String {
    const KEY: &str = "BLOB_SIZE:";
    let mut out = String::new();
    let mut rest = text;
    while let Some(index) = rest.find(KEY) {
        let after = &rest[index + KEY.len()..];
        let digits = after.bytes().take_while(u8::is_ascii_digit).count();
        out.push_str(&rest[..index + KEY.len()]);
        if digits > 0 {
            out.push('*');
        }
        rest = &after[digits..];
    }
    out.push_str(rest);
    out
}

fn normalize_bytes(data: &[u8], work: &Path) -> String {
    if data.starts_with(b"%PDF") {
        return "<PDF>".into();
    }
    if data.starts_with(b"%!PS") {
        return "<EPS>".into();
    }
    check_blob_sizes(data);
    let mut text: String = data.iter().map(|&b| char::from(b)).collect();
    if text.contains("<svg") {
        text = normalize_svg(&text);
    }
    text = blob_size(&text);
    let given = work.to_string_lossy().into_owned();
    let real = std::fs::canonicalize(work)
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|_| given.clone());
    let mut paths = vec![given, real];
    paths.sort_by_key(|path| std::cmp::Reverse(path.len()));
    paths.dedup();
    for path in &paths {
        text = text.replace(path.as_str(), "{CWD}");
    }
    text
}

fn inspect(path: &Path, work: &Path) -> String {
    if path.is_dir() {
        return "<dir>".into();
    }
    match std::fs::read(path) {
        Ok(bytes) if bytes.starts_with(b"\x89PNG") && bytes.len() >= 24 => {
            let width = u32::from_be_bytes(bytes[16..20].try_into().unwrap());
            let height = u32::from_be_bytes(bytes[20..24].try_into().unwrap());
            format!("<PNG {width}x{height}>")
        }
        Ok(bytes) => normalize_bytes(&bytes, work),
        Err(_) if !path.exists() => "<missing>".into(),
        Err(error) => panic!("read {}: {error}", path.display()),
    }
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).unwrap();
            let modified = entry.metadata().unwrap().modified().unwrap();
            set_modified(&target, modified);
        }
    }
}

fn set_modified(path: &Path, time: SystemTime) {
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(time)
        .unwrap();
}

fn run_vector(program: &Path, fixture: &Path, vector: &Vector) -> Value {
    let temp = tempfile::tempdir().unwrap();
    let work = temp.path().join("w");
    copy_tree(fixture, &work);
    let mut results = Vec::new();
    for step in &vector.steps {
        let mut command = Command::new(program);
        command
            .args(&step.args)
            .current_dir(&work)
            .stdin(std::process::Stdio::null());
        for key in [
            "RRDCACHED_ADDRESS",
            "LANG",
            "RRD_LOCKING",
            "RRD_DEFAULT_FONT",
        ] {
            command.env_remove(key);
        }
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("LC_") {
                command.env_remove(key);
            }
        }
        command.env("TZ", "UTC").env("LC_ALL", "C");
        for (key, value) in &vector.env {
            command.env(key, value);
        }
        let output = command.output().unwrap();
        let Some(code) = output.status.code() else {
            results.push(json!({"status": null, "crash": true}));
            break;
        };
        let mut result = Map::new();
        result.insert("status".into(), json!(code));
        result.insert(
            "stdout".into(),
            json!(normalize_bytes(&output.stdout, &work)),
        );
        result.insert(
            "stderr".into(),
            json!(normalize_bytes(&output.stderr, &work)),
        );
        if !step.inspect.is_empty() {
            let files: Map<String, Value> = step
                .inspect
                .iter()
                .map(|name| (name.clone(), json!(inspect(&work.join(name), &work))))
                .collect();
            result.insert("files".into(), Value::Object(files));
        }
        results.push(Value::Object(result));
    }
    Value::Array(results)
}

/// Builds the fixture as the capture script does: the directories, the XML
/// dumps, `restore` with the program under test, then the fixed file time.
fn setup(program: &Path, dir: &Path, table: &Value) {
    for name in strings(&table["dirs"]) {
        std::fs::create_dir_all(dir.join(name)).unwrap();
    }
    for (name, text) in table["files"].as_object().unwrap() {
        std::fs::write(dir.join(name), text.as_str().unwrap()).unwrap();
    }
    for command in table["fixture"].as_array().unwrap() {
        let output = Command::new(program)
            .args(strings(command))
            .current_dir(dir)
            .env("TZ", "UTC")
            .env("LC_ALL", "C")
            .env_remove("RRDCACHED_ADDRESS")
            .output()
            .unwrap();
        assert!(output.status.success(), "fixture {command}: {output:?}");
    }
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() {
            set_modified(
                &path,
                SystemTime::UNIX_EPOCH + Duration::from_secs(FILE_TIME_SECS),
            );
        }
    }
}

/// Status, standard error and the image signature of each step.
fn signature(result: &Value) -> Value {
    let steps = result.as_array().unwrap().iter().map(|step| {
        let stdout = step["stdout"].as_str().unwrap_or_default();
        json!({
            "status": step["status"],
            "stderr": step["stderr"],
            "stdout": stdout.lines().next().unwrap_or_default(),
        })
    });
    Value::Array(steps.collect())
}

fn compare(vector: &Vector, frozen: &Value, got: &Value) -> Result<(), String> {
    let same = if vector.sample() {
        signature(frozen) == signature(got)
    } else {
        frozen == got
    };
    if same {
        Ok(())
    } else {
        Err(format!("{}\n  expect {frozen}\n  got    {got}", vector.id))
    }
}

fn link_rondi(dir: &Path) -> PathBuf {
    let rondi = dir.join("bin").join("rrdtool");
    std::fs::create_dir(rondi.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_rondi"), &rondi).unwrap();
    rondi
}

/// The pinned oracle on `PATH`.
fn live_oracle() -> Option<PathBuf> {
    let pinned = Command::new("rrdtool")
        .arg("--version")
        .output()
        .is_ok_and(|output| String::from_utf8_lossy(&output.stdout).starts_with("RRDtool 1.11.0 "));
    if !pinned {
        oracle_skip!("graph_svg_vectors: pinned RRDtool 1.11.0 not found, live comparison skipped");
        return None;
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join("rrdtool"))
        .find(|candidate| candidate.is_file())
}

#[test]
fn svg_normalization() {
    let image = concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<svg>\n<defs>\n<g>\n",
        "<g id=\"glyph-0-0\">\n<path d=\"M 1 2 L 3 4 Z M 1 2 \"/>\n</g>\n",
        "<g id=\"glyph-0-1\">\n<rect x=\"0\" y=\"0\" width=\"0\" height=\"0\" mask=\"url(#mask-0)\"/>\n</g>\n",
        "<g id=\"glyph-0-2\">\n</g>\n</g>\n",
        "<image id=\"source-14\" x=\"0\" y=\"0\" width=\"0\" height=\"0\"/>\n",
        "<mask id=\"mask-0\">\n<use xlink:href=\"#source-14\"/>\n</mask>\n",
        "<image id=\"source-9\" x=\"0\" y=\"0\" width=\"0\" height=\"0\"/>\n",
        "<mask id=\"mask-1\">\n<use xlink:href=\"#source-9\"/>\n</mask>\n</defs>\n",
        "<rect mask=\"url(#mask-1)\"/>\n</svg>\n",
    );
    let data = format!("image = BLOB_SIZE:{}\n{image}", image.len());
    let expected = concat!(
        "image = BLOB_SIZE:*\n",
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<svg>\n<defs>\n<g>\n",
        "<g id=\"glyph-0-0\">{outline}</g>\n",
        "<g id=\"glyph-0-1\">{outline}</g>\n",
        "<g id=\"glyph-0-2\">{outline}</g>\n</g>\n",
        "<image id=\"source-0\" x=\"0\" y=\"0\" width=\"0\" height=\"0\"/>\n",
        "<mask id=\"mask-1\">\n<use xlink:href=\"#source-0\"/>\n</mask>\n</defs>\n",
        "<rect mask=\"url(#mask-1)\"/>\n</svg>\n",
    );
    assert_eq!(
        normalize_bytes(data.as_bytes(), Path::new("/nonexistent-dir")),
        expected
    );
    assert_eq!(normalize_bytes(b"%PDF-1.7\n", Path::new("/x")), "<PDF>");
    // A mask whose `<use>` names another image is kept.
    let crossed = concat!(
        "<image id=\"source-1\" x=\"0\" y=\"0\" width=\"0\" height=\"0\"/>\n",
        "<mask id=\"mask-0\">\n<use xlink:href=\"#source-2\"/>\n</mask>\n",
    );
    assert_eq!(drop_unused_masks(crossed), crossed);
}

#[test]
#[should_panic(expected = "does not match the document length")]
fn svg_blob_size_is_checked() {
    let data = b"image = BLOB_SIZE:5\n<svg>\n</svg>\n";
    normalize_bytes(data, Path::new("/nonexistent-dir"));
}

/// The table pins every rule group of the specification.
#[test]
fn svg_vectors_cover_the_specification() {
    let (table, vectors) = load();
    assert!(vectors.len() >= 140, "only {} vectors", vectors.len());
    assert!(
        table["oracle"]
            .as_str()
            .unwrap()
            .starts_with("RRDtool 1.11.0"),
        "the table must come from RRDtool 1.11.0"
    );
    let mut ids = std::collections::BTreeSet::new();
    for vector in &vectors {
        assert!(ids.insert(&vector.id), "duplicate id {}", vector.id);
        assert!(!vector.rules.is_empty(), "{}: no rule", vector.id);
        assert!(vector.expect.is_array(), "{}: no expectation", vector.id);
    }
    let rules: std::collections::BTreeSet<&str> = vectors
        .iter()
        .flat_map(|vector| vector.rules.split(' '))
        .collect();
    for rule in [
        "SV-1", "SV-2", "SV-3", "SV-11", "SV-13", "SV-14", "SV-15", "SV-20", "SV-21", "SV-22",
        "SV-23", "SV-24", "SV-25", "SV-26", "SV-30", "SV-31", "SV-32", "SV-33", "SV-34", "SV-35",
        "SV-36", "SV-40", "SV-41", "SV-42", "SV-70", "SV-71", "SV-72", "SV-73", "SV-74", "SV-90",
        "SV-92", "SV-27", "SV-103", "SV-105", "SV-106", "SV-107", "SV-108", "SV-109", "SV-110",
        "SV-111", "SV-112", "SV-113", "SV-114", "SV-115", "SV-116",
    ] {
        assert!(rules.contains(rule), "no vector pins {rule}");
    }
    for platform in ["macos", "linux-x86_64"] {
        assert!(
            vectors
                .iter()
                .any(|vector| vector.expect_platform.get(platform).is_some()),
            "no {platform} expectations recorded"
        );
    }
}

#[test]
fn rondi_matches_svg_vectors() {
    let (table, vectors) = load();
    let temp = tempfile::tempdir().unwrap();
    let rondi = link_rondi(temp.path());
    let fixture = temp.path().join("fixture");
    setup(&rondi, &fixture, &table);
    let mut failures = Vec::new();
    let dump = std::env::var_os("RONDI_SVG_DUMP").map(PathBuf::from);
    for vector in &vectors {
        let got = run_vector(&rondi, &fixture, vector);
        if vector.sample() {
            // RD-006: PDF and EPS are refused before any output.
            let refused = got.as_array().unwrap().iter().any(|step| {
                step["status"] == json!(1)
                    && step["stderr"]
                        .as_str()
                        .unwrap_or_default()
                        .contains(REFUSED)
            });
            if !refused {
                failures.push(format!(
                    "{}: PDF or EPS is no longer refused\n  got {got}",
                    vector.id
                ));
            }
            continue;
        }
        let Some(frozen) = vector.frozen() else {
            continue;
        };
        if let Some(dir) = &dump {
            std::fs::create_dir_all(dir).unwrap();
            for (name, value) in [("expect", frozen), ("got", &got)] {
                let text = serde_json::to_string_pretty(value).unwrap();
                std::fs::write(dir.join(format!("{}.{name}.json", vector.id)), text).unwrap();
            }
        }
        match (compare(vector, frozen, &got), pending_here(&vector.id)) {
            (Ok(()), Some(_)) => failures.push(format!(
                "{}: matches now; remove it from PENDING",
                vector.id
            )),
            (Err(problem), None) => failures.push(problem),
            _ => {}
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} SVG vectors failed ({} pending on this host):\n{}",
        failures.len(),
        vectors.len(),
        vectors
            .iter()
            .filter(|vector| pending_here(&vector.id).is_some())
            .count(),
        failures.join("\n")
    );
}

/// Every pending vector exists, once, for known hosts, and says why.
#[test]
fn pending_svg_vectors_are_listed_with_reasons() {
    let (_, vectors) = load();
    let mut seen = std::collections::BTreeSet::new();
    for (id, hosts, reason) in PENDING {
        assert!(seen.insert(id), "{id} is listed twice");
        assert!(!reason.is_empty(), "{id} has no reason");
        assert!(
            !hosts.is_empty() && hosts.iter().all(|host| ALL.contains(host)),
            "{id}: unknown hosts {hosts:?}"
        );
        let vector = vectors.iter().find(|vector| vector.id == *id);
        assert!(
            vector.is_some_and(|vector| !vector.sample()),
            "{id} is not an SVG vector"
        );
    }
}

/// The live oracle reproduces the frozen table on the host it was recorded
/// on, which checks the normalization and the per-platform expectations.
#[test]
fn rrdtool_reproduces_svg_vectors() {
    let Some(oracle) = live_oracle() else {
        return;
    };
    let (table, vectors) = load();
    let temp = tempfile::tempdir().unwrap();
    let fixture = temp.path().join("fixture");
    setup(&oracle, &fixture, &table);
    let failures: Vec<String> = vectors
        .iter()
        .filter_map(|vector| {
            let frozen = vector.frozen()?;
            let got = run_vector(&oracle, &fixture, vector);
            compare(vector, frozen, &got).err()
        })
        .collect();
    assert!(
        failures.is_empty(),
        "{} of {} SVG vectors differ from the live oracle:\n{}",
        failures.len(),
        vectors.len(),
        failures.join("\n")
    );
}
