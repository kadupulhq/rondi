#![cfg(unix)]
//! Keeps the manual pages in `man/` in step with the options the executable
//! accepts: every accepted option is documented, every documented option is
//! accepted, and an option is shown with a value exactly when it needs one.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::{Command, Output, Stdio};

const RRDTOOL_PAGE: &str = include_str!("../../../man/rondi-rrdtool.1");
const RRDCACHED_PAGE: &str = include_str!("../../../man/rondi-rrdcached.1");
const RONDI_PAGE: &str = include_str!("../../../man/rondi.1");

/// Every `rrdtool` command that takes options, with the page section that
/// lists them and the arguments a probe passes before the option. The output
/// paths do not exist, so no probe writes a file.
const COMMANDS: &[(&str, &str, &str)] = &[
    ("create", "create", "/nonexistent/f"),
    ("update", "update", "/nonexistent/f"),
    ("updatev", "updatev", "/nonexistent/f"),
    ("fetch", "fetch", "/nonexistent/f AVERAGE"),
    ("info", "info", "/nonexistent/f"),
    ("first", "first", "/nonexistent/f"),
    ("last", "last", "/nonexistent/f"),
    ("lastupdate", "lastupdate", "/nonexistent/f"),
    ("restore", "restore", "/nonexistent/f /nonexistent/g"),
    // `tune` opens its file before it reads options.
    ("tune", "tune", "t.rrd"),
    ("list", "list", "/nonexistent/f"),
    ("flushcached", "flushcached", "/nonexistent/f"),
    ("xport", "xport", ""),
    ("graph", "graph", "/nonexistent/f"),
    ("graphv", "graph", "/nonexistent/f"),
];

/// Option name without dashes, and whether a value follows it.
type Options = BTreeMap<String, bool>;

/// The options on the `.It Fl` lines of `page`, keyed by `.Ss` section.
/// `.It Fl b , Fl -start Ar time` lists `b` and `start`, both with a value.
fn documented(page: &str) -> BTreeMap<String, Options> {
    let mut sections = BTreeMap::<String, Options>::new();
    let mut section = String::new();
    for line in page.lines() {
        if let Some(name) = line
            .strip_prefix(".Ss ")
            .or_else(|| line.strip_prefix(".Sh "))
        {
            section = name.to_owned();
        } else if let Some(item) = line.strip_prefix(".It Fl ") {
            let words = item.split_whitespace().collect::<Vec<_>>();
            let has_value = words.iter().any(|word| matches!(*word, "Ar" | "Cm"));
            for name in item.split(" , Fl ") {
                let name = name.split_whitespace().next().unwrap();
                sections
                    .entry(section.clone())
                    .or_default()
                    .insert(name.trim_start_matches('-').to_owned(), has_value);
            }
        }
    }
    sections
}

fn alias(dir: &Path, name: &str) -> Command {
    let link = dir.join(name);
    if !link.exists() {
        symlink(env!("CARGO_BIN_EXE_rondi"), &link).unwrap();
    }
    let mut command = Command::new(link);
    command
        .current_dir(dir)
        .env("LC_ALL", "C")
        .env_remove("RRDCACHED_ADDRESS")
        .stdin(Stdio::null());
    command
}

fn text(output: Output) -> String {
    String::from_utf8(output.stdout).unwrap() + &String::from_utf8(output.stderr).unwrap()
}

/// Long names worth probing: every quoted lower-case word in the sources that
/// declare options, so an option added there is probed without a change here.
fn long_candidates() -> BTreeSet<String> {
    [
        include_str!("../src/main.rs"),
        include_str!("../src/graph_args.rs"),
        include_str!("../src/frontend/mod.rs"),
        include_str!("../src/frontend/options.rs"),
    ]
    .iter()
    .flat_map(|source| source.split('"'))
    .filter(|word| {
        word.len() > 1
            && word.starts_with(|c: char| c.is_ascii_lowercase())
            && word
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    })
    .map(str::to_owned)
    .collect()
}

/// The options `command` accepts, found by passing each candidate as the last
/// word: an unknown one is `invalid option`, and one that needs a value says
/// so.
fn accepted(dir: &Path, command: &str, arguments: &str, candidates: &BTreeSet<String>) -> Options {
    let mut child = alias(dir, "rrdtool")
        .arg("-")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let script = candidates
        .iter()
        .map(|name| {
            let dashes = if name.len() == 1 { "-" } else { "--" };
            format!("{command} {arguments} {dashes}{name}\n")
        })
        .collect::<String>();
    let writer = std::thread::spawn(move || stdin.write_all(script.as_bytes()).unwrap());
    let replies = text(child.wait_with_output().unwrap());
    writer.join().unwrap();

    let replies = replies.lines().collect::<BTreeSet<_>>();
    // RRDtool cuts these messages at 47 bytes.
    let says = |problem: &str, name: &str| {
        let message = format!("{problem} -- '{name}'");
        let end = message.len().min(47);
        replies.contains(format!("ERROR: {}", &message[..end]).as_str())
    };
    assert!(
        says("invalid option", "no-such-option"),
        "{command} did not reject an unknown option: {replies:?}"
    );
    candidates
        .iter()
        .filter(|name| !says("invalid option", name))
        .map(|name| {
            let needs_value =
                says("option requires an argument", name) || says("option requires argument", name);
            (name.clone(), needs_value)
        })
        .collect()
}

/// `dump` answers every option error with its usage text, so a candidate is
/// accepted when the command gets past its options, without or with a value.
fn accepted_by_dump(dir: &Path, candidates: &BTreeSet<String>) -> Options {
    let opens = |arguments: &[&str]| {
        let reply = text(
            alias(dir, "rrdtool")
                .arg("dump")
                .args(arguments)
                .arg("/nonexistent/f")
                .output()
                .unwrap(),
        );
        !reply.starts_with("ERROR: usage rrdtool dump")
    };
    candidates
        .iter()
        .filter_map(|name| {
            let dashes = if name.len() == 1 { "-" } else { "--" };
            let option = format!("{dashes}{name}");
            let value = match name.as_str() {
                "h" | "header" => "none",
                _ => "unix:/nonexistent/s",
            };
            if opens(&[&option]) {
                Some((name.clone(), false))
            } else {
                opens(&[&option, value]).then(|| (name.clone(), true))
            }
        })
        .collect()
}

#[test]
fn rrdtool_page_lists_the_options_each_command_accepts() {
    let dir = tempfile::tempdir().unwrap();
    let created = alias(dir.path(), "rrdtool")
        .args(["create", "t.rrd", "DS:x:GAUGE:600:U:U"])
        .arg("RRA:AVERAGE:0.5:1:10")
        .status()
        .unwrap();
    assert!(created.success());

    let pages = documented(RRDTOOL_PAGE);
    let mut candidates = long_candidates();
    candidates.extend(pages.values().flat_map(|options| options.keys().cloned()));
    candidates.extend(('a'..='z').chain('A'..='Z').map(String::from));
    candidates.insert("no-such-option".to_owned());

    for (command, section, arguments) in COMMANDS {
        let mut options = accepted(dir.path(), command, arguments, &candidates);
        if *command == "tune" {
            // Every `tune` option takes a value, and a missing one is
            // reported in other words than elsewhere.
            options
                .values_mut()
                .for_each(|needs_value| *needs_value = true);
        }
        assert_eq!(pages[*section], options, "{command}: page (left), program");
    }
    let options = accepted_by_dump(dir.path(), &candidates);
    assert_eq!(pages["dump"], options, "dump: page (left), program");

    let sections = COMMANDS
        .iter()
        .map(|(_, section, _)| *section)
        .chain(["dump"]);
    assert_eq!(
        pages.keys().map(String::as_str).collect::<BTreeSet<_>>(),
        sections.collect::<BTreeSet<_>>(),
        "sections that list options"
    );
}

/// `-x` and `--name` words at the start of the lines of a `--help` text, with
/// whether a `<VALUE>` follows.
fn help_options(help: &str) -> Options {
    help.lines()
        .map(str::trim_start)
        .filter(|line| line.starts_with('-'))
        .flat_map(|line| {
            let spelling = line.split("  ").next().unwrap();
            let has_value = spelling.contains('<');
            spelling
                .split([',', ' '])
                .filter(|word| word.starts_with('-'))
                .map(move |word| (word.trim_start_matches('-').to_owned(), has_value))
                .collect::<Vec<_>>()
        })
        .collect()
}

#[test]
fn rrdcached_page_lists_the_options_in_its_help() {
    let dir = tempfile::tempdir().unwrap();
    let help = text(alias(dir.path(), "rrdcached").arg("-h").output().unwrap());
    let mut page = documented(RRDCACHED_PAGE)
        .into_values()
        .flatten()
        .collect::<Options>();
    page.remove("help");
    let mut program = help_options(&help);
    program.entry("h".to_owned()).or_insert(false);
    assert_eq!(page, program, "page (left), program:\n{help}");
}

#[test]
fn rondi_page_lists_the_options_in_its_help() {
    let dir = tempfile::tempdir().unwrap();
    let help = |arguments: &[&str]| {
        help_options(&text(
            alias(dir.path(), "rondi").args(arguments).output().unwrap(),
        ))
    };
    let pages = documented(RONDI_PAGE);
    let global = &pages["Global options"];
    assert_eq!(*global, help(&["--help"]), "rondi: page (left), program");
    for command in ["create", "update", "fetch", "health", "server"] {
        let mut own = help(&[command, "--help"]);
        own.retain(|name, _| !global.contains_key(name));
        let page = pages.get(command).cloned().unwrap_or_default();
        assert_eq!(page, own, "rondi {command}: page (left), program");
    }
}
