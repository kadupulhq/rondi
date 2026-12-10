/// C library conversions RRDtool's command parsers call, either through
/// libc itself or as Rust implementations that match RRDtool 1.11.0.
mod cparse;
/// The data export documents of `xport` and `graph --imgformat`, written
/// from docs/compatibility/graph.md.
mod export_document;
/// Fetch row values in RRDtool's printf spelling, without the C library.
mod fetch_format;
/// The `rrdtool` front end: command selection, option scanning, error
/// reporting, pipe mode and the single-command programs.
mod frontend;
/// The command lines of `graph`, `graphv` and `xport`, written from
/// docs/compatibility/graph.md. Options that only change pixels are
/// checked and then left unused.
mod graph_args;
/// The rrdcached reads of `graph`, `graphv` and `xport`, written from
/// docs/compatibility/graph.md.
mod graph_daemon;
/// Glyph outlines of SVG text, from the host's default face or the
/// built-in bitmap face.
mod graph_glyphs;
/// The automatic grid of time graphs, from docs/compatibility/graph-svg.md.
mod graph_grid;
/// What `graph` and `graphv` print once a graph is done, written from
/// docs/compatibility/graph.md.
mod graph_report;
/// The drawing of an SVG graph, built from the shared layout.
mod graph_scene;
/// The SVG writer, from docs/compatibility/graph-svg.md.
mod graph_svg;
/// Pure-Rust message localization for the CLI front ends.
mod i18n;
/// Text of graph PRINT and GPRINT items, written from
/// docs/compatibility/format-strings.md.
mod print_format;
/// The `rrdcached` personality: reads the daemon's options and starts it.
mod rrdcached;

use export_document::{ExportStyle, prepare_export};
use frontend::{OptionScanner, OptionSpec, RawMessage, system_error_text};
use graph_report::GraphReport;
use print_format::{PrintOutcome, printf_double as c_printf_double};

use clap::{CommandFactory, FromArgMatches, Parser, Subcommand};
use rondi::ArgText;
use rondi::time::{
    UpdateTimestamp, parse_time_spec, parse_update_timestamp, resolve_start_end, resolve_window,
};
use rondi::{
    DEFAULT_IDEMPOTENCY_WINDOW, DEFAULT_MAX_ROWS, DatabaseConfig, RrdDumpHeader, RrdResizeAction,
    Store, StoreOptions, Update, fetch_rrd_rows, first_rrd_time, parse_rrd_scaled_duration,
    resize_rrd_file, update_rrd_text,
};
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};

#[derive(Parser)]
#[command(name = "rondi", version, about = "Round-robin time-series storage")]
struct Args {
    /// UI language locale (e.g. en, de, ja, zh-CN, ar).
    #[arg(long, global = true, value_name = "LOCALE")]
    lang: Option<String>,
    /// Use the server's Unix socket instead of local storage.
    #[arg(long, global = true)]
    socket: Option<PathBuf>,
    /// Local storage root.
    #[arg(long, global = true, default_value = "./data")]
    root: PathBuf,
    /// Largest archive row count accepted by create and import.
    #[arg(long, global = true, default_value_t = DEFAULT_MAX_ROWS)]
    max_rows: usize,
    /// Seconds a server update's request ID stays available for retries.
    #[arg(long, global = true, default_value_t = DEFAULT_IDEMPOTENCY_WINDOW.as_secs())]
    idempotency_window: u64,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Start the local server using this same executable.
    Server {
        #[arg(long, default_value = "./run/rondi.sock")]
        listen: PathBuf,
        #[arg(long, default_value_t = 256)]
        queue_capacity: usize,
    },
    /// Create a new native .rondi time-series database.
    Create {
        name: String,
        #[arg(long)]
        step: u64,
        #[arg(long)]
        heartbeat: u64,
        #[arg(long)]
        rows: usize,
        #[arg(long)]
        start: i64,
    },
    /// Write a timestamped sample to a native .rondi database.
    Update {
        name: String,
        timestamp: i64,
        value: String,
    },
    /// Fetch stored points from a native .rondi database as JSON.
    Fetch { name: String },
    /// Print storage health status as JSON.
    Health,
}

fn extract_lang_flag(args: &[String]) -> Option<String> {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--" {
            break;
        }
        if arg == "--lang" {
            return iter.next().cloned();
        }
        if let Some(value) = arg.strip_prefix("--lang=") {
            return Some(value.to_owned());
        }
    }
    None
}

fn localized_rondi_command(locale: rondi::Locale) -> clap::Command {
    let cat = i18n::catalog(locale);
    let mut cmd = Args::command()
        .about(cat.native_about)
        .mut_arg("lang", |arg| arg.help(cat.native_arg_lang))
        .mut_arg("socket", |arg| arg.help(cat.native_arg_socket))
        .mut_arg("root", |arg| arg.help(cat.native_arg_root))
        .mut_arg("max_rows", |arg| arg.help(cat.native_arg_max_rows))
        .mut_arg("idempotency_window", |arg| {
            arg.help(cat.native_arg_idempotency_window)
        });
    cmd = cmd
        .mut_subcommand("server", |sub| {
            sub.about(cat.native_cmd_server)
                .mut_arg("listen", |arg| arg.help(cat.native_cmd_server_listen))
                .mut_arg("queue_capacity", |arg| {
                    arg.help(cat.native_cmd_server_queue_capacity)
                })
        })
        .mut_subcommand("create", |sub| {
            sub.about(cat.native_cmd_create)
                .mut_arg("name", |arg| arg.help(cat.native_cmd_create_name))
                .mut_arg("step", |arg| arg.help(cat.native_cmd_create_step))
                .mut_arg("heartbeat", |arg| arg.help(cat.native_cmd_create_heartbeat))
                .mut_arg("rows", |arg| arg.help(cat.native_cmd_create_rows))
                .mut_arg("start", |arg| arg.help(cat.native_cmd_create_start))
        })
        .mut_subcommand("update", |sub| {
            sub.about(cat.native_cmd_update)
                .mut_arg("name", |arg| arg.help(cat.native_cmd_update_name))
                .mut_arg("timestamp", |arg| arg.help(cat.native_cmd_update_timestamp))
                .mut_arg("value", |arg| arg.help(cat.native_cmd_update_value))
        })
        .mut_subcommand("fetch", |sub| {
            sub.about(cat.native_cmd_fetch)
                .mut_arg("name", |arg| arg.help(cat.native_cmd_fetch_name))
        })
        .mut_subcommand("health", |sub| sub.about(cat.native_cmd_health));
    cmd
}

fn parse_native_args() -> (Args, rondi::Locale) {
    let raw_args = lossy_args(1);
    let env_locale = i18n::messages_locale();
    let locale = match extract_lang_flag(&raw_args) {
        Some(raw) => match rondi::Locale::parse(&raw) {
            Some(locale) => locale,
            None => {
                let cat = i18n::catalog(env_locale);
                let msg = i18n::fmt2(
                    cat.native_err_invalid_lang,
                    &raw,
                    &i18n::supported_locale_codes(),
                );
                eprintln!("error: {msg}");
                std::process::exit(2);
            }
        },
        None => env_locale,
    };
    let matches = localized_rondi_command(locale).get_matches();
    let args = Args::from_arg_matches(&matches).unwrap_or_else(|error| error.exit());
    (args, locale)
}

fn invoked_name() -> String {
    std::env::args_os()
        .next()
        .and_then(|value| {
            PathBuf::from(value)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .unwrap_or_default()
}

/// argv after `skip` entries, with invalid UTF-8 replaced by U+FFFD like the
/// rrdtool path does, so a path option cannot panic `std::env::args`.
fn lossy_args(skip: usize) -> Vec<String> {
    std::env::args_os()
        .skip(skip)
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    if invoked_name() == "rrdcached" {
        // rrdcached binds its sockets and drops privileges before any runtime
        // thread exists, so it starts its own runtime afterwards.
        return rrdcached::rrdcached_mode(&lossy_args(1));
    }
    let native = !matches!(
        invoked_name().as_str(),
        "rrdtool" | "rrdupdate" | "rrdcreate" | "rrdinfo" | "rrdtool-proxy" | "rrdproxy"
    );
    let parsed_native = native.then(parse_native_args);
    let (args, native_locale) = match parsed_native {
        Some((args, locale)) => (Some(args), locale),
        None => (None, rondi::Locale::En),
    };
    let prepared = match args.as_ref() {
        Some(args) if args.socket.is_none() => match &args.command {
            Command::Server {
                listen,
                queue_capacity,
            } => Some(rondi_server::prepare_server(rondi_server::ServerConfig {
                root: args.root.clone(),
                socket: listen.clone(),
                queue_capacity: *queue_capacity,
                store: StoreOptions {
                    max_rows: args.max_rows,
                    idempotency_window: std::time::Duration::from_secs(args.idempotency_window),
                },
            })?),
            _ => None,
        },
        _ => None,
    };
    async_main(args, native_locale, prepared)
}

#[tokio::main]
async fn async_main(
    parsed: Option<Args>,
    native_locale: rondi::Locale,
    prepared: Option<rondi_server::PreparedServer>,
) -> Result<(), Box<dyn std::error::Error>> {
    let invoked_as = invoked_name();
    if invoked_as == "rrdtool" {
        initialize_rrdtool_locale();
        // RRDtool passes argv bytes through. `graph`, `graphv` and `xport`
        // keep them (`rondi::ArgText`); the other commands read them as
        // U+FFFD instead of panicking.
        let status = frontend::run_rrdtool(&std::env::args_os().collect::<Vec<_>>());
        let _ = std::io::stdout().flush();
        std::process::exit(status);
    }
    if let Some(alias) = frontend::Alias::from_program(&invoked_as) {
        let args = std::env::args_os()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        let status = frontend::run_alias(alias, &args);
        let _ = std::io::stdout().flush();
        std::process::exit(status);
    }
    if invoked_as == "rrdtool-proxy" || invoked_as == "rrdproxy" {
        return rrdproxy_mode(&lossy_args(1));
    }
    if let Some(prepared) = prepared {
        return rondi_server::run(prepared).await;
    }
    let (args, locale) = match parsed {
        Some(args) => (args, native_locale),
        None => parse_native_args(),
    };
    if let Some(socket) = args.socket {
        return server_mode(socket, args.command, locale).await;
    }
    let options = StoreOptions {
        max_rows: args.max_rows,
        idempotency_window: std::time::Duration::from_secs(args.idempotency_window),
    };
    let store = Store::open_with(&args.root, options)?;
    let cat = i18n::catalog(locale);
    match args.command {
        Command::Server { .. } => {
            return Err(cat.native_err_server_not_prepared.into());
        }
        Command::Create {
            name,
            step,
            heartbeat,
            rows,
            start,
        } => store.create(
            &name,
            DatabaseConfig {
                step,
                heartbeat,
                rows,
                start,
            },
        )?,
        Command::Update {
            name,
            timestamp,
            value,
        } => store.update(
            &name,
            Update {
                timestamp,
                value: parse_value(&value)?,
            },
        )?,
        Command::Fetch { name } => {
            println!("{}", serde_json::to_string_pretty(&store.fetch(&name)?)?)
        }
        Command::Health => println!(
            "{{\"status\":\"ok\",\"format_version\":{}}}",
            rondi::FORMAT_VERSION
        ),
    }
    Ok(())
}

#[cfg(unix)]
fn initialize_rrdtool_locale() {
    // The upstream rrdtool executable calls setlocale(LC_ALL, "") before
    // command dispatch so graph time and calendar operators use the active
    // environment locale. If one category names an uninstalled OS locale,
    // fall back to loading each installed category individually so numeric
    // and ctype behavior still follow installed host locales while pure-Rust
    // LC_TIME handles uninstalled time locales.
    unsafe {
        if libc::setlocale(libc::LC_ALL, c"".as_ptr()).is_null() {
            for category in [
                libc::LC_CTYPE,
                libc::LC_NUMERIC,
                libc::LC_TIME,
                libc::LC_COLLATE,
                libc::LC_MONETARY,
            ] {
                libc::setlocale(category, c"".as_ptr());
            }
        }
    }
}

#[cfg(not(unix))]
fn initialize_rrdtool_locale() {}

fn rrdproxy_mode(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let version = format!(
        "RRDtool Proxy Server v1.2.17, Copyright (C) 2004-{} The Cacti Group\r\n",
        current_local_year()
    );
    let help = format!(
        "{version}\r\nUsage: rrdtool-proxy.php [-w|--wizard] [-v|--version] [-h|--help] [-f|--force] [-s|--systemd]\r\n\r\nOptional:\r\n    -v --version   - Display the version of RRDtool Proxy Server\r\n    -h --help      - Display this help\r\n    -w --wizard    - Start Configuration Wizard\r\n    -f --force     - Allow multiple proxy instances running on a single server\r\n    -s --systemd   - Adjust output messages for systemd\r\n\r\n"
    );
    if args.is_empty() {
        return Err(
            "Cacti RRDProxy daemon and encrypted client protocol are not implemented".into(),
        );
    }
    for arg in args {
        match arg.as_str() {
            "-v" | "--version" => {
                print!("{version}");
                return Ok(());
            }
            "-h" | "--help" => {
                print!("{help}");
                return Ok(());
            }
            "-w" | "--wizard" | "-f" | "--force" | "-s" | "--systemd" => {}
            parameter => {
                print!("ERROR: Invalid Parameter {parameter}\r\n\r\n{help}");
                return Ok(());
            }
        }
    }
    Err("Cacti RRDProxy daemon and encrypted client protocol are not implemented".into())
}

fn current_local_year() -> i32 {
    // The compatibility banner follows PHP's date('Y') at invocation time.
    // SAFETY: `time` is called with a null pointer to request the current time;
    // `localtime_r` writes into the initialized `tm` value and returns null only
    // on conversion failure.
    unsafe {
        let timestamp = libc::time(std::ptr::null_mut());
        let mut local = std::mem::zeroed::<libc::tm>();
        if libc::localtime_r(&timestamp, &mut local).is_null() {
            2026
        } else {
            local.tm_year + 1900
        }
    }
}

fn print_rrdtool_help(topic: &str) {
    let locale = i18n::messages_locale();
    if let Some(page) = i18n::rrdtool_help(topic, locale) {
        print!("{page}");
    }
}

fn rrdtool_create(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    if args.len() == 1 {
        print_rrdtool_help("create");
        return Ok(());
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs() as i64;
    let (mut request, mut positional) = parse_create_options(args, now)?;
    if positional.is_empty() {
        return Err("need name of an rrd file to create".into());
    }
    let filename = positional.remove(0);
    // Compatibility: a daemon that cannot be reached is ignored and the
    // file is created here (create.md CR-73).
    // Provenance: black-box compatibility test.
    if let Some(address) = daemon_address(request.daemon_address.take())
        && let DaemonReply::Answered(()) = daemon_reply(create_through_daemon(
            &address,
            &filename,
            &request,
            &positional,
        ))?
    {
        return Ok(());
    }
    let options = rondi::CreateOptions {
        step: request.step_was_set.then_some(request.step),
        start: request.start_was_set.then_some(request.start),
        no_overwrite: request.no_overwrite,
        template: request.template_file.as_deref(),
        sources: &request.source_files,
    };
    rondi::create_rrd(&filename, &options, &positional)?;
    Ok(())
}

/// Sends `create` to the daemon, which checks the definitions itself.
// Compatibility: `-b` goes only with a given start, `-s` carries the given
// step or 0 for the daemon's default, sources and the template are sent as
// written and the other words follow unchanged (create.md CR-72).
// Provenance: black-box compatibility test.
fn create_through_daemon(
    address: &str,
    filename: &str,
    request: &CreateRequest,
    definitions: &[String],
) -> Result<(), Box<dyn std::error::Error>> {
    let mut fields = vec!["create".to_owned(), filename.to_owned()];
    if request.start_was_set {
        fields.extend(["-b".to_owned(), request.start.to_string()]);
    }
    let step = if request.step_was_set {
        request.step
    } else {
        0
    };
    fields.extend(["-s".to_owned(), step.to_string()]);
    if request.no_overwrite {
        fields.push("-O".to_owned());
    }
    for source in &request.source_files {
        fields.extend(["-r".to_owned(), source.clone()]);
    }
    if let Some(template) = &request.template_file {
        fields.extend(["-t".to_owned(), template.clone()]);
    }
    fields.extend_from_slice(definitions);
    let command = fields
        .iter()
        .map(|field| escape_rrdcached_field(field))
        .collect::<Vec<_>>()
        .join(" ");
    send_rrdcached_command(address, &command)?;
    Ok(())
}

struct CreateRequest {
    start: i64,
    step: u64,
    start_was_set: bool,
    step_was_set: bool,
    no_overwrite: bool,
    template_file: Option<String>,
    source_files: Vec<String>,
    daemon_address: Option<String>,
}

fn parse_create_options(
    args: &[String],
    now: i64,
) -> Result<(CreateRequest, Vec<String>), Box<dyn std::error::Error>> {
    let mut request = CreateRequest {
        start: now - 10,
        step: 300,
        start_was_set: false,
        step_was_set: false,
        no_overwrite: false,
        template_file: None,
        source_files: Vec::new(),
        daemon_address: None,
    };
    const LONGOPTS: &[OptionSpec<char>] = &[
        OptionSpec::value("start", Some('b'), 'b'),
        OptionSpec::value("step", Some('s'), 's'),
        OptionSpec::value("daemon", Some('d'), 'd'),
        OptionSpec::value("source", Some('r'), 'r'),
        OptionSpec::value("template", Some('t'), 't'),
        OptionSpec::flag("no-overwrite", Some('O'), 'O'),
    ];
    let mut options = OptionScanner::new(args.get(1..).unwrap_or_default(), LONGOPTS);
    for found in options.by_ref() {
        let found = found?;
        let value = found.text().to_owned();
        match found.key {
            'd' => request.daemon_address = Some(value),
            'b' => {
                request.start = parse_create_start(&value, now)?;
                request.start_was_set = true;
            }
            's' => {
                request.step = parse_scaled_duration_option(&value, "step size")?;
                request.step_was_set = true;
            }
            'O' => request.no_overwrite = true,
            'r' => {
                check_create_source_file(&value)?;
                request.source_files.push(value);
            }
            't' => {
                if request.template_file.is_some() {
                    return Err("template already set".into());
                }
                request.template_file = Some(value);
            }
            _ => {}
        }
    }
    Ok((request, options.into_operands()))
}

fn parse_create_start(value: &str, now: i64) -> Result<i64, Box<dyn std::error::Error>> {
    let start = parse_time_spec(value, now)
        .map_err(|error| format!("start time: {error}"))?
        .absolute()
        .ok_or("specifying time relative to the 'start' or 'end' makes no sense here")?;
    if start < 315_360_000 {
        return Err("the first entry to the RRD should be after 1980".into());
    }
    Ok(start)
}

fn check_create_source_file(value: &str) -> Result<(), Box<dyn std::error::Error>> {
    match std::fs::metadata(value) {
        Err(error) => {
            let errno = error.raw_os_error().unwrap_or(libc::EIO);
            Err(format!(
                "error checking for source RRD {value}: {}",
                system_error_text(errno)
            )
            .into())
        }
        Ok(metadata) if !metadata.is_file() => Err(format!("Not a regular file: {value}").into()),
        Ok(_) => Ok(()),
    }
}

fn rrdtool_fetch(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    if args.len() == 1 {
        print_rrdtool_help("fetch");
        return Ok(());
    }
    const LONGOPTS: &[OptionSpec<char>] = &[
        OptionSpec::value("resolution", Some('r'), 'r'),
        OptionSpec::value("start", Some('s'), 's'),
        OptionSpec::value("end", Some('e'), 'e'),
        OptionSpec::flag("align-start", Some('a'), 'a'),
        OptionSpec::value("daemon", Some('d'), 'd'),
    ];
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs() as i64;
    let mut start_tv = parse_time_spec("end-24h", now)?;
    let mut end_tv = parse_time_spec("now", now)?;
    let mut resolution = 1_u64;
    let mut align_start = false;
    let mut daemon = None::<String>;
    let mut options = OptionScanner::new(args.get(1..).unwrap_or_default(), LONGOPTS);
    for found in options.by_ref() {
        let found = found?;
        match found.key {
            's' => {
                start_tv = parse_time_spec(found.text(), now)
                    .map_err(|error| format!("start time: {error}"))?;
            }
            'e' => {
                end_tv = parse_time_spec(found.text(), now)
                    .map_err(|error| format!("end time: {error}"))?;
            }
            'a' => align_start = true,
            'r' => resolution = parse_rrd_resolution(found.text())?,
            'd' => daemon = Some(found.text().to_owned()),
            _ => {}
        }
    }
    let (mut start, mut end) = resolve_start_end(&start_tv, &end_tv)?;
    if start < 315_360_000 {
        return Err("the first entry to fetch should be after 1980".into());
    }
    if align_start {
        // RRDtool takes start % step in unsigned long, so a step above
        // i64::MAX is valid and leaves delta equal to start.
        let delta = (start as u64) % resolution;
        start = start.wrapping_sub(delta as i64);
        end = end.wrapping_sub(delta as i64);
    }
    if end < start {
        return Err(format!("start ({start}) should be less than end ({end})").into());
    }
    let [filename, cf, ..] = options.operands() else {
        return Err("Usage: rrdtool fetch <file> <CF> [options]".into());
    };
    let filename = PathBuf::from(filename);
    if !matches!(
        cf.as_str(),
        "AVERAGE"
            | "MIN"
            | "MAX"
            | "LAST"
            | "HWPREDICT"
            | "MHWPREDICT"
            | "SEASONAL"
            | "DEVSEASONAL"
            | "DEVPREDICT"
            | "FAILURES"
    ) {
        return Err(format!("unknown consolidation function '{cf}'").into());
    }

    let mut unreachable = None;
    if let Some(address) = daemon_address(daemon) {
        let escaped = escape_rrdcached_field(&filename.to_string_lossy());
        let command = format!("FETCH {escaped} {cf} {start} {end}");
        match daemon_reply(send_rrdcached_multiline_bytes(&address, &command))? {
            DaemonReply::Answered(reply) => {
                let fetched = parse_rrdcached_fetch(&reply)?;
                return write_fetch_rows(&fetched.names, fetched.rows);
            }
            DaemonReply::Unreachable(message) => unreachable = Some(message),
        }
    }
    after_fallback(
        unreachable,
        fetch_local(&filename, cf, start, end, resolution),
    )
}

/// Prints the rows `fetch` reads from the file itself.
fn fetch_local(
    filename: &Path,
    cf: &str,
    start: i64,
    end: i64,
    resolution: u64,
) -> Result<(), Box<dyn std::error::Error>> {
    // RRDtool allocates the whole range; streaming keeps memory bounded
    // by the archive while printing the same rows.
    let fetch = fetch_rrd_rows(filename, cf, start, end, resolution)?;
    // Fetch checks the consolidation function name of every RRA while it looks for a
    // match and keeps going past a name it rejects, so the data prints
    // and rrdtool still exits with that error.
    let name_error = fetch.consolidation_name_error.clone();
    write_fetch_rows(&fetch.raw_data_sources, fetch.rows())?;
    match name_error {
        Some(message) => Err(RawMessage(message).into()),
        None => Ok(()),
    }
}

fn write_fetch_rows(
    data_sources: &[Vec<u8>],
    rows: impl IntoIterator<Item = rondi::RrdFetchRow>,
) -> Result<(), Box<dyn std::error::Error>> {
    // stdout is line buffered; one write per row dominates large fetches.
    let mut out = std::io::BufWriter::new(std::io::stdout().lock());
    write!(out, "           ")?;
    // Compatibility: names are right-aligned in 20 bytes, not characters,
    // and printed as stored, whether or not they are UTF-8 (cli.md CLI-66).
    // Provenance: black-box compatibility test.
    for data_source in data_sources {
        let pad = 20usize.saturating_sub(data_source.len());
        write!(out, "{:pad$}", "")?;
        out.write_all(data_source)?;
    }
    writeln!(out, "\n")?;
    // RRDtool prints fetch rows with printf, so LC_NUMERIC picks the
    // decimal separator; the locale is set once at startup.
    let mut values = fetch_format::FetchValueFormatter::new(print_format::locale_decimal_point());
    let mut line = Vec::with_capacity(16 + data_sources.len() * 18);
    for row in rows {
        line.clear();
        // Writing to a Vec cannot fail.
        let _ = write!(line, "{:>10}:", row.timestamp);
        for value in row.values {
            line.push(b' ');
            match value {
                // A daemon can send NaN; the C library spells its sign.
                Some(value) if value.is_nan() => {
                    line.extend_from_slice(format_fetch_value(value).as_bytes());
                }
                Some(value) => values.push(&mut line, value),
                None => line.extend_from_slice(rrd_unknown_text().as_bytes()),
            }
        }
        line.push(b'\n');
        out.write_all(&line)?;
    }
    out.flush()?;
    Ok(())
}

#[inline]
fn rrd_nan() -> f64 {
    #[cfg(target_arch = "x86_64")]
    {
        f64::from_bits(0xfff8_0000_0000_0000)
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        f64::NAN
    }
}

// RRDtool prints unknowns with printf. glibc spells a NaN with its sign bit
// set as `-nan`; the Apple and BSD libcs print `nan` for every NaN. Which
// path carries the sign bit depends on the CPU's default NaN.
fn rrd_unknown_text() -> &'static str {
    if cfg!(all(target_env = "gnu", target_arch = "x86_64")) {
        "-nan"
    } else {
        "nan"
    }
}

fn ensure_rrd_file_exists(filename: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
    if let Err(error) = std::fs::metadata(filename) {
        if error.kind() == std::io::ErrorKind::NotFound {
            return Err(format!(
                "opening '{}': No such file or directory",
                filename.display()
            )
            .into());
        }
        return Err(error.into());
    }
    Ok(())
}

/// A daemon's `FETCH` reply.
struct DaemonFetch {
    /// The data source names, as the daemon sent them.
    names: Vec<Vec<u8>>,
    rows: Vec<rondi::RrdFetchRow>,
}

/// Reads a daemon's `FETCH` reply from its lines after the status line.
fn parse_rrdcached_fetch(response: &[u8]) -> Result<DaemonFetch, Box<dyn std::error::Error>> {
    fn text(line: &[u8]) -> Result<&str, std::str::Utf8Error> {
        let line = line.strip_suffix(b"\n").unwrap_or(line);
        std::str::from_utf8(line.strip_suffix(b"\r").unwrap_or(line))
    }
    let mut lines = response.split_inclusive(|byte| *byte == b'\n');
    let version = text(
        lines
            .next()
            .ok_or("FETCH response is missing FlushVersion")?,
    )?;
    if version != "FlushVersion: 1" {
        return Err(format!("unsupported rrdcached FETCH response: {version}").into());
    }
    let parse_field = |line: Option<&[u8]>, key: &str| -> Result<i64, Box<dyn std::error::Error>> {
        let (actual, value) =
            text(line.ok_or_else(|| format!("FETCH response is missing {key}"))?)?
                .split_once(": ")
                .ok_or_else(|| format!("invalid FETCH {key} field"))?;
        if actual != key {
            return Err(format!("expected FETCH {key}, got {actual}").into());
        }
        Ok(value.parse()?)
    };
    let start = parse_field(lines.next(), "Start")?;
    let end = parse_field(lines.next(), "End")?;
    let step = u64::try_from(parse_field(lines.next(), "Step")?)?;
    let ds_count = usize::try_from(parse_field(lines.next(), "DSCount")?)?;
    // Compatibility: the names are printed as the daemon sent them, so
    // they are kept as bytes (cli.md CLI-66), and only spaces, tabs and
    // carriage returns separate them (graph.md GR-115).
    // Provenance: black-box compatibility test.
    let names = lines
        .next()
        .map(|line| line.strip_suffix(b"\n").unwrap_or(line))
        .and_then(|line| line.strip_prefix(b"DSName: "))
        .ok_or("FETCH response is missing DSName")?
        .split(|byte| b" \t\r".contains(byte))
        .filter(|name| !name.is_empty())
        .map(<[u8]>::to_vec)
        .collect::<Vec<_>>();
    if names.len() != ds_count || step == 0 || start >= end {
        return Err("invalid rrdcached FETCH metadata".into());
    }
    let mut rows = Vec::new();
    for line in lines {
        let (timestamp, values) = text(line)?
            .split_once(':')
            .ok_or("invalid rrdcached FETCH data row")?;
        let values = values
            .split_whitespace()
            .map(|value| {
                // RRDtool uses its number parser, whose NaN conversion
                // differs from Rust's parser. Reuse the existing C port and
                // retain the converted value for printf-compatible output.
                rondi::parse_rrd_number(value)
                    .map(Some)
                    .ok_or("invalid rrdcached FETCH value")
            })
            .collect::<Result<Vec<_>, _>>()?;
        if values.len() != ds_count {
            return Err("rrdcached FETCH row has an invalid data-source count".into());
        }
        rows.push(rondi::RrdFetchRow {
            timestamp: timestamp.trim().parse()?,
            values,
        });
    }
    Ok(DaemonFetch { names, rows })
}

#[test]
fn daemon_fetch_uses_rrd_numeric_conversion() {
    let reply = "FlushVersion: 1\nStart: 1000000000\nEnd: 1000000010\nStep: 10\nDSCount: 4\nDSName: a b c d\n1000000010: nan -nan inf -inf\n";
    let fetched = parse_rrdcached_fetch(reply.as_bytes()).unwrap();
    let values = &fetched.rows[0].values;
    assert!(values[0].unwrap().is_nan());
    assert_eq!(
        values[0].unwrap().is_sign_negative(),
        !cfg!(target_arch = "x86_64")
    );
    assert!(values[1].unwrap().is_nan());
    assert_eq!(
        values[1].unwrap().is_sign_negative(),
        cfg!(target_arch = "x86_64")
    );
    assert_eq!(values[2], Some(f64::INFINITY));
    assert_eq!(values[3], Some(f64::NEG_INFINITY));
}

#[test]
fn daemon_fetch_keeps_name_bytes() {
    let reply = b"FlushVersion: 1\nStart: 0\nEnd: 10\nStep: 10\nDSCount: 2\nDSName: \xff\xfe\ta\xc2\xa0\x0b\xc3\r\n10: 1 2\n";
    let fetched = parse_rrdcached_fetch(reply).unwrap();
    assert_eq!(
        fetched.names,
        [b"\xff\xfe".to_vec(), b"a\xc2\xa0\x0b\xc3".to_vec()]
    );
    assert_eq!(fetched.rows[0].values, [Some(1.0), Some(2.0)]);
}

/// The words of a `graph` or `xport` command line as the option parser
/// reads them: argument text, which it only cuts at ASCII delimiters.
fn parse_words(args: &[ArgText]) -> Vec<String> {
    args.iter()
        .map(|word| word.parse_str().to_owned())
        .collect()
}

fn rrdtool_graph(args: &[ArgText], verbose: bool) -> Result<(), Box<dyn std::error::Error>> {
    if args.len() == 1 {
        print_rrdtool_help(if verbose { "graphv" } else { "graph" });
        return Ok(());
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs() as i64;
    let options = graph_args::parse_graph(&parse_words(args), now)?;
    let filename = &options.output;
    if let graph_args::ImageFormat::Vector(name) = options.format
        && name != "SVG"
    {
        return Err(format!("RRDtool graph format {name} is unsupported").into());
    }
    let mut im = prepare_graph_image(GraphImageRequest {
        start: options.start,
        end: options.end,
        step: options.step,
        xsize: options.width,
        daemon: options.daemon.clone(),
        elements: &options.elements,
    })?;
    configure_graph_image(&mut im, &options);
    let time_format = options.x_label_format.as_ref();
    // graphv prints the drawn graph's keys, then the image keys and the
    // image itself.
    let mut output = GraphOutput {
        filename,
        to_memory: filename.parse_str() == "-",
        report: GraphReport::default(),
        image: None,
        draws: false,
        save_error: None,
        duration_error: false,
        // Zero until a graph is laid out; image_info reports it as 0x0.
        image_size: (0, 0),
    };
    let flow = if let graph_args::ImageFormat::Data(data_format) = options.format {
        graph_data_output(&mut im, &options, data_format, &mut output)?
    } else {
        graph_image_output(&mut im, &options, now, &mut output)?
    };
    if flow.is_break() {
        return Ok(());
    }
    push_graph_image_info(&options, &mut output)?;
    let GraphOutput {
        to_memory,
        mut report,
        image,
        draws,
        save_error,
        duration_error,
        ..
    } = output;
    if let Some(image) = image {
        report.blob("image", image);
    }
    let export_error = if options.add_jsontime {
        export_jsontime(
            &mut im,
            &mut report,
            filename,
            options.base,
            time_format,
            draws,
        )?
    } else {
        None
    };
    let mut stdout = std::io::stdout().lock();
    if verbose {
        report.write_keys(&mut stdout)?;
    } else {
        // RRDtool only recognizes the separate `--imginfo`/`-f` spelling
        // when deciding whether to print the canvas size.
        let imginfo_flag = args[2..]
            .iter()
            .any(|argument| matches!(argument.parse_str(), "--imginfo" | "-f"));
        report.write_summary(&mut stdout, to_memory, !imginfo_flag)?;
    }
    if let Some(message) = save_error.or(export_error) {
        return Err(message.into());
    }
    if duration_error {
        // Compatibility: the image is complete; the axis labels' format
        // failure is reported afterwards (GR-25).
        // Provenance: black-box compatibility test (duration group).
        return Err("Wrong duration format".into());
    }
    pending_error(&im)
}

/// What `rrdtool graph` has produced so far, reported once the image is done.
struct GraphOutput<'a> {
    filename: &'a ArgText,
    to_memory: bool,
    report: GraphReport,
    image: Option<Vec<u8>>,
    /// Whether an element draws, which GR-87 needs for `datapoints`.
    draws: bool,
    save_error: Option<String>,
    duration_error: bool,
    image_size: (i64, i64),
}

impl GraphOutput<'_> {
    /// The output file.
    fn path(&self) -> PathBuf {
        self.filename.to_path()
    }
}

/// Writes a `--imgformat` data export. A break means `rrdtool graph`
/// finishes successfully without printing anything.
fn graph_data_output(
    im: &mut rondi::graph::Graph,
    options: &graph_args::GraphArgs,
    data_format: graph_args::DataFormat,
    output: &mut GraphOutput,
) -> Result<std::ops::ControlFlow<()>, Box<dyn std::error::Error>> {
    let to_memory = output.to_memory;
    let style = ExportStyle::graph(data_format, options.x_label_format.as_ref());
    // GR-86: the named file is created or truncated once the command line
    // is accepted and before any data are read, so an error from here on,
    // including an export with nothing to write, leaves it empty.
    if !to_memory {
        let _ = write_output_file(output.path(), &[]);
    }
    prepare_data(im, DaemonFetches::default())?;
    let data = im.export(true)?;
    output.report.integer("graph_start", data.start);
    output.report.integer("graph_end", data.end);
    output.report.integer("graph_step", data.step as i64);
    let prepared = prepare_export(im, &data, &style, options.base);
    // RRDtool's graph export only streams to the file when it could be opened;
    // otherwise the buffered data is returned like the "-" image.
    let (text, buffered) = write_export_output(output.filename, to_memory, |sink| {
        prepared.write(im, &style, sink)
    });
    if let Some(error) = prepared.error {
        return Err(error.into());
    }
    if buffered {
        output.image = Some(text);
    }
    match print_format::format_print_items(im, options.base, options.utc, &mut output.report)? {
        PrintOutcome::Abandoned => {
            pending_error(im)?;
            return Ok(std::ops::ControlFlow::Break(()));
        }
        PrintOutcome::Finished { draws } => output.draws = draws,
    }
    Ok(std::ops::ControlFlow::Continue(()))
}

/// Lays out and paints a PNG graph. A break means `rrdtool graph` finishes
/// successfully without printing anything.
fn graph_image_output(
    im: &mut rondi::graph::Graph,
    options: &graph_args::GraphArgs,
    now: i64,
    output: &mut GraphOutput,
) -> Result<std::ops::ControlFlow<()>, Box<dyn std::error::Error>> {
    use std::ops::ControlFlow;
    prepare_data(im, DaemonFetches::default())?;
    let graph_elements = match print_format::format_print_items(
        im,
        options.base,
        options.utc,
        &mut output.report,
    )? {
        PrintOutcome::Finished { draws } => draws,
        PrintOutcome::Abandoned => {
            pending_error(im)?;
            return Ok(ControlFlow::Break(()));
        }
    };
    output.draws = graph_elements;
    // Nothing more is done when no element draws.
    if !graph_elements {
        return Ok(ControlFlow::Continue(()));
    }
    if options.xy_graph {
        return Err("XY diagram not implemented".into());
    }
    // One selection of faces measures the frame and draws the scene.
    // Boxes keep their size under `--zoom` and are not modelled there
    // (SV-141).
    rondi::font::model_boxes(options.zoom == 1.0);
    let layout = layout_options(options);
    let frame = rondi::layout::frame(&layout, &legend_entries(im, options))?;
    output.image_size = (frame.image_width, frame.image_height);
    for (key, value) in [
        ("graph_left", frame.graph_left),
        ("graph_top", frame.graph_top),
        ("graph_width", frame.graph_width),
        ("graph_height", frame.graph_height),
        ("image_width", frame.image_width),
        ("image_height", frame.image_height),
        ("graph_start", im.start),
        ("graph_end", im.end),
    ] {
        output.report.integer(key, value);
    }
    let svg = options.format == graph_args::ImageFormat::Vector("SVG");
    let kept = options.lazy
        && !output.to_memory
        && lazy_output_is_current(output.filename, im.end - im.start, options.width, now, !svg);
    if kept {
        return Ok(ControlFlow::Continue(()));
    }
    let scale = scale_values(im, frame.graph_width);
    let range = rondi::layout::value_range(&scale, &range_options(options));
    output.report.number("value_min", range.min);
    output.report.number("value_max", range.max);
    // An infinite limit, or a range that settling leaves infinite, leaves
    // no scale to draw: RRDtool returns nothing, with no file, no output
    // and a zero exit status.
    if rondi::layout::range_abandons(&scale, &range_options(options)) {
        return Ok(ControlFlow::Break(()));
    }
    output.duration_error = options.unusable_duration_format();
    // Compatibility: a legend text that does not parse as markup is drawn
    // as the text the layout showed before it, and `graphv` reports the
    // size of what was drawn. Only the drawing order tells which text
    // that is, so the scene is built for every image format then.
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-138.
    let unparsed = options.pango_markup
        && frame.legend.iter().any(|item| {
            !rondi::layout::markup::parses_arg(&rondi::ArgText::from_pieces(item.text.clone()))
        });
    let scene = (svg || unparsed).then(|| graph_scene::build(im, options, &layout, &frame, &range));
    let boxes = scene.as_ref().map(|scene| scene.legend_boxes.as_slice());
    let legends = graph_legends(&frame, boxes, &mut output.report);
    if let Some(scene) = scene.filter(|_| svg) {
        if scene.invalid_matrix {
            // Compatibility: reported once, and the command still succeeds.
            // Provenance: black-box; docs/compatibility/graph-svg.md SV-118.
            eprintln!("OOPS: Cairo has issues it can't even die: invalid matrix (not invertible)");
        }
        save_graph_svg(graph_svg::write_document(&scene), output);
    } else {
        paint_graph_png(im, options, &frame, &range, &legends, output)?;
    }
    Ok(ControlFlow::Continue(()))
}

/// Reports the legend items. `drawn` holds the width and height each text
/// was drawn with, where those can differ from the placed ones (SV-138).
fn graph_legends(
    frame: &rondi::layout::Frame,
    drawn: Option<&[(f64, f64)]>,
    report: &mut GraphReport,
) -> Vec<GraphLegend> {
    let mut legends = Vec::new();
    for (count, item) in frame.legend.iter().enumerate() {
        let (width, height) = drawn
            .and_then(|drawn| drawn.get(count).copied())
            .unwrap_or((item.width, item.height));
        report.text(
            format!("legend[{count}]"),
            ArgText::from_pieces(item.text.clone()),
        );
        report.text(
            format!("coords[{count}]"),
            ArgText::from(
                format!(
                    "{},{},{},{}",
                    c_printf_double("%.0f", item.left),
                    c_printf_double("%.0f", item.bottom - height),
                    c_printf_double("%.0f", item.left + width),
                    c_printf_double("%.0f", item.bottom)
                )
                .as_str(),
            ),
        );
        legends.push(GraphLegend {
            x: item.left,
            y: item.bottom,
            text: item.text.clone(),
            gdes_index: item.element,
        });
    }
    legends
}

fn paint_graph_png(
    im: &rondi::graph::Graph,
    options: &graph_args::GraphArgs,
    frame: &rondi::layout::Frame,
    range: &rondi::layout::ValueRange,
    legends: &[GraphLegend],
    output: &mut GraphOutput,
) -> Result<(), Box<dyn std::error::Error>> {
    let to_memory = output.to_memory;
    let filename = output.filename;
    let zoom = options.zoom;
    // graph_cairo_setup sizes the surface as int(ximg * zoom). cairo
    // refuses a negative or oversized surface and a zero-sized one
    // cannot be written; graph_cairo_finish then fails the save
    // while RRDtool's graphv still reports image_info.
    let save_failed = format!(
        "Could not save png to '{}'",
        if to_memory {
            "memory"
        } else {
            filename.parse_str()
        }
    );
    let surface = |size: i64| c_double_to_int(size as f64 * zoom);
    let (surface_width, surface_height) = (surface(frame.image_width), surface(frame.image_height));
    let surface_valid = |size: i32| (0..=CAIRO_MAX_IMAGE_SIZE).contains(&size);
    if !surface_valid(surface_width) || !surface_valid(surface_height) {
        eprintln!(
            "OOPS: Cairo has issues it can't even die: invalid value (typically too big) for the size of the input (surface, pattern, etc.)"
        );
        output.save_error = Some(save_failed);
    } else if surface_width == 0 || surface_height == 0 {
        // RRDtool's number parser accepts "nan", which cairo_scale rejects.
        if zoom.is_nan() {
            eprintln!("OOPS: Cairo has issues it can't even die: invalid matrix (not invertible)");
        }
        if !to_memory {
            let _ = write_output_file(filename.to_path(), &[]);
        }
        output.save_error = Some(save_failed);
    } else {
        // A negative --units-length moves the graph origin left of
        // the image; cairo clips whatever falls outside the surface.
        let clamp = |value: i64| u32::try_from(value.max(0));
        let (rendered, series) = graph_render_input(im)?;
        let canvas = GraphCanvas {
            width: clamp(frame.image_width)?,
            height: clamp(frame.image_height)?,
            surface_width: surface_width.unsigned_abs(),
            surface_height: surface_height.unsigned_abs(),
            left: clamp(frame.graph_left)?,
            top: clamp(frame.graph_top)?,
            plot_width: clamp(frame.graph_width)?,
            plot_height: clamp(frame.graph_height)?,
            minimum: range.min,
            maximum: range.max,
        };
        let png_options = GraphPngOptions {
            canvas,
            legends,
            title: options.title.as_ref().map(ArgText::parse_str),
            vertical_label: options.vertical_label.as_ref().map(ArgText::parse_str),
            vertical_label_angle: options.vertical_label_angle,
            only_graph: options.only_graph,
            colors: graph_colors(&options.colors),
            grid_dash: vec![options.grid_dash.0, options.grid_dash.1],
            border_width: u32::try_from(options.border).unwrap_or(0),
        };
        let png = render_graph_png(&rendered, &series, png_options)?;
        save_graph_png(png, save_failed, output)?;
    }
    Ok(())
}

/// Stores or writes an SVG document. A file that cannot be written is
/// reported on standard error and is not an error.
fn save_graph_svg(document: Vec<u8>, output: &mut GraphOutput) {
    if output.to_memory {
        output.image = Some(document);
    } else if write_output_file(output.path(), &document).is_err() {
        // Compatibility: the size line is printed and the exit status is 0.
        // Provenance: black-box; docs/compatibility/graph-svg.md SV-72.
        eprintln!("OOPS: Cairo has issues it can't even die: error while writing to output stream");
    }
}

fn save_graph_png(
    png: Vec<u8>,
    save_failed: String,
    output: &mut GraphOutput,
) -> Result<(), Box<dyn std::error::Error>> {
    if output.to_memory {
        output.image = Some(png);
    } else {
        // RRDtool's graphv keeps building the result after a failed
        // save and rrdtool reports the error once it has printed it.
        if write_output_file(output.path(), &png).is_err() {
            output.save_error = Some(save_failed);
        }
    }
    Ok(())
}

/// RRDtool's graphv adds image_info for every format once graph_paint
/// succeeds; ximg and yimg stay 0 when nothing was drawn.
fn push_graph_image_info(
    options: &graph_args::GraphArgs,
    output: &mut GraphOutput,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(format) = options.imginfo.as_ref().filter(|format| !format.is_empty()) else {
        return Ok(());
    };
    let filename = output.filename;
    let basename = if output.to_memory {
        ArgText::from("memory")
    } else {
        // Compatibility: the name shown is the file's last path component,
        // as its bytes.
        // Provenance: black-box; docs/compatibility/graph.md GR-127.
        let path = filename.to_path();
        path.file_name()
            .map_or_else(|| filename.clone(), ArgText::from_os)
    };
    let scaled = |size: i64| c_double_to_long(options.zoom * size as f64);
    output.report.text(
        "image_info",
        format_imginfo(
            format,
            &basename,
            scaled(output.image_size.0),
            scaled(output.image_size.1),
        )?,
    );
    Ok(())
}

/// GR-87: the JSONTIME export `--add-jsontime` writes to the output after
/// the graph. Returns the error to report once the keys are printed.
fn export_jsontime(
    im: &mut rondi::graph::Graph,
    report: &mut GraphReport,
    filename: &ArgText,
    si_base: u32,
    time_format: Option<&ArgText>,
    draws: bool,
) -> Result<Option<String>, Box<dyn std::error::Error>> {
    let to_memory = filename.parse_str() == "-";
    let data = match im.export(true) {
        Ok(data) => data,
        Err(error) => {
            // Compatibility: the file is opened, and so truncated, before
            // the export finds nothing to write.
            // Provenance: black-box compatibility test (jsontime-009).
            if !to_memory {
                let _ = write_output_file(filename.to_path(), &[]);
            }
            report.blob("datapoints", Vec::new());
            return Ok(Some(error.to_string()));
        }
    };
    report.integer("graph_start", data.start);
    report.integer("graph_end", data.end);
    report.integer("graph_step", data.step as i64);
    let style = ExportStyle::graph(graph_args::DataFormat::JsonTime, time_format);
    let mut prepared = prepare_export(im, &data, &style, si_base);
    // GR-87: the print output is repeated, numbered from 0 again, before
    // the data.
    report.repeat_prints(std::mem::take(&mut prepared.prints));
    let (blob, _) =
        write_export_output(filename, to_memory, |sink| prepared.write(im, &style, sink));
    // Compatibility: a graph with no drawing element prints no `datapoints`
    // key, whatever the output.
    // Provenance: black-box; docs/compatibility/graph.md GR-87.
    if draws {
        report.blob("datapoints", blob);
    }
    Ok(prepared.error)
}

/// Writes a graph data export to the file `filename`, as it is formatted,
/// or to memory for `-` or when the file cannot be opened. Returns the
/// bytes kept in memory and whether they stand for the output. A failed
/// write leaves the file as far as it got and the command goes on.
fn write_export_output(
    filename: &ArgText,
    to_memory: bool,
    write: impl FnOnce(&mut dyn Write) -> std::io::Result<()>,
) -> (Vec<u8>, bool) {
    let mut bytes = Vec::new();
    if to_memory {
        let _ = write(&mut bytes);
        return (bytes, true);
    }
    match open_truncated_output(filename.to_path()) {
        Ok(file) => {
            let mut file = std::io::BufWriter::new(file);
            let _ = write(&mut file).and_then(|()| file.flush());
            (bytes, false)
        }
        Err(OutputError::Open(_)) => {
            let _ = write(&mut bytes);
            (bytes, true)
        }
        Err(OutputError::Write(_)) => (bytes, false),
    }
}

/// GR-84: whether `--lazy` keeps the existing output file. A file is kept
/// when it was modified within the time one pixel covers and starts with
/// a readable PNG header; otherwise the libpng text is printed and the
/// graph is drawn again.
fn lazy_output_is_current(
    filename: &ArgText,
    range: i64,
    width: i64,
    now: i64,
    check_png: bool,
) -> bool {
    let path = filename.to_path();
    let Ok(metadata) = std::fs::metadata(&path) else {
        return false;
    };
    let Ok(modified) = metadata.modified() else {
        return false;
    };
    let modified = match modified.duration_since(std::time::UNIX_EPOCH) {
        Ok(elapsed) => i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX),
        Err(before) => -i64::try_from(before.duration().as_secs()).unwrap_or(i64::MAX),
    };
    let pixel = range / width.max(1);
    if now.saturating_sub(modified) > pixel {
        return false;
    }
    // Compatibility: an SVG graph keeps any fresh file, whatever it holds.
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-73.
    if !check_png {
        return true;
    }
    match png_header_status(&path) {
        Ok(()) => true,
        Err(message) => {
            eprintln!("libpng error: {message}");
            false
        }
    }
}

/// Reads the PNG signature and the chunks before the first `IDAT`, as far
/// as a reader needs them to learn the image size. The error is the
/// libpng text RRDtool prints.
fn png_header_status(path: &Path) -> Result<(), &'static str> {
    use std::io::Read as _;
    const SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
    // No header a graph writes comes near this; a larger one is treated
    // as unreadable rather than read without bound.
    const MOST_HEADER_BYTES: u64 = 1 << 20;
    let mut file = std::fs::File::open(path).map_err(|_| "Read Error")?;
    let mut read_exact = |buffer: &mut [u8]| file.read_exact(buffer).map_err(|_| "Read Error");
    let mut signature = [0_u8; 8];
    read_exact(&mut signature)?;
    if signature != SIGNATURE {
        return Err("Not a PNG file");
    }
    let mut consumed = 8_u64;
    loop {
        let mut head = [0_u8; 8];
        read_exact(&mut head)?;
        if &head[4..] == b"IDAT" {
            return Ok(());
        }
        let length = u64::from(u32::from_be_bytes([head[0], head[1], head[2], head[3]]));
        consumed += 12 + length;
        if consumed > MOST_HEADER_BYTES {
            return Err("Read Error");
        }
        let mut body = vec![0_u8; usize::try_from(length + 4).map_err(|_| "Read Error")?];
        read_exact(&mut body)?;
    }
}

/// `--color` values over the renderer's defaults.
fn graph_colors(colors: &[(graph_args::ColorTag, [u8; 4])]) -> GraphColors {
    use graph_args::ColorTag;
    let mut palette = GraphColors::default();
    for (tag, rgba) in colors {
        let slot = match tag {
            ColorTag::Back => &mut palette.back,
            ColorTag::Canvas => &mut palette.canvas,
            ColorTag::ShadeA => &mut palette.shade_a,
            ColorTag::ShadeB => &mut palette.shade_b,
            ColorTag::Grid => &mut palette.grid,
            ColorTag::MajorGrid => &mut palette.mgrid,
            ColorTag::Font => &mut palette.font,
            ColorTag::Axis => &mut palette.axis,
            ColorTag::Frame => &mut palette.frame,
            ColorTag::Arrow => &mut palette.arrow,
        };
        *slot = *rgba;
    }
    palette
}

/// Hands the command-line options the graph module reads to the image.
fn configure_graph_image(im: &mut rondi::graph::Graph, options: &graph_args::GraphArgs) {
    im.allow_missing_ds = options.missing_as_nan;
}

/// The face of each text (graph-svg.md SV-127, graph.md GR-114): the
/// `--font` name, or else `RRD_DEFAULT_FONT` when set (even empty), or
/// else the host's default face.
fn graph_faces(names: &graph_args::FontNames) -> rondi::layout::Faces {
    let variable =
        std::env::var_os("RRD_DEFAULT_FONT").map(|value| value.to_string_lossy().into_owned());
    let face = |name: &Option<String>| match name.as_deref().or(variable.as_deref()) {
        Some(spec) => rondi::font::face_for(spec),
        None => rondi::font::default_face().clone(),
    };
    let font = |name: &Option<String>| match name.as_deref().or(variable.as_deref()) {
        Some(spec) => rondi::font::Description::parse(spec),
        None => rondi::font::default_description(),
    };
    rondi::layout::Faces {
        title: face(&names.title),
        axis: face(&names.axis),
        unit: face(&names.unit),
        legend: face(&names.legend),
        title_font: font(&names.title),
        axis_font: font(&names.axis),
        unit_font: font(&names.unit),
        legend_font: font(&names.legend),
        watermark_font: font(&names.watermark),
        watermark: face(&names.watermark),
    }
}

/// The image geometry the options ask for (GR-61 to GR-66).
fn layout_options(options: &graph_args::GraphArgs) -> rondi::layout::Options {
    use graph_args::{LegendOrder, LegendPlacement, YGrid};
    use rondi::layout::{Order, Placement, Sizes};
    let defaults = Sizes::default();
    let sizes = options.text_sizes;
    // GR-61: --y-grid none leaves no room for labels unless the length is
    // given.
    let units_length = options.units_length.map_or_else(
        || {
            if options.y_grid == Some(YGrid::Hidden) {
                0
            } else {
                6
            }
        },
        i64::from,
    );
    rondi::layout::Options {
        width: options.width,
        height: options.height,
        only_graph: options.only_graph,
        full_size: options.full_size_mode,
        show_legend: !options.no_legend,
        placement: match options.legend_placement {
            LegendPlacement::North => Placement::North,
            LegendPlacement::South => Placement::South,
            LegendPlacement::East => Placement::East,
            LegendPlacement::West => Placement::West,
        },
        order: match options.legend_order {
            LegendOrder::TopDown => Order::TopDown,
            LegendOrder::BottomUp => Order::BottomUp,
            LegendOrder::BottomUpKeepComments => Order::BottomUpKeepComments,
        },
        title: options
            .title
            .as_ref()
            .map(|title| title.parse_str().to_owned()),
        // An empty text takes no room (vertical-label-001, watermark-001).
        vertical_label: options
            .vertical_label
            .as_ref()
            .is_some_and(|text| !text.is_empty()),
        right_axis: options.right_axis.is_some(),
        right_axis_label: options
            .right_axis_label
            .as_ref()
            .is_some_and(|text| !text.is_empty()),
        watermark: options
            .watermark
            .as_ref()
            .is_some_and(|text| !text.is_empty()),
        units_length,
        x_labels: !options.hide_x_grid,
        rrdtool_tag: !options.no_rrdtool_tag,
        sizes: Sizes {
            title: sizes.title.unwrap_or(defaults.title),
            axis: sizes.axis.unwrap_or(defaults.axis),
            unit: sizes.unit.unwrap_or(defaults.unit),
            legend: sizes.legend.unwrap_or(defaults.legend),
            watermark: sizes.watermark.unwrap_or(defaults.watermark),
        },
        faces: graph_faces(&options.font_names),
        tab_width: options.tab_width.unwrap_or(40.0),
        tab_margin: options.y_grid != Some(YGrid::Hidden) || options.units_length.is_some(),
        markup: options.pango_markup,
    }
}

/// How the value range is chosen (GR-70 to GR-73).
fn range_options(options: &graph_args::GraphArgs) -> rondi::layout::RangeOptions {
    rondi::layout::RangeOptions {
        lower: options.lower_limit,
        upper: options.upper_limit,
        rigid: options.rigid,
        allow_shrink: options.allow_shrink,
        alt_autoscale: options.alt_autoscale,
        alt_autoscale_min: options.alt_autoscale_min,
        alt_autoscale_max: options.alt_autoscale_max,
        logarithmic: options.logarithmic,
        base: f64::from(options.base),
        y_grid: match options.y_grid {
            Some(graph_args::YGrid::Step { step, factor }) => Some((step, factor)),
            _ => None,
        },
    }
}

/// The legend entries of the elements in order (GR-54, GR-59, GR-66).
fn legend_entries(
    im: &rondi::graph::Graph,
    options: &graph_args::GraphArgs,
) -> Vec<rondi::layout::Entry> {
    use rondi::graph::{Kind, TextAlign};
    use rondi::layout::{Align, Entry};
    let mut align = Align::Justified;
    let mut entries = Vec::new();
    for (index, element) in im.elements.iter().enumerate() {
        let comment = match element.kind {
            Kind::TextAlign => {
                align = match element.align {
                    TextAlign::Left => Align::Left,
                    TextAlign::Right => Align::Right,
                    TextAlign::Center => Align::Center,
                    TextAlign::Justified => Align::Justified,
                };
                entries.push(Entry {
                    element: index,
                    text: String::new(),
                    comment: true,
                    align,
                });
                continue;
            }
            Kind::Comment => true,
            Kind::Gprint | Kind::Line | Kind::Area | Kind::Tick | Kind::Xport => false,
            // Compatibility: an HRULE beyond a given --upper-limit or
            // --lower-limit shows no legend unless --force-rules-legend asks
            // for it; the final value range does not matter.
            // Provenance: black-box compatibility test (layout fuzzing
            // against the oracle; HRULE probes with -u and -l).
            Kind::Hrule
                if options.force_rules_legend
                    || !(options
                        .upper_limit
                        .is_some_and(|upper| element.value > upper)
                        || options
                            .lower_limit
                            .is_some_and(|lower| element.value < lower)) =>
            {
                false
            }
            // A VRULE outside the graph's time range shows no legend unless
            // --force-rules-legend asks for it.
            Kind::Vrule
                if options.force_rules_legend || (im.start..=im.end).contains(&element.time) =>
            {
                false
            }
            // Every other element still opens a legend line (GR-66).
            _ => {
                entries.push(Entry {
                    element: index,
                    text: String::new(),
                    comment: true,
                    align,
                });
                continue;
            }
        };
        entries.push(Entry {
            element: index,
            text: element.legend.parse_str().to_owned(),
            comment,
            align,
        });
    }
    entries
}

/// The values the drawing elements put on the graph, one per pixel column
/// and stacked, for the value range (GR-52, GR-70).
fn scale_values(im: &rondi::graph::Graph, width: i64) -> rondi::layout::Scale {
    use rondi::graph::Kind;
    let columns = usize::try_from(width.max(1)).unwrap_or(1);
    let mut scale = rondi::layout::Scale::new();
    // Only a STACK needs the values below it.
    let stacks = im.elements.iter().any(|element| element.stack);
    let mut below: Vec<f64> = Vec::new();
    for element in &im.elements {
        // A TICK carries data that a later STACK builds on, but it takes no
        // part in the range itself (GR-53).
        if !matches!(element.kind, Kind::Line | Kind::Area | Kind::Tick) {
            continue;
        }
        // Columns that sample the same second have the same value, and
        // adding a value to the scale again changes nothing, so each run of
        // such columns counts once. A graph wider than its window in
        // seconds then costs no more than one that wide.
        for (run, time) in column_times(im.start, im.end, columns).enumerate() {
            let mut value = match element.source.map(|source| &im.elements[source]) {
                Some(source) if source.kind == Kind::Vdef => source.vdef.value,
                Some(_) => im.value_at_column(element.source.unwrap_or_default(), time),
                None => element.value,
            };
            if element.stack {
                let base = below.get(run).copied().unwrap_or(0.0);
                value += if base.is_nan() { 0.0 } else { base };
            }
            if !element.skip_scale && element.kind != Kind::Tick {
                scale.add(value);
            }
            if stacks {
                match below.get_mut(run) {
                    Some(slot) => *slot = value,
                    None => below.push(value),
                }
            }
        }
    }
    scale
}

/// The times pixel columns `0..columns` sample, from `start` towards
/// `end`, each once: columns that sample the same second share it.
fn column_times(start: i64, end: i64, columns: usize) -> impl Iterator<Item = i64> {
    let span = (end - start) as f64;
    let time = move |column: usize| start + (span * column as f64 / columns as f64) as i64;
    let mut column = 0;
    std::iter::from_fn(move || {
        if column >= columns {
            return None;
        }
        let now = time(column);
        // The sampled time never decreases, so the first column of the
        // next run is found by doubling and then halving the step.
        let mut low = column;
        let mut step = 1;
        while low + step < columns && time(low + step) == now {
            low += step;
            step *= 2;
        }
        let mut high = (low + step).min(columns);
        while high - low > 1 {
            let middle = low + (high - low) / 2;
            if time(middle) == now {
                low = middle;
            } else {
                high = middle;
            }
        }
        column = high;
        Some(now)
    })
}

/// The error `RRDtool` still finds set when a graph or xport otherwise
/// succeeded, such as a daemon the DEFs could not reach.
fn pending_error(im: &rondi::graph::Graph) -> Result<(), Box<dyn std::error::Error>> {
    match &im.pending_error {
        Some(message) => Err(RawMessage(message.clone()).into()),
        None => Ok(()),
    }
}

struct GraphImageRequest<'a> {
    start: i64,
    end: i64,
    step: i64,
    xsize: i64,
    daemon: Option<ArgText>,
    elements: &'a [ArgText],
}

/// The image step and the graph element parser, after the option parser checked
/// the time range.
fn prepare_graph_image(
    request: GraphImageRequest<'_>,
) -> Result<rondi::graph::Graph, Box<dyn std::error::Error>> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs() as i64;
    let (start, end) = (request.start, request.end);
    let step = request.step.max((end - start) / request.xsize.max(1));
    let mut im = rondi::graph::Graph::new(start, end, step.max(0) as u64);
    im.daemon = request.daemon.or_else(|| {
        std::env::var("RRDCACHED_ADDRESS")
            .ok()
            .map(|address| ArgText::from_text(&address))
    });
    // Each DEF window starts as the image window in absolute times; only a
    // given `start=`/`end=` is parsed (GR-43).
    let resolve =
        |start_spec: Option<&ArgText>, end_spec: Option<&ArgText>, start: i64, end: i64| {
            resolve_window(
                start_spec.map(ArgText::parse_str),
                end_spec.map(ArgText::parse_str),
                (start, end),
                now,
            )
            .map_err(ArgText::from_pieces)
        };
    let parsed = im.parse_elements(request.elements, &resolve);
    // GR-96: what `debug=` asked for is written as each element is read,
    // so it precedes an error in a later element.
    let _ = std::io::stderr().write_all(&std::mem::take(&mut im.debug).to_bytes());
    match parsed {
        Ok(()) => Ok(im),
        Err(error) => Err(error.0.parse_str().to_owned().into()),
    }
}

/// Reads every DEF, through its rrdcached when it has one, and computes
/// the CDEFs, VDEFs and SHIFTs (GR-26, GR-37, GR-47 to GR-49).
fn prepare_data(
    im: &mut rondi::graph::Graph,
    mut daemons: DaemonFetches,
) -> Result<(), Box<dyn std::error::Error>> {
    if let Err(error) = im.fetch(&mut |request| daemons.fetch(request)) {
        // Compatibility: a daemon's reply is printed as the bytes it sent.
        // Provenance: black-box; docs/compatibility/graph.md GR-115.
        return Err(match daemons.raw_error.take() {
            Some((text, raw)) if error.to_string() == text => Box::new(RawMessage(raw)),
            _ => error.into(),
        });
    }
    im.compute()?;
    Ok(())
}

/// The daemon connection of one graph (GR-37).
// Compatibility: one connection is open at a time; a DEF whose address
// differs from the previous DEF's closes it and connects anew.
// Provenance: black-box; docs/compatibility/graph.md GR-37.
#[derive(Default)]
struct DaemonFetches {
    #[cfg(unix)]
    open: Option<(rondi::ArgText, std::io::BufReader<Box<dyn RrdcachedStream>>)>,
    /// The error of the last FETCH as text and as the bytes it holds.
    raw_error: Option<(String, Vec<u8>)>,
}

impl DaemonFetches {
    #[cfg(unix)]
    fn fetch(
        &mut self,
        request: &rondi::graph::DaemonRequest<'_>,
    ) -> Result<rondi::graph::DaemonRead, rondi::StoreError> {
        self.raw_error = None;
        let address = request.address;
        let connection = match &mut self.open {
            Some((open, connection)) if open == address => connection,
            _ => {
                self.open = None;
                match connect_rrdcached_bytes(&address.to_bytes()) {
                    Ok(stream) => {
                        let (_, connection) = self
                            .open
                            .insert((address.clone(), std::io::BufReader::new(stream)));
                        connection
                    }
                    // A daemon that cannot be reached counts as no daemon:
                    // the local file is read and the error is kept (GR-26).
                    Err(error) if error.is::<RrdcachedConnectError>() => {
                        let message = error
                            .downcast_ref::<RrdcachedConnectError>()
                            .map_or_else(Vec::new, |connect| connect.0.clone());
                        return Ok(rondi::graph::DaemonRead::Unreachable(message));
                    }
                    Err(error) => return Err(rondi::StoreError::Rrd(error.to_string())),
                }
            }
        };
        let mut sent = false;
        let result = (|| {
            // Compatibility: the file name goes to the daemon as the bytes
            // that were given.
            // Provenance: black-box; docs/compatibility/graph.md GR-126.
            let path = rrdcached_client_path_bytes(&address.to_bytes(), &request.file.to_bytes())?;
            if path.iter().any(|byte| matches!(byte, b'\n' | b'\r' | 0)) {
                return Err("invalid rrdcached socket or filename".into());
            }
            sent = true;
            let line = [
                b"FETCH ".as_slice(),
                &escape_rrdcached_bytes(&path),
                format!(" {} {} {}\n", request.cf, request.start, request.end).as_bytes(),
            ]
            .concat();
            connection.get_mut().write_all(&line)?;
            let wanted: Vec<_> = request.ds.iter().map(|name| name.to_bytes()).collect();
            let wanted: Vec<&[u8]> = wanted.iter().map(|name| &**name).collect();
            graph_daemon::read_fetch_reply(connection, &address.to_bytes(), &wanted)
        })();
        result.map_err(|error| {
            // After anything but a refusal the reply may be partly unread,
            // so the next DEF connects anew. A name that failed before
            // anything was sent keeps the connection.
            if sent && !error.is::<graph_daemon::Refusal>() {
                self.open = None;
            }
            let text = error.to_string();
            let raw = if let Some(refusal) = error.downcast_ref::<graph_daemon::Refusal>() {
                Some(refusal.0.clone())
            } else {
                error.downcast_ref::<RawMessage>().map(|raw| raw.0.clone())
            };
            if let Some(raw) = raw {
                self.raw_error = Some((text.clone(), raw));
            }
            rondi::StoreError::Rrd(text)
        })
    }

    #[cfg(not(unix))]
    fn fetch(
        &mut self,
        _request: &rondi::graph::DaemonRequest<'_>,
    ) -> Result<rondi::graph::DaemonRead, rondi::StoreError> {
        Err(rondi::StoreError::Rrd(
            "rrdcached Unix socket commands are unavailable on this platform".into(),
        ))
    }
}

/// Why an output file could not be written. `Refused` is Rondi's own
/// safety check; the others carry the errno RRDtool would report through
/// The strerror text.
#[derive(Debug)]
enum OutputError {
    Open(libc::c_int),
    Write(libc::c_int),
}

impl std::fmt::Display for OutputError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Open(errno) | Self::Write(errno) => f.write_str(&system_error_text(*errno)),
        }
    }
}

impl std::error::Error for OutputError {}

fn errno_of(error: &std::io::Error) -> libc::c_int {
    error.raw_os_error().unwrap_or(libc::EIO)
}

/// Writes `bytes` to the output file at `path` (cli.md CLI-80), emptied
/// first.
fn write_output_file(path: impl AsRef<Path>, bytes: &[u8]) -> Result<(), OutputError> {
    open_truncated_output(path)?
        .write_all(bytes)
        .map_err(|error| OutputError::Write(errno_of(&error)))
}

/// Opens an output file as [`write_output_file`] does, emptied and ready
/// for writing.
fn open_truncated_output(path: impl AsRef<Path>) -> Result<std::fs::File, OutputError> {
    truncate_output(open_output(path)?)
}

/// Opens an output file as [`write_output_file`] does, without emptying it.
fn open_output(path: impl AsRef<Path>) -> Result<std::fs::File, OutputError> {
    rondi::open_output_file(path.as_ref(), false)
        .map_err(|error| OutputError::Open(errno_of(&error)))
}

/// Empties an opened output file.
fn truncate_output(file: std::fs::File) -> Result<std::fs::File, OutputError> {
    // ftruncate fails on a device such as /dev/null.
    if file.metadata().is_ok_and(|metadata| metadata.is_file()) {
        file.set_len(0)
            .map_err(|error| OutputError::Write(errno_of(&error)))?;
    }
    Ok(file)
}

/// A writer that keeps the errno of its first failed write, so a failure of
/// the output can be told apart from a failure to read the input.
struct TrackedWriter<W> {
    inner: W,
    failed: Option<libc::c_int>,
}

impl<W: Write> Write for TrackedWriter<W> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.inner.write(bytes).inspect_err(|error| {
            self.failed.get_or_insert(errno_of(error));
        })
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush().inspect_err(|error| {
            self.failed.get_or_insert(errno_of(error));
        })
    }
}

fn rrdtool_xport(args: &[ArgText]) -> Result<(), Box<dyn std::error::Error>> {
    if args.len() == 1 {
        print_rrdtool_help("xport");
        return Ok(());
    }
    let error = write_xport(args, &mut std::io::stdout().lock())?;
    match error {
        Some(error) => Err(RawMessage(error).into()),
        None => Ok(()),
    }
}

/// Writes the xport document to `sink` as it is formatted. Returns the
/// error RRDtool reports after writing the head of the document when
/// formatting a PRINT failed part way, or the error the DEFs left set.
fn write_xport(
    args: &[ArgText],
    sink: &mut dyn Write,
) -> Result<Option<Vec<u8>>, Box<dyn std::error::Error>> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs() as i64;
    let xport = graph_args::parse_xport(&parse_words(args), now)?;
    let (json, show_time, enum_ds) = (xport.json, xport.show_time, xport.enum_ds);
    let mut im = prepare_graph_image(GraphImageRequest {
        start: xport.start,
        end: xport.end,
        step: xport.step,
        xsize: xport.max_rows,
        daemon: xport.daemon,
        elements: &xport.elements,
    })?;
    if im.elements.is_empty() {
        return Err("can't make an xport without contents".into());
    }
    // Unlike graph, RRDtool's xport connects to the image-wide daemon up front
    // and gives up when that fails. The DEFs then use that connection.
    let mut daemons = DaemonFetches::default();
    #[cfg(unix)]
    if let Some(address) = im.daemon.as_ref().filter(|address| !address.is_empty()) {
        // Compatibility: the message quotes the address as it was given.
        // Provenance: black-box; docs/compatibility/graph.md GR-127.
        let stream = connect_rrdcached_bytes(&address.to_bytes()).map_err(|error| {
            match error.downcast_ref::<RrdcachedConnectError>() {
                Some(connect) => RawMessage(connect.0.clone()).into(),
                None => error,
            }
        })?;
        daemons.open = Some((address.clone(), std::io::BufReader::new(stream)));
    }
    prepare_data(&mut im, daemons)?;
    let data = im.export(false)?;
    let style = ExportStyle::xport(json, show_time, enum_ds);
    let prepared = prepare_export(&mut im, &data, &style, 1000);
    prepared.write(&im, &style, sink)?;
    Ok(prepared
        .error
        .map(|message| ArgText::from_pieces(message).to_bytes().into_owned())
        .or_else(|| im.pending_error.clone()))
}

/// Turns graph elements into the native renderer's series, with one column
/// per drawn element on the grid the exports use (GR-48, GR-92).
fn graph_render_input(
    im: &rondi::graph::Graph,
) -> Result<(RenderedGraphXport<'_>, Vec<GraphSeries>), rondi::StoreError> {
    use rondi::graph::Kind;
    let mut series = Vec::new();
    let mut sources = Vec::new();
    for (index, element) in im.elements.iter().enumerate() {
        let style = match element.kind {
            Kind::Line => "line",
            Kind::Area => "area",
            Kind::Tick => "tick",
            Kind::Hrule => "hrule",
            Kind::Vrule => "vrule",
            _ => continue,
        };
        let (rule_value, rule_time) = match element.kind {
            Kind::Hrule => (Some(element.value), None),
            Kind::Vrule => (None, Some(element.time)),
            _ => (None, None),
        };
        let variable = format!("#{index}");
        if matches!(element.kind, Kind::Line | Kind::Area | Kind::Tick) {
            sources.push((variable.clone(), element.source, element.value));
        }
        series.push(GraphSeries {
            variable,
            style,
            line_width: match element.kind {
                Kind::Line => element.line_width,
                Kind::Area => 0.0,
                _ => 1.0,
            },
            stack: element.stack,
            color: element.color,
            color2: element.color2,
            grad_height: if element.kind == Kind::Area {
                element.gradient_height
            } else {
                0.0
            },
            tick_fraction: if element.kind == Kind::Tick {
                element.value
            } else {
                0.0
            },
            rule_value,
            rule_time,
            dash_pattern: element.dashes.clone(),
            dash_offset: element.dash_offset,
        });
    }
    let used: Vec<usize> = sources
        .iter()
        .filter_map(|(_, source, _)| *source)
        .collect();
    let grid = im.grid(&used)?;
    Ok((
        RenderedGraphXport {
            start: grid.start,
            end: grid.end,
            variables: sources.iter().map(|(name, _, _)| name.clone()).collect(),
            rows: GraphRows::Grid {
                graph: im,
                grid,
                columns: sources
                    .into_iter()
                    .map(|(_, source, yrule)| (source, yrule))
                    .collect(),
            },
        },
        series,
    ))
}

struct RenderedGraphXport<'g> {
    start: i64,
    end: i64,
    variables: Vec<String>,
    rows: GraphRows<'g>,
}

/// The values drawn, one column per variable. They are read from the
/// series when drawn, so a grid of many millions of rows costs no memory
/// beyond the series themselves (RD-017).
enum GraphRows<'g> {
    Grid {
        graph: &'g rondi::graph::Graph,
        grid: rondi::graph::Grid,
        /// The element each column reads, or the constant it shows.
        columns: Vec<(Option<usize>, f64)>,
    },
    #[cfg(test)]
    Fixed(Vec<Vec<Option<f64>>>),
}

impl GraphRows<'_> {
    fn len(&self) -> usize {
        match self {
            Self::Grid { grid, .. } => grid.rows,
            #[cfg(test)]
            Self::Fixed(rows) => rows.len(),
        }
    }

    /// The value of `column` in row `row`; none when it is unknown.
    fn value(&self, row: usize, column: usize) -> Option<f64> {
        match self {
            Self::Grid {
                graph,
                grid,
                columns,
            } => {
                let value = match columns[column] {
                    (Some(source), _) => graph.value_at(source, grid.time(row)),
                    (None, yrule) => yrule,
                };
                (!value.is_nan()).then_some(value)
            }
            #[cfg(test)]
            Self::Fixed(rows) => rows[row].get(column).copied().flatten(),
        }
    }
}

#[derive(Clone)]
struct GraphSeries {
    variable: String,
    style: &'static str,
    line_width: f64,
    stack: bool,
    color: Option<[u8; 4]>,
    color2: Option<[u8; 4]>,
    grad_height: f64,
    tick_fraction: f64,
    rule_value: Option<f64>,
    rule_time: Option<i64>,
    dash_pattern: Vec<f64>,
    dash_offset: f64,
}

/// The canvas, graph area and value range `graph_size_location`,
/// `data_proc` and `expand_range` computed.
struct GraphCanvas {
    width: u32,
    height: u32,
    /// The written image: the canvas scaled by `--zoom`.
    surface_width: u32,
    surface_height: u32,
    left: u32,
    top: u32,
    plot_width: u32,
    plot_height: u32,
    minimum: f64,
    maximum: f64,
}

/// A legend placed by `leg_place`: the bottom-left pen position of its text.
struct GraphLegend {
    x: f64,
    y: f64,
    text: String,
    gdes_index: usize,
}

struct GraphPngOptions<'a> {
    canvas: GraphCanvas,
    legends: &'a [GraphLegend],
    title: Option<&'a str>,
    vertical_label: Option<&'a str>,
    vertical_label_angle: f64,
    only_graph: bool,
    colors: GraphColors,
    grid_dash: Vec<f64>,
    border_width: u32,
}

#[derive(Clone)]
struct GraphColors {
    back: [u8; 4],
    canvas: [u8; 4],
    shade_a: [u8; 4],
    shade_b: [u8; 4],
    grid: [u8; 4],
    mgrid: [u8; 4],
    font: [u8; 4],
    axis: [u8; 4],
    frame: [u8; 4],
    arrow: [u8; 4],
}

impl Default for GraphColors {
    fn default() -> Self {
        Self {
            back: [255, 255, 255, 255],
            canvas: [255, 255, 255, 255],
            shade_a: [210, 210, 210, 255],
            shade_b: [120, 120, 120, 255],
            grid: [220, 220, 220, 255],
            mgrid: [220, 220, 220, 255],
            font: [80, 80, 80, 255],
            axis: [80, 80, 80, 255],
            frame: [80, 80, 80, 255],
            arrow: [80, 80, 80, 255],
        }
    }
}

/// cairo_image_surface_create rejects larger surfaces (MAX_IMAGE_SIZE).
const CAIRO_MAX_IMAGE_SIZE: i32 = 32767;

fn render_graph_png(
    graph: &RenderedGraphXport<'_>,
    series: &[GraphSeries],
    options: GraphPngOptions<'_>,
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let GraphPngOptions {
        canvas,
        legends,
        title,
        vertical_label,
        vertical_label_angle,
        only_graph,
        colors,
        grid_dash,
        border_width,
    } = options;
    let GraphCanvas {
        width: canvas_width,
        height: canvas_height,
        surface_width,
        surface_height,
        left: plot_left,
        top: plot_top,
        plot_width: width,
        plot_height: height,
        minimum,
        maximum,
    } = canvas;
    let background = composite_rgb(colors.back, [255, 255, 255]);
    let pixels = Canvas::new(
        (canvas_width, canvas_height),
        (surface_width, surface_height),
        background,
    )?;
    let mut painter = GraphPainter {
        pixels,
        canvas_width,
        canvas_height,
        left: plot_left,
        top: plot_top,
        right: plot_left + width,
        bottom: plot_top + height,
        width,
        height,
        minimum,
        maximum,
        graph,
    };
    painter.fill_plot_area(composite_rgb(
        colors.canvas,
        composite_rgb(colors.back, [255, 255, 255]),
    ));
    if !only_graph {
        painter.draw_grid(&colors, &grid_dash);
        painter.draw_labels(title, vertical_label, vertical_label_angle, colors.font);
    }
    let stacking = GraphStacking::new(graph, series);
    // graph_paint_timestring paints every HRULE and VRULE after the data, so
    // a rule defined before a LINE still covers it.
    let is_rule = |item: &GraphSeries| matches!(item.style, "hrule" | "vrule");
    let paint_order = (0..series.len())
        .filter(|&index| !is_rule(&series[index]))
        .chain((0..series.len()).filter(|&index| is_rule(&series[index])));
    for series_index in paint_order {
        painter.draw_series(&series[series_index], &stacking, series_index);
        // Kept after drawing, so the series itself still reads the bases
        // of the one below it.
        if !is_rule(&series[series_index]) {
            stacking.prepare(graph, series_index);
        }
    }
    painter.draw_legends(legends, series, colors.font);
    if border_width > 0 && !only_graph {
        painter.draw_border(border_width, &colors);
    }
    if !only_graph {
        painter.draw_arrows(colors.arrow);
    }
    let Canvas {
        mut pixels, kept, ..
    } = painter.pixels;
    // graph_cairo_setup draws through cairo_scale(zoom); the renderer draws
    // at 1:1 and samples the canvas onto the zoomed surface instead.
    if kept != (surface_width, surface_height) {
        pixels = zoom_pixels(&pixels, kept, (surface_width, surface_height));
    }
    let mut output = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut output, surface_width, surface_height);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header()?;
        writer.write_image_data(&pixels)?;
    }
    Ok(output)
}

/// Something RGB pixels are blended into, `width` pixels to a row.
trait Surface {
    fn blend(&mut self, width: u32, x: u32, y: u32, color: [u8; 4]);
}

impl Surface for [u8] {
    fn blend(&mut self, width: u32, x: u32, y: u32, color: [u8; 4]) {
        blend_rgb(self, (y as usize * width as usize + x as usize) * 3, color);
    }
}

impl Surface for Vec<u8> {
    fn blend(&mut self, width: u32, x: u32, y: u32, color: [u8; 4]) {
        self.as_mut_slice().blend(width, x, y, color);
    }
}

impl<const N: usize> Surface for [u8; N] {
    fn blend(&mut self, width: u32, x: u32, y: u32, color: [u8; 4]) {
        self.as_mut_slice().blend(width, x, y, color);
    }
}

/// The canvas a PNG graph is drawn on. Along a side that `--zoom` makes
/// smaller, only the pixels the written image samples are kept: a pixel's
/// colour depends on nothing but what is drawn on it, so those pixels come
/// out as on a full canvas, while memory stays bounded by the image
/// written (at most 32767 pixels a side).
struct Canvas {
    pixels: Vec<u8>,
    /// The canvas size and the written image's size.
    canvas: (u32, u32),
    surface: (u32, u32),
    /// The columns and rows kept.
    kept: (u32, u32),
}

impl Canvas {
    fn new(
        canvas: (u32, u32),
        surface: (u32, u32),
        background: [u8; 3],
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let kept = (canvas.0.min(surface.0), canvas.1.min(surface.1));
        let count = (kept.0 as usize)
            .checked_mul(kept.1 as usize)
            .and_then(|count| count.checked_mul(3))
            .ok_or("PNG size overflows")?;
        // A kept canvas can still take gigabytes (a 32767-pixel square is
        // 3 GiB of RGB), so a failed allocation is reported, not an abort.
        let mut pixels = Vec::new();
        pixels
            .try_reserve_exact(count)
            .map_err(|_| "not enough memory for the PNG canvas")?;
        pixels.extend(std::iter::repeat_n(background, count / 3).flatten());
        Ok(Self {
            pixels,
            canvas,
            surface,
            kept,
        })
    }

    /// Where canvas position `at` is kept along a side of `size` pixels
    /// written as `written`: image pixel `n` samples canvas pixel
    /// `n * size / written` (see [`zoom_pixels`]).
    fn kept_index(at: u32, size: u32, written: u32) -> Option<u32> {
        if written >= size {
            return Some(at);
        }
        let (at, size, written) = (u64::from(at), u64::from(size), u64::from(written));
        let index = (at * written).div_ceil(size);
        (index < written && index * size / written == at).then_some(index as u32)
    }
}

impl Surface for Canvas {
    fn blend(&mut self, _width: u32, x: u32, y: u32, color: [u8; 4]) {
        let (Some(x), Some(y)) = (
            Self::kept_index(x, self.canvas.0, self.surface.0),
            Self::kept_index(y, self.canvas.1, self.surface.1),
        ) else {
            return;
        };
        self.pixels.blend(self.kept.0, x, y, color);
    }
}

/// The RGB canvas of a PNG graph and the plot area its series are drawn in.
struct GraphPainter<'a> {
    pixels: Canvas,
    canvas_width: u32,
    canvas_height: u32,
    left: u32,
    top: u32,
    right: u32,
    bottom: u32,
    width: u32,
    height: u32,
    minimum: f64,
    maximum: f64,
    graph: &'a RenderedGraphXport<'a>,
}

impl GraphPainter<'_> {
    fn y_for(&self, value: f64) -> u32 {
        let ratio = ((value - self.minimum) / (self.maximum - self.minimum)).clamp(0.0, 1.0);
        self.bottom - (ratio * f64::from(self.bottom - self.top)).round() as u32
    }

    fn row_x(&self, row_index: usize) -> u32 {
        let rows = self.graph.rows.len();
        if rows <= 1 {
            self.left
        } else {
            self.left
                + ((row_index as u64 * u64::from(self.width))
                    / u64::try_from(rows - 1).unwrap_or(1)) as u32
        }
    }

    fn line(&mut self, from: (u32, u32), to: (u32, u32), color: [u8; 4]) {
        draw_line(
            &mut self.pixels,
            self.canvas_width,
            self.canvas_height,
            from,
            to,
            color,
        );
    }

    fn styled_line(&mut self, from: (u32, u32), to: (u32, u32), stroke: DashStroke<'_>) -> f64 {
        draw_styled_line(
            &mut self.pixels,
            self.canvas_width,
            self.canvas_height,
            from,
            to,
            stroke,
        )
    }

    fn text(&mut self, x: u32, y: u32, text: &str, color: [u8; 4]) {
        draw_text(
            &mut self.pixels,
            self.canvas_width,
            self.canvas_height,
            x,
            y,
            text,
            color,
        );
    }

    fn fill_plot_area(&mut self, canvas_rgb: [u8; 3]) {
        for y in self.top..=self.bottom {
            for x in self.left..=self.right {
                set_pixel(
                    &mut self.pixels,
                    self.canvas_width,
                    self.canvas_height,
                    x,
                    y,
                    [canvas_rgb[0], canvas_rgb[1], canvas_rgb[2], 255],
                );
            }
        }
    }

    fn draw_grid(&mut self, colors: &GraphColors, grid_dash: &[f64]) {
        let (left, top, right, bottom) = (self.left, self.top, self.right, self.bottom);
        let (minimum, maximum) = (self.minimum, self.maximum);
        let axis = colors.axis;
        for tick in 0..=4 {
            let y = top + (u64::from(bottom - top) * tick / 4) as u32;
            self.styled_line(
                (left, y),
                (right, y),
                DashStroke {
                    color: colors.mgrid,
                    pattern: grid_dash,
                    offset: 0.0,
                    width: 1.0,
                },
            );
            let value = maximum - (maximum - minimum) * tick as f64 / 4.0;
            self.text(
                left.saturating_sub(38),
                y.saturating_sub(4),
                &format_tick(value),
                colors.font,
            );
        }
        self.line((left, top), (left, bottom), axis);
        self.line((left, bottom), (right, bottom), axis);
        let (start, end) = (self.graph.start, self.graph.end);
        for tick in 0..=4 {
            let x = left + (u64::from(right - left) * tick / 4) as u32;
            self.styled_line(
                (x, top),
                (x, bottom),
                DashStroke {
                    color: colors.grid,
                    pattern: grid_dash,
                    offset: 0.0,
                    width: 1.0,
                },
            );
            self.line((x, bottom), (x, bottom + 2), axis);
            let timestamp = start
                .saturating_add(((end.saturating_sub(start) as i128 * tick as i128) / 4) as i64);
            self.text(
                x.saturating_sub(12),
                bottom + 4,
                &timestamp.to_string(),
                colors.font,
            );
        }
    }

    fn draw_labels(
        &mut self,
        title: Option<&str>,
        vertical_label: Option<&str>,
        vertical_label_angle: f64,
        font: [u8; 4],
    ) {
        if let Some(title) = title {
            let title = ascii_text(title);
            let x = self
                .canvas_width
                .saturating_sub((title.len() as u32).saturating_mul(8))
                / 2;
            self.text(x, 2, &title, font);
        }
        if let Some(label) = vertical_label {
            draw_vertical_text(
                &mut self.pixels,
                self.canvas_width,
                self.canvas_height,
                8,
                // A label longer than the graph starts above the image.
                (self.top + self.height / 2).saturating_sub(
                    u32::try_from(label.len().saturating_mul(4)).unwrap_or(u32::MAX),
                ),
                &ascii_text(label),
                font,
                vertical_label_angle,
            );
        }
    }

    fn draw_series(&mut self, item: &GraphSeries, stacking: &GraphStacking, index: usize) {
        match item.style {
            "hrule" => self.draw_hrule(item),
            "vrule" => self.draw_vrule(item),
            "tick" => self.draw_ticks(item, stacking, index),
            _ => self.draw_data_series(item, stacking, index),
        }
    }

    fn draw_hrule(&mut self, item: &GraphSeries) {
        let color = item.color.unwrap_or([0, 0, 0, 0]);
        let value = item.rule_value.expect("HRULE carries a numeric value");
        if value < self.minimum || value > self.maximum {
            return;
        }
        let y = self.y_for(value);
        self.styled_line(
            (self.left, y),
            (self.right, y),
            DashStroke {
                color,
                pattern: &item.dash_pattern,
                offset: item.dash_offset,
                width: item.line_width,
            },
        );
    }

    fn draw_vrule(&mut self, item: &GraphSeries) {
        let color = item.color.unwrap_or([0, 0, 0, 0]);
        let (start, end) = (self.graph.start, self.graph.end);
        let time = item.rule_time.expect("VRULE carries a timestamp");
        if time < start || time > end {
            return;
        }
        let duration = end.saturating_sub(start);
        let x = if duration == 0 {
            self.left
        } else {
            self.left
                + ((i128::from(time.saturating_sub(start)) * i128::from(self.width))
                    / i128::from(duration)) as u32
        };
        self.styled_line(
            (x, self.top),
            (x, self.bottom),
            DashStroke {
                color,
                pattern: &item.dash_pattern,
                offset: item.dash_offset,
                width: item.line_width,
            },
        );
    }

    fn draw_ticks(&mut self, item: &GraphSeries, stacking: &GraphStacking, index: usize) {
        let color = item.color.unwrap_or([0, 0, 0, 0]);
        // RRDtool's GF_TICK drawing loop only paints for positive or
        // negative fractions; zero disables the tick stroke entirely.
        if item.tick_fraction == 0.0 {
            return;
        }
        let tick_height = (f64::from(self.height) * item.tick_fraction.abs())
            .round()
            .max(1.0) as u32;
        let (tick_start, tick_end) =
            tick_mark_range(self.top, self.bottom, tick_height, item.tick_fraction);
        let graph = self.graph;
        for row_index in 0..graph.rows.len() {
            let Some(value) = stacking.at(graph, index, row_index).value else {
                continue;
            };
            if !value.is_finite() || value == 0.0 {
                continue;
            }
            let x = self.row_x(row_index);
            self.line((x, tick_start), (x, tick_end), color);
        }
    }

    fn draw_data_series(&mut self, item: &GraphSeries, stacking: &GraphStacking, index: usize) {
        let Some(color) = item.color else { return };
        let graph = self.graph;
        // The points are worked out again for each pass instead of being
        // kept, so a long grid needs no memory per row.
        let point = |painter: &Self, row_index: usize| {
            let x = painter.row_x(row_index);
            let stacked = stacking.at(graph, index, row_index);
            let value = stacked
                .value
                .filter(|value| value.is_finite())
                .map(|value| (x, painter.y_for(value)));
            let base = stacked.baseline.map(|value| (x, painter.y_for(value)));
            (value, base)
        };
        let rows = graph.rows.len();
        if item.style == "area" && rows > 0 {
            let mut previous = point(self, 0);
            for row_index in 1..rows {
                let current = point(self, row_index);
                if let ((Some(from), Some(base_from)), (Some(to), Some(base_to))) =
                    (previous, current)
                {
                    self.fill_area_span(item, color, (from, base_from.1), (to, base_to.1));
                }
                previous = current;
            }
        }
        let mut stroke_offset = item.dash_offset;
        let mut previous = None;
        for row_index in 0..rows {
            let current = point(self, row_index).0;
            if let (Some(start), Some(end)) = (previous, current) {
                stroke_offset += self.styled_line(
                    start,
                    end,
                    DashStroke {
                        color,
                        pattern: &item.dash_pattern,
                        offset: stroke_offset,
                        width: item.line_width,
                    },
                );
            }
            previous = current;
        }
    }

    /// Fills the columns between two neighbouring points of an AREA down
    /// to their baselines.
    fn fill_area_span(
        &mut self,
        item: &GraphSeries,
        color: [u8; 4],
        ((x1, y1), base_y1): ((u32, u32), u32),
        ((x2, y2), base_y2): ((u32, u32), u32),
    ) {
        let span = x2.saturating_sub(x1).max(1);
        for x in x1..=x2 {
            let ratio = f64::from(x - x1) / f64::from(span);
            let y = (f64::from(y1) + (f64::from(y2) - f64::from(y1)) * ratio).round() as u32;
            let baseline = (f64::from(base_y1) + (f64::from(base_y2) - f64::from(base_y1)) * ratio)
                .round() as u32;
            self.fill_area_column(item, color, x, y, baseline);
        }
    }

    fn fill_area_column(
        &mut self,
        item: &GraphSeries,
        color: [u8; 4],
        x: u32,
        y: u32,
        baseline: u32,
    ) {
        let low = y.min(baseline);
        let high = y.max(baseline);
        for fill_y in low..=high {
            let fill_color = if let Some(color2) = item.color2 {
                let distance = fill_y.abs_diff(y);
                let span = if item.grad_height == 0.0 {
                    high.saturating_sub(low).max(1)
                } else {
                    item.grad_height.abs().round().max(1.0) as u32
                };
                interpolate_graph_color(color, color2, f64::from(distance) / f64::from(span))
            } else {
                color
            };
            set_pixel(
                &mut self.pixels,
                self.canvas_width,
                self.canvas_height,
                x,
                fill_y,
                fill_color,
            );
        }
    }

    fn draw_legends(&mut self, legends: &[GraphLegend], series: &[GraphSeries], font: [u8; 4]) {
        for legend in legends {
            let x = legend.x.max(0.0) as u32;
            let y = legend.y.max(0.0) as u32;
            let item = series
                .iter()
                .find(|item| item.variable == format!("#{}", legend.gdes_index));
            let text_x = match item.and_then(|item| item.color.map(|color| (item, color))) {
                Some((item, color)) => {
                    self.styled_line(
                        (x, y.saturating_sub(4)),
                        (x + 10, y.saturating_sub(4)),
                        DashStroke {
                            color,
                            pattern: &item.dash_pattern,
                            offset: item.dash_offset,
                            width: item.line_width.max(1.0),
                        },
                    );
                    x + 13
                }
                None => x,
            };
            self.text(
                text_x,
                y.saturating_sub(9),
                &ascii_text(legend.text.trim_start_matches(' ')),
                font,
            );
        }
    }

    fn draw_border(&mut self, border_width: u32, colors: &GraphColors) {
        let (canvas_width, canvas_height) = (self.canvas_width, self.canvas_height);
        for border in 0..border_width.min(canvas_width.min(canvas_height) / 2) {
            let right_edge = canvas_width.saturating_sub(1 + border);
            let bottom_edge = canvas_height.saturating_sub(1 + border);
            self.line((border, border), (right_edge, border), colors.shade_a);
            self.line((border, border), (border, bottom_edge), colors.shade_a);
            self.line(
                (border, bottom_edge),
                (right_edge, bottom_edge),
                colors.shade_b,
            );
            self.line(
                (right_edge, border),
                (right_edge, bottom_edge),
                colors.shade_b,
            );
        }
    }

    fn draw_arrows(&mut self, arrow: [u8; 4]) {
        let (left, top, right, bottom) = (self.left, self.top, self.right, self.bottom);
        self.line((left, top), (left.saturating_sub(3), top + 5), arrow);
        self.line((left, top), (left + 3, top + 5), arrow);
        self.line(
            (right, bottom),
            (right.saturating_sub(5), bottom.saturating_sub(3)),
            arrow,
        );
        self.line(
            (right, bottom),
            (right.saturating_sub(5), bottom + 3),
            arrow,
        );
    }
}

/// Converts a double to a 32-bit integer as the pinned build does. An
/// out-of-range or NaN value is platform dependent: aarch64 saturates and
/// maps NaN to 0, like Rust's `as`, while x86-64 returns the type's minimum
/// (format-strings.md FS-26, rpn.md).
fn c_double_to_int(value: f64) -> i32 {
    if cfg!(target_arch = "x86_64") && !(-2_147_483_648.0..2_147_483_648.0).contains(&value) {
        return i32::MIN;
    }
    value as i32
}

/// The 64-bit counterpart of [`c_double_to_int`].
fn c_double_to_long(value: f64) -> i64 {
    if cfg!(target_arch = "x86_64")
        && !(-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0).contains(&value)
    {
        return i64::MIN;
    }
    value as i64
}

/// Nearest-neighbour resampling of an RGB canvas onto `to`.
fn zoom_pixels(pixels: &[u8], from: (u32, u32), to: (u32, u32)) -> Vec<u8> {
    let source = |target: u32, from: u32, to: u32| {
        ((u64::from(target) * u64::from(from)) / u64::from(to)) as usize
    };
    let mut output = Vec::with_capacity(to.0 as usize * to.1 as usize * 3);
    for y in 0..to.1 {
        let row = source(y, from.1, to.1) * from.0 as usize;
        for x in 0..to.0 {
            let offset = (row + source(x, from.0, to.0)) * 3;
            output.extend_from_slice(&pixels[offset..offset + 3]);
        }
    }
    output
}

fn interpolate_graph_color(first: [u8; 4], second: [u8; 4], ratio: f64) -> [u8; 4] {
    let ratio = ratio.clamp(0.0, 1.0);
    std::array::from_fn(|index| {
        (f64::from(first[index]) * (1.0 - ratio) + f64::from(second[index]) * ratio).round() as u8
    })
}

fn composite_rgb(foreground: [u8; 4], background: [u8; 3]) -> [u8; 3] {
    let alpha = f64::from(foreground[3]) / 255.0;
    std::array::from_fn(|channel| {
        (f64::from(foreground[channel]) * alpha + f64::from(background[channel]) * (1.0 - alpha))
            .round() as u8
    })
}

fn format_imginfo(
    format: &ArgText,
    filename: &ArgText,
    width: i64,
    height: i64,
) -> Result<ArgText, Box<dyn std::error::Error>> {
    // bad_format_imginfo.
    // Compatibility: a format with a byte that is not part of a UTF-8
    // character does not match the pattern.
    // Provenance: black-box; docs/compatibility/graph.md GR-128.
    let bad_format = || -> Box<dyn std::error::Error> {
        format!(
            "invalid format string '{}' (should match '^(?:[^%]+|%%)*%s(?:[^%]+|%%)*%lu(?:[^%]+|%%)*%lu(?:[^%]+|%%)*$')",
            format.parse_str()
        )
        .into()
    };
    let Some(text) = format.as_utf8() else {
        return Err(bad_format());
    };
    // The text is the format's characters, with the file name's own bytes.
    let mut output: Vec<u8> = Vec::new();
    let mut chars = text.chars().peekable();
    let mut argument = 0;
    while let Some(character) = chars.next() {
        if character != '%' {
            output.extend_from_slice(character.encode_utf8(&mut [0; 4]).as_bytes());
            continue;
        }
        let conversion = chars.next().ok_or_else(bad_format)?;
        if conversion == '%' {
            output.push(b'%');
            continue;
        }
        let value = match (argument, conversion) {
            (0, 's') => filename.to_bytes().into_owned(),
            // The (long) sizes print through %lu.
            (1, 'l') if chars.next() == Some('u') => (width as u64).to_string().into_bytes(),
            (2, 'l') if chars.next() == Some('u') => (height as u64).to_string().into_bytes(),
            _ => return Err(bad_format()),
        };
        output.extend_from_slice(&value);
        argument += 1;
    }
    if argument != 3 {
        return Err(bad_format());
    }
    Ok(ArgText::from_bytes(&output))
}

fn tick_mark_range(top: u32, bottom: u32, height: u32, fraction: f64) -> (u32, u32) {
    let height = height.min(bottom.saturating_sub(top));
    if fraction < 0.0 {
        (top, top + height)
    } else {
        (bottom - height, bottom)
    }
}

/// A drawn series' value in one row and the baseline it stands on.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Stacked {
    value: Option<f64>,
    baseline: Option<f64>,
}

/// How each drawn series stands on the ones before it. Values are worked
/// out per row when they are drawn.
struct GraphStacking {
    layers: Vec<Layer>,
    /// The bases a later STACK reads from the latest LINE or AREA, kept
    /// by [`GraphStacking::prepare`] so a deep stack costs one lookup per
    /// row instead of a walk down the stack.
    bases: std::cell::RefCell<Option<(usize, Vec<f64>)>>,
}

#[derive(Clone, Copy)]
struct Layer {
    /// The column the series reads, if it reads one.
    column: Option<usize>,
    /// For a STACK series with a LINE or AREA before it, that series.
    below: Option<usize>,
}

impl GraphStacking {
    fn new(graph: &RenderedGraphXport<'_>, series: &[GraphSeries]) -> Self {
        let mut previous_graph = None;
        let layers = series
            .iter()
            .enumerate()
            .map(|(index, item)| {
                let column = graph
                    .variables
                    .iter()
                    .position(|variable| variable == &item.variable);
                let below = previous_graph.filter(|_| item.stack);
                if column.is_some() && matches!(item.style, "line" | "area") {
                    previous_graph = Some(index);
                }
                Layer { column, below }
            })
            .collect();
        Self {
            layers,
            bases: std::cell::RefCell::new(None),
        }
    }

    /// Keeps the bases of series `index` when a later series stacks on
    /// it. Call after drawing each series, in order; a series stacks only on
    /// the latest LINE or AREA before it, so one set is kept at a time.
    /// Without memory for it, values are worked out down the stack.
    fn prepare(&self, graph: &RenderedGraphXport<'_>, index: usize) {
        if !self.layers[index + 1..]
            .iter()
            .any(|layer| layer.below == Some(index))
        {
            return;
        }
        let rows = graph.rows.len();
        let mut bases = Vec::new();
        if bases.try_reserve_exact(rows).is_err() {
            *self.bases.borrow_mut() = None;
            return;
        }
        bases.extend((0..rows).map(|row| self.at(graph, index, row).value.unwrap_or(0.0)));
        *self.bases.borrow_mut() = Some((index, bases));
    }

    /// The base a series stacked on `below` has in row `row`.
    fn base(&self, graph: &RenderedGraphXport<'_>, below: usize, row: usize) -> f64 {
        if let Some((kept, bases)) = &*self.bases.borrow()
            && *kept == below
        {
            return bases[row];
        }
        self.at(graph, below, row).value.unwrap_or(0.0)
    }

    /// Series `index` in row `row`: its value on top of the series it
    /// stacks on, an unknown value in a stack standing at the baseline.
    fn at(&self, graph: &RenderedGraphXport<'_>, index: usize, row: usize) -> Stacked {
        let layer = self.layers[index];
        let Some(column) = layer.column else {
            return Stacked {
                value: None,
                baseline: None,
            };
        };
        let base = layer
            .below
            .map_or(0.0, |below| self.base(graph, below, row));
        let raw = graph
            .rows
            .value(row, column)
            .filter(|value| value.is_finite());
        let value = match raw {
            Some(value) => Some(base + value),
            None if layer.below.is_some() => Some(base),
            None => None,
        };
        Stacked {
            value,
            baseline: Some(base),
        }
    }
}

fn format_tick(value: f64) -> String {
    if value == 0.0 {
        return String::from("0");
    }
    if value.abs() >= 10_000.0 || value.abs() < 0.01 {
        format!("{value:.1e}")
    } else {
        format!("{value:.2}")
    }
}

fn ascii_text(value: &str) -> String {
    value
        .chars()
        .map(|ch| if ch.is_ascii() { ch } else { '?' })
        .collect()
}

fn draw_text(
    pixels: &mut (impl Surface + ?Sized),
    width: u32,
    height: u32,
    x: u32,
    y: u32,
    text: &str,
    color: [u8; 4],
) {
    use font8x8::{BASIC_FONTS, UnicodeFonts};
    for (character_index, character) in text.chars().enumerate() {
        let glyph = BASIC_FONTS
            .get(character)
            .unwrap_or_else(|| BASIC_FONTS.get('?').expect("ASCII fallback glyph exists"));
        let origin_x = x.saturating_add(character_index as u32 * 8);
        for (row, bits) in glyph.iter().copied().enumerate() {
            for column in 0..8 {
                if bits & (1 << column) != 0 {
                    set_pixel(
                        pixels,
                        width,
                        height,
                        origin_x + column,
                        y + row as u32,
                        color,
                    );
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)] // Mirrors the pixel buffer and geometry inputs used by draw_text.
fn draw_vertical_text(
    pixels: &mut (impl Surface + ?Sized),
    width: u32,
    height: u32,
    x: u32,
    y: u32,
    text: &str,
    color: [u8; 4],
    angle_degrees: f64,
) {
    use font8x8::{BASIC_FONTS, UnicodeFonts};
    let source_width = text.chars().count() as f64 * 8.0;
    let radians = -angle_degrees.to_radians();
    let (sin, cos) = radians.sin_cos();
    let corners = [
        (0.0, 0.0),
        (source_width, 0.0),
        (0.0, 8.0),
        (source_width, 8.0),
    ];
    let min_x = corners
        .iter()
        .map(|(cx, cy)| cx * cos - cy * sin)
        .fold(f64::INFINITY, f64::min);
    let min_y = corners
        .iter()
        .map(|(cx, cy)| cx * sin + cy * cos)
        .fold(f64::INFINITY, f64::min);
    for (character_index, character) in text.chars().enumerate() {
        let glyph = BASIC_FONTS
            .get(character)
            .unwrap_or_else(|| BASIC_FONTS.get('?').expect("ASCII fallback glyph exists"));
        for (row, bits) in glyph.iter().copied().enumerate() {
            for column in 0..8 {
                if bits & (1 << column) != 0 {
                    let source_x = character_index as f64 * 8.0 + column as f64;
                    let source_y = row as f64;
                    let target_x =
                        (source_x * cos - source_y * sin - min_x).round().max(0.0) as u32;
                    let target_y =
                        (source_x * sin + source_y * cos - min_y).round().max(0.0) as u32;
                    set_pixel(
                        pixels,
                        width,
                        height,
                        x.saturating_add(target_x),
                        y.saturating_add(target_y),
                        color,
                    );
                }
            }
        }
    }
}

fn set_pixel(
    pixels: &mut (impl Surface + ?Sized),
    width: u32,
    height: u32,
    x: u32,
    y: u32,
    color: [u8; 4],
) {
    if x >= width || y >= height {
        return;
    }
    pixels.blend(width, x, y, color);
}

/// Blends `color` over the RGB pixel at byte `offset`.
fn blend_rgb(pixels: &mut [u8], offset: usize, color: [u8; 4]) {
    let alpha = u16::from(color[3]);
    let inverse_alpha = 255 - alpha;
    for (channel, source) in color[..3].iter().enumerate() {
        let destination = u16::from(pixels[offset + channel]);
        pixels[offset + channel] =
            ((u16::from(*source) * alpha + destination * inverse_alpha + 127) / 255) as u8;
    }
}

fn draw_line(
    pixels: &mut (impl Surface + ?Sized),
    width: u32,
    height: u32,
    (x0, y0): (u32, u32),
    (x1, y1): (u32, u32),
    color: [u8; 4],
) {
    let (mut x, mut y) = (x0 as i32, y0 as i32);
    let (x1, y1) = (x1 as i32, y1 as i32);
    let dx = (x1 - x).abs();
    let sx = if x < x1 { 1 } else { -1 };
    let dy = -(y1 - y).abs();
    let sy = if y < y1 { 1 } else { -1 };
    let mut error = dx + dy;
    loop {
        set_pixel(pixels, width, height, x as u32, y as u32, color);
        if x == x1 && y == y1 {
            break;
        }
        let doubled = 2 * error;
        if doubled >= dy {
            error += dy;
            x += sx;
        }
        if doubled <= dx {
            error += dx;
            y += sy;
        }
    }
}

fn draw_line_with_width(
    pixels: &mut (impl Surface + ?Sized),
    width: u32,
    height: u32,
    start: (u32, u32),
    end: (u32, u32),
    color: [u8; 4],
    stroke_width: f64,
) {
    if stroke_width <= 0.0 {
        return;
    }
    if stroke_width <= 1.0 {
        draw_line(pixels, width, height, start, end, color);
        return;
    }
    // RRDtool only rejects negative widths and leaves the rest to
    // cairo_set_line_width. A stroke whose half width reaches past every
    // corner covers the whole surface, which is what Cairo paints.
    if stroke_width / 2.0 >= f64::from(width).hypot(f64::from(height)) {
        fill_surface(pixels, width, height, color);
        return;
    }
    let radius = (stroke_width / 2.0).ceil() as i32;
    let mut x = start.0 as i32;
    let mut y = start.1 as i32;
    let (x1, y1) = (end.0 as i32, end.1 as i32);
    let dx = (x1 - x).abs();
    let sx = if x < x1 { 1 } else { -1 };
    let dy = -(y1 - y).abs();
    let sy = if y < y1 { 1 } else { -1 };
    let mut error = dx + dy;
    loop {
        stamp_pen(pixels, width, height, (x, y), radius, color, stroke_width);
        if x == x1 && y == y1 {
            break;
        }
        let doubled = 2 * error;
        if doubled >= dy {
            error += dy;
            x += sx;
        }
        if doubled <= dx {
            error += dx;
            y += sy;
        }
    }
}

fn fill_surface(pixels: &mut (impl Surface + ?Sized), width: u32, height: u32, color: [u8; 4]) {
    for py in 0..height {
        for px in 0..width {
            set_pixel(pixels, width, height, px, py, color);
        }
    }
}

/// Paints the round pen of a wide stroke centered on one line point.
fn stamp_pen(
    pixels: &mut (impl Surface + ?Sized),
    width: u32,
    height: u32,
    (x, y): (i32, i32),
    radius: i32,
    color: [u8; 4],
    stroke_width: f64,
) {
    for offset_y in -radius..=radius {
        for offset_x in -radius..=radius {
            if f64::from(offset_x * offset_x + offset_y * offset_y).sqrt()
                <= stroke_width / 2.0 + 0.5
            {
                let px = x + offset_x;
                let py = y + offset_y;
                if px >= 0 && py >= 0 {
                    set_pixel(pixels, width, height, px as u32, py as u32, color);
                }
            }
        }
    }
}

struct DashStroke<'a> {
    color: [u8; 4],
    pattern: &'a [f64],
    offset: f64,
    width: f64,
}

fn draw_styled_line(
    pixels: &mut (impl Surface + ?Sized),
    width: u32,
    height: u32,
    start: (u32, u32),
    end: (u32, u32),
    stroke: DashStroke<'_>,
) -> f64 {
    let DashStroke {
        color,
        pattern,
        offset,
        width: stroke_width,
    } = stroke;
    if pattern.is_empty() {
        draw_line_with_width(pixels, width, height, start, end, color, stroke_width);
        return f64::from(start.0.abs_diff(end.0).max(start.1.abs_diff(end.1)));
    }
    if stroke_width <= 0.0 {
        return 0.0;
    }
    let mut x = start.0 as i32;
    let mut y = start.1 as i32;
    let (x1, y1) = (end.0 as i32, end.1 as i32);
    let dx = (x1 - x).abs();
    let sx = if x < x1 { 1 } else { -1 };
    let dy = -(y1 - y).abs();
    let sy = if y < y1 { 1 } else { -1 };
    let mut error = dx + dy;
    let total: f64 = if pattern.len() == 1 {
        pattern[0] * 2.0
    } else {
        pattern.iter().sum()
    };
    let phase = offset.rem_euclid(total);
    let mut distance = 0_u32;
    loop {
        let mut position = (f64::from(distance) + phase).rem_euclid(total);
        let mut index = 0;
        while index < pattern.len() && position >= pattern[index] {
            position -= pattern[index];
            index += 1;
        }
        if index % 2 == 0 && x >= 0 && y >= 0 {
            draw_line_with_width(
                pixels,
                width,
                height,
                (x as u32, y as u32),
                (x as u32, y as u32),
                color,
                stroke_width,
            );
        }
        if x == x1 && y == y1 {
            break;
        }
        let doubled = 2 * error;
        if doubled >= dy {
            error += dy;
            x += sx;
        }
        if doubled <= dx {
            error += dx;
            y += sy;
        }
        distance = distance.saturating_add(1);
    }
    f64::from(distance)
}

fn rrdtool_update(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    rrdtool_update_impl(args, false)
}

fn rrdtool_updatev(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    rrdtool_update_impl(args, true)
}

fn rrdtool_update_impl(args: &[String], verbose: bool) -> Result<(), Box<dyn std::error::Error>> {
    if args.len() == 1 {
        print_rrdtool_help(if verbose { "updatev" } else { "update" });
        return Ok(());
    }
    // RRDtool (updatev) and :679 (update).
    const UPDATE_LONGOPTS: &[OptionSpec<char>] = &[
        OptionSpec::value("template", Some('t'), 't'),
        OptionSpec::value("daemon", Some('d'), 'd'),
        OptionSpec::flag("skip-past-updates", Some('s'), 's'),
        OptionSpec::value("locking", Some('L'), 'L'),
    ];
    const UPDATEV_LONGOPTS: &[OptionSpec<char>] = &[
        OptionSpec::value("template", Some('t'), 't'),
        OptionSpec::flag("skip-past-updates", Some('s'), 's'),
        OptionSpec::value("locking", Some('L'), 'L'),
    ];
    let table = if verbose {
        UPDATEV_LONGOPTS
    } else {
        UPDATE_LONGOPTS
    };
    let mut options = OptionScanner::new(args.get(1..).unwrap_or_default(), table);
    let mut parsed = parse_update_options(&mut options)?;
    let [filename_text, samples @ ..] = options.operands() else {
        return Err("Not enough arguments".into());
    };
    if samples.is_empty() {
        return Err("Not enough arguments".into());
    }
    let filename = PathBuf::from(filename_text);
    let daemon_address = parsed.daemon_address.take().or_else(|| {
        std::env::var("RRDCACHED_ADDRESS")
            .ok()
            .filter(|address| !address.is_empty())
    });
    // RRDtool's update refuses only an empty RRDCACHED_ADDRESS and otherwise
    // updates the file directly.
    if verbose && std::env::var_os("RRDCACHED_ADDRESS").is_some_and(|address| address.is_empty()) {
        return Err("The \"RRDCACHED_ADDRESS\" environment variable is defined, but \"updatev\" cannot work with rrdcached. Either unset the environment variable or use \"update\" instead.".into());
    }
    let daemon_address = if verbose { None } else { daemon_address };
    let target = UpdateTarget {
        filename: &filename,
        filename_text,
        samples,
    };
    // Local RRD writes use RRDtool's per-file fcntl lock in the library, which
    // tries once unless $RRD_LOCKING says otherwise. A directory-wide Rondi
    // lock would serialize unrelated files and stop parallel poller updates.
    match daemon_address {
        None => update_local_rrd(&target, &parsed, verbose),
        Some(address) => update_through_daemon(&target, parsed.template.as_deref(), &address),
    }
}

struct UpdateOptions {
    template: Option<Vec<String>>,
    skip_past_updates: bool,
    daemon_address: Option<String>,
    locking: String,
}

/// The RRD file an update names and the samples to write to it.
struct UpdateTarget<'a> {
    filename: &'a Path,
    filename_text: &'a str,
    samples: &'a [String],
}

fn parse_update_options(
    options: &mut OptionScanner<'_, char>,
) -> Result<UpdateOptions, Box<dyn std::error::Error>> {
    let mut parsed = UpdateOptions {
        template: None,
        skip_past_updates: false,
        daemon_address: None,
        locking: String::new(),
    };
    for found in options.by_ref() {
        let found = found?;
        match found.key {
            't' => {
                parsed.template = Some(
                    found
                        .text()
                        .split(':')
                        .map(str::to_owned)
                        .collect::<Vec<_>>(),
                );
            }
            's' => parsed.skip_past_updates = true,
            'd' => parsed.daemon_address = Some(found.text().to_owned()),
            'L' => {
                if !rondi::is_rrd_locking_mode(found.text()) {
                    return Err(format!("unsupported locking mode '{}'\n", found.text()).into());
                }
                parsed.locking = found.text().to_owned();
            }
            _ => {}
        }
    }
    Ok(parsed)
}

fn update_local_rrd(
    target: &UpdateTarget,
    parsed: &UpdateOptions,
    verbose: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let filename = target.filename;
    if let Err(error) = ensure_rrd_file_exists(filename) {
        // RRDtool prints the return value before it opens the
        // file, so the open failure still prints it.
        if verbose {
            println!("return_value = -1");
        }
        return Err(error);
    }
    let template = parsed.template.as_ref().map(|names| names.join(":"));
    let arguments = target
        .samples
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>();
    if !verbose {
        return rondi::with_rrd_locking(&parsed.locking, || {
            rondi::update_rrd_text_quiet(
                filename,
                template.as_deref(),
                &arguments,
                parsed.skip_past_updates,
            )
        })
        .map_err(|error| rrd_update_error(filename, error));
    }
    let (summaries, result) = rondi::with_rrd_locking(&parsed.locking, || {
        update_rrd_text(
            filename,
            template.as_deref(),
            &arguments,
            parsed.skip_past_updates,
        )
    });
    // RRDtool's update reports the rows written before a failure too.
    println!("return_value = {}", if result.is_ok() { 0 } else { -1 });
    let names = inspect_rrd(target.filename_text)
        .map(|info| info.data_sources)
        .unwrap_or_default();
    for summary in summaries {
        for (source, value) in names.iter().zip(summary.values) {
            println!(
                "[{}]RRA[{}][{}]DS[{}] = {}",
                summary.timestamp,
                summary.consolidation,
                summary.pdp_per_row,
                source.name,
                format_rrd_scientific(value)
            );
        }
    }
    result.map_err(|error| rrd_update_error(filename, error))
}

fn update_through_daemon(
    target: &UpdateTarget,
    template: Option<&[String]>,
    address: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let source_names = template_source_indices(template, target.filename_text)?;
    let mut daemon_samples = Vec::new();
    for sample in target.samples {
        daemon_samples.push(daemon_update_sample(
            target,
            template,
            source_names.as_ref(),
            sample,
        )?);
    }
    if !daemon_samples.is_empty() {
        #[cfg(unix)]
        {
            let stream = connect_rrdcached(address)?;
            let path = rrdcached_client_path(address, &target.filename.to_string_lossy())?;
            send_rrdcached_update_on_stream(stream, address, Path::new(&path), &daemon_samples)?;
        }
        #[cfg(not(unix))]
        return Err("rrdcached updates are unavailable on this platform".into());
    }
    Ok(())
}

/// The data source index of each `--template` name, with the file's data
/// source count.
struct TemplateSources {
    indices: Vec<usize>,
    source_count: usize,
}

fn template_source_indices(
    template: Option<&[String]>,
    filename_text: &str,
) -> Result<Option<TemplateSources>, Box<dyn std::error::Error>> {
    let Some(template) = template else {
        return Ok(None);
    };
    let info = inspect_rrd(filename_text)?;
    let mut indices = Vec::with_capacity(template.len());
    for name in template {
        indices.push(
            info.data_sources
                .iter()
                .position(|source| source.name == *name)
                .ok_or_else(|| format!("unknown DS name '{name}'"))?,
        );
    }
    Ok(Some(TemplateSources {
        indices,
        source_count: info.data_sources.len(),
    }))
}

/// Validates one update argument and encodes it as an rrdcached UPDATE value.
fn daemon_update_sample(
    target: &UpdateTarget,
    template: Option<&[String]>,
    source_names: Option<&TemplateSources>,
    sample: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let filename = target.filename;
    let (timestamp, values, at_style) = if let Some((timestamp, values)) = sample.split_once('@') {
        (timestamp, values, true)
    } else if let Some((timestamp, values)) = sample.split_once(':') {
        (timestamp, values, false)
    } else {
        return Err(format!(
            "{}: expected timestamp not found in data source from {sample}",
            filename.display()
        )
        .into());
    };
    let raw_values = values.split(':').map(update_raw_value).collect::<Vec<_>>();
    let numeric_values = values
        .split(':')
        .enumerate()
        .map(|(value_index, value)| daemon_numeric_value(target, template, value_index, value))
        .collect::<Result<Vec<_>, _>>()?;
    let raw_values = if let Some(sources) = source_names {
        expand_template_values(
            filename,
            timestamp,
            sources,
            numeric_values.len(),
            raw_values,
        )?
    } else {
        raw_values
    };
    let update_now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs_f64();
    let update_time = if at_style {
        let seconds = parse_time_spec(timestamp, update_now.floor() as i64)
            .map_err(|error| format!("{}: ds time: {timestamp}: {error}", filename.display()))?
            .absolute()
            .ok_or_else(|| {
                format!(
                    "{}: specifying time relative to the 'start' or 'end' makes no sense here: {timestamp}",
                    filename.display()
                )
            })?;
        UpdateTimestamp {
            seconds,
            microseconds: 0,
        }
    } else {
        parse_update_timestamp(timestamp, update_now).map_err(|_| {
            format!(
                "{}: error while parsing time in get_time_from_reading - Cannot convert '{timestamp}' to float",
                filename.display()
            )
        })?
    };
    let encoded_values = raw_values
        .iter()
        .map(|value| value.as_deref().unwrap_or("U"))
        .collect::<Vec<_>>()
        .join(":");
    Ok(format!("{}:{encoded_values}", update_time))
}

fn update_raw_value(value: &str) -> Option<String> {
    if value.eq_ignore_ascii_case("U") || value.eq_ignore_ascii_case("UNKNOWN") {
        None
    } else {
        Some(value.to_owned())
    }
}

fn daemon_numeric_value(
    target: &UpdateTarget,
    template: Option<&[String]>,
    value_index: usize,
    value: &str,
) -> Result<Option<f64>, String> {
    if let Some(parsed) = parse_rrd_update_value(value) {
        return Ok(parsed);
    }
    let data_sources = inspect_rrd(target.filename_text)
        .map(|info| info.data_sources)
        .unwrap_or_default();
    let source_index = template
        .and_then(|names| names.get(value_index))
        .and_then(|name| {
            data_sources
                .iter()
                .find(|source| source.name == *name)
                .map(|source| source.kind.as_str())
        })
        .or_else(|| {
            data_sources
                .get(value_index)
                .map(|source| source.kind.as_str())
        })
        .unwrap_or("GAUGE");
    // For DCOUNTER and DDERIVE the library decides whether the
    // text converts, so no error is raised here (update.md UP-17).
    if matches!(source_index, "DCOUNTER" | "DDERIVE") {
        return Ok(None);
    }
    Err(format!(
        "{}: Function update_pdp_prep, case DST_{source_index} - Cannot convert '{value}' to float",
        target.filename.display()
    ))
}

/// Places the values of a `--template` update at their data sources' indices.
fn expand_template_values(
    filename: &Path,
    timestamp: &str,
    sources: &TemplateSources,
    value_count: usize,
    raw_values: Vec<Option<String>>,
) -> Result<Vec<Option<String>>, Box<dyn std::error::Error>> {
    let indices = &sources.indices;
    if value_count > indices.len() {
        return Err(format!(
            "{}: found extra data on update argument: {}",
            filename.display(),
            indices.len() + 1
        )
        .into());
    }
    if value_count < indices.len() {
        return Err(format!(
            "{}: expected {} data source readings (got {}) from {timestamp}",
            filename.display(),
            indices.len(),
            value_count
        )
        .into());
    }
    let mut expanded = vec![None; sources.source_count];
    for (source_index, raw_value) in indices.iter().zip(raw_values) {
        expanded[*source_index] = raw_value;
    }
    Ok(expanded)
}

/// RRDtool prefixes per-sample update failures with the file name.
fn rrd_update_error(filename: &Path, error: rondi::StoreError) -> Box<dyn std::error::Error> {
    match error {
        rondi::StoreError::RrdTimestamp(message) | rondi::StoreError::RrdExpression(message) => {
            format!("{}: {message}", filename.display()).into()
        }
        error => error.into(),
    }
}

fn rrdtool_flushcached(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    if args.len() == 1 {
        print!(
            "RRDtool 1.11.0  Copyright by Tobias Oetiker <tobi@oetiker.ch>\n               Compiled \n\nUsage: rrdtool [options] command command_options\n* flushcached - flush cached data out to an RRD file\n\n\trrdtool flushcached filename.rrd\n\t\t[-d|--daemon <address>]\n\nRRDtool is distributed under the Terms of the GNU General\nPublic License Version 2. (www.gnu.org/copyleft/gpl.html)\n\nFor more information read the RRD manpages\n\n"
        );
        return Ok(());
    }
    const LONGOPTS: &[OptionSpec<char>] = &[OptionSpec::value("daemon", Some('d'), 'd')];
    let mut daemon = None;
    let mut options = OptionScanner::new(args.get(1..).unwrap_or_default(), LONGOPTS);
    for found in options.by_ref() {
        let found = found?;
        if found.key == 'd' {
            daemon = Some(found.text().to_owned());
        }
    }
    let files = options.operands().to_vec();
    if files.is_empty() {
        return Err(format!(
            "Usage: rrdtool {} [--daemon|-d <addr>] <file> [<file> ...]",
            args[0]
        )
        .into());
    }
    // RRDtool's daemon client reads RRDCACHED_ADDRESS only when no --daemon was
    // given, and the message prints opt_daemon with %s.
    let address = match &daemon {
        Some(address) => address.clone(),
        None => std::env::var("RRDCACHED_ADDRESS").unwrap_or_default(),
    };
    if address.is_empty() {
        return Err(format!(
            "Daemon address \"{}\" unknown. Please use the \"--daemon\" option to set an address on the command line or set the \"RRDCACHED_ADDRESS\" environment variable.",
            daemon.as_deref().unwrap_or("(null)")
        )
        .into());
    }
    let daemon = address;
    for filename in &files {
        if let Err(error) = send_rrdcached_flush(&daemon, filename) {
            if error.is::<RrdcachedConnectError>() {
                return Err(error);
            }
            // RRDtool 1.11.0 reports the number of filenames after the
            // command name, independent of the point at which flushing failed.
            let remaining = files.len().saturating_sub(1);
            let detail = if error.downcast_ref::<RrdcachedPathUnavailable>().is_some() {
                "unknown error".to_owned()
            } else if error.is::<RrdcachedReplyError>() {
                error.to_string()
            } else {
                format!("rrdcached@{daemon}: {error}")
            };
            return Err(format!(
                "Flushing of file \"{filename}\" failed: {detail}. Skipping remaining {remaining} file{}.",
                if remaining == 1 { "" } else { "s" }
            )
            .into());
        }
    }
    Ok(())
}

// Compatibility: request words are spelled as RRDtool sends them (cli.md
// CLI-86); the daemon reads them in any case.
// Provenance: black-box compatibility test.
#[cfg(unix)]
fn send_rrdcached_flush(address: &str, filename: &str) -> Result<(), Box<dyn std::error::Error>> {
    let escaped = filename.replace('\\', "\\\\").replace(' ', "\\ ");
    send_rrdcached_command(address, &format!("flush {escaped}"))?;
    Ok(())
}

#[cfg(unix)]
fn send_rrdcached_command(
    address: &str,
    command: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    if command.contains('\n') || command.contains('\r') {
        return Err("invalid rrdcached socket or filename".into());
    }
    let mut stream = connect_rrdcached(address)?;
    let command = translate_rrdcached_file_command(address, command)?;
    writeln!(stream, "{command}")?;
    let mut response = String::new();
    read_bounded_line(
        &mut std::io::BufReader::new(stream),
        &mut response,
        MAX_RRDCACHED_LINE_BYTES,
    )?;
    let response = response.trim_end();
    check_rrdcached_status(address, response)?;
    Ok(response.to_owned())
}

/// Splits a reply's status line into its status and message.
fn rrdcached_status(line: &str) -> Option<(i64, &str)> {
    let (status, message) = line.split_once(' ').unwrap_or((line, ""));
    status.parse().ok().map(|status| (status, message))
}

/// Accepts a status line of 0 and turns a negative status into the
/// daemon's error (cli.md CLI-84). Other status lines keep their text.
fn check_rrdcached_status(address: &str, line: &str) -> Result<(), Box<dyn std::error::Error>> {
    match rrdcached_status(line) {
        Some((0, _)) => Ok(()),
        Some((status, message)) if status < 0 => Err(Box::new(RrdcachedReplyError {
            address: address.to_owned(),
            message: message.to_owned(),
        })),
        _ => Err(line
            .split_once(' ')
            .map(|(_, message)| message)
            .unwrap_or(line)
            .to_owned()
            .into()),
    }
}

/// An error the daemon answered.
// Compatibility: RRDtool prints a daemon's error after the daemon's address.
// Provenance: black-box compatibility test (cli.md CLI-84).
#[derive(Debug)]
struct RrdcachedReplyError {
    address: String,
    message: String,
}

impl std::fmt::Display for RrdcachedReplyError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "rrdcached@{}: {}", self.address, self.message)
    }
}

impl std::error::Error for RrdcachedReplyError {}

#[cfg(not(unix))]
fn send_rrdcached_command(
    _address: &str,
    _command: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    Err("rrdcached Unix socket commands are unavailable on this platform".into())
}

#[cfg(not(unix))]
fn send_rrdcached_flush(_address: &str, _filename: &str) -> Result<(), Box<dyn std::error::Error>> {
    Err("rrdcached Unix socket flushes are unavailable on this platform".into())
}

#[cfg(unix)]
fn send_rrdcached_update_on_stream(
    mut stream: impl std::io::Write + std::io::Read,
    address: &str,
    filename: &std::path::Path,
    samples: &[String],
) -> Result<(), Box<dyn std::error::Error>> {
    let filename = filename.to_string_lossy();
    if filename.contains(['\n', '\r', '\0']) {
        return Err("rrdtool update: invalid rrdcached socket or filename".into());
    }
    writeln!(
        stream,
        "update {} {}",
        escape_rrdcached_field(&filename),
        samples.join(" ")
    )?;
    let mut response = String::new();
    read_bounded_line(
        &mut std::io::BufReader::new(stream),
        &mut response,
        MAX_RRDCACHED_LINE_BYTES,
    )?;
    check_rrdcached_status(address, response.trim_end())
}

fn format_rrd_scientific(value: f64) -> String {
    if !value.is_finite() {
        return value.to_string();
    }
    let scientific = format!("{value:.10e}");
    let (mantissa, exponent) = scientific
        .split_once('e')
        .expect("scientific notation has e");
    format!(
        "{mantissa}e{:+03}",
        exponent.parse::<i32>().expect("valid scientific exponent")
    )
}

fn rrdtool_last(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    if args.len() == 1 {
        print!("{}", rrdtool_last_help());
        return Ok(());
    }
    const LONGOPTS: &[OptionSpec<char>] = &[OptionSpec::value("daemon", Some('d'), 'd')];
    let mut daemon = None::<String>;
    let mut options = OptionScanner::new(args.get(1..).unwrap_or_default(), LONGOPTS);
    for found in options.by_ref() {
        let found = found?;
        if found.key == 'd' {
            daemon = Some(found.text().to_owned());
        }
    }
    let [filename] = options.operands() else {
        return Err(format!("Usage: rrdtool {} [--daemon|-d <addr>] <file>", args[0]).into());
    };
    let mut unreachable = None;
    if let Some(address) = daemon_address(daemon) {
        let command = format!("last {}", escape_rrdcached_field(filename));
        match daemon_reply(rrdcached_time_value(&address, &command))? {
            DaemonReply::Answered(timestamp) => {
                println!("{timestamp}");
                return Ok(());
            }
            DaemonReply::Unreachable(message) => unreachable = Some(message),
        }
    }
    let local = inspect_rrd(filename).map(|info| println!("{}", info.last_update));
    after_fallback(unreachable, local)
}

fn rrdtool_last_help() -> &'static str {
    "RRDtool 1.11.0  Copyright by Tobias Oetiker <tobi@oetiker.ch>\n               Compiled \n\nUsage: rrdtool [options] command command_options\n* last - show last update time for RRD\n\n\trrdtool last filename.rrd\n\t\t[--daemon|-d address]\n\nRRDtool is distributed under the Terms of the GNU General\nPublic License Version 2. (www.gnu.org/copyleft/gpl.html)\n\nFor more information read the RRD manpages\n\n"
}

fn rrdtool_lastupdate(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    if args.len() == 1 {
        print_rrdtool_help("lastupdate");
        return Ok(());
    }
    const LONGOPTS: &[OptionSpec<char>] = &[OptionSpec::value("daemon", Some('d'), 'd')];
    let mut daemon = None::<String>;
    let mut options = OptionScanner::new(args.get(1..).unwrap_or_default(), LONGOPTS);
    for found in options.by_ref() {
        let found = found?;
        if found.key == 'd' {
            daemon = Some(found.text().to_owned());
        }
    }
    let [filename] = options.operands() else {
        return Err(format!("Usage: rrdtool {} [--daemon|-d <addr>] <file>", args[0]).into());
    };
    let mut unreachable = None;
    if let Some(address) = daemon_address(daemon)
        && let DaemonReply::Unreachable(message) =
            daemon_reply(send_rrdcached_flush(&address, filename))?
    {
        unreachable = Some(message);
    }
    after_fallback(unreachable, print_lastupdate(filename))
}

/// Prints the `lastupdate` lines of a file.
fn print_lastupdate(filename: &str) -> Result<(), Box<dyn std::error::Error>> {
    ensure_rrd_file_exists(std::path::Path::new(filename))?;
    let info = inspect_rrd(filename)?;
    // RRDtool prints the names and last_ds text with %s, byte for byte.
    let mut out = Vec::new();
    for source in &info.data_sources {
        out.push(b' ');
        out.extend_from_slice(&source.raw_name);
    }
    write!(out, "\n\n{:>10}:", info.last_update)?;
    for source in &info.data_sources {
        out.push(b' ');
        out.extend_from_slice(&source.raw_last_value);
    }
    out.push(b'\n');
    std::io::stdout().write_all(&out)?;
    Ok(())
}

fn rrdtool_first(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    if args.len() == 1 {
        print_rrdtool_help("first");
        return Ok(());
    }
    const LONGOPTS: &[OptionSpec<char>] = &[
        OptionSpec::value("rraindex", None, 'i'),
        OptionSpec::value("daemon", Some('d'), 'd'),
    ];
    let mut archive_index = 0_i32;
    let mut daemon = None::<String>;
    let mut options = OptionScanner::new(args.get(1..).unwrap_or_default(), LONGOPTS);
    for found in options.by_ref() {
        let found = found?;
        match found.key {
            'i' => {
                // RRDtool stores strtol(optarg, &endptr, 0) in an int.
                archive_index = rondi::c_strtol(found.text(), 0).0 as i32;
                if archive_index < 0 {
                    return Err("invalid rraindex number".into());
                }
            }
            'd' => daemon = Some(found.text().to_owned()),
            _ => {}
        }
    }
    let Some(filename) = options.operands().first() else {
        return Err(format!(
            "usage rrdtool {} [--rraindex number] [--daemon|-d <addr>] file.rrd",
            args[0]
        )
        .into());
    };
    let mut unreachable = None;
    if let Some(address) = daemon_address(daemon) {
        let command = format!("first {} {archive_index}", escape_rrdcached_field(filename));
        match daemon_reply(rrdcached_time_value(&address, &command))? {
            DaemonReply::Answered(timestamp) => {
                println!("{timestamp}");
                return Ok(());
            }
            DaemonReply::Unreachable(message) => unreachable = Some(message),
        }
    }
    let local = first_rrd_time(filename, archive_index as usize)
        .map(|time| println!("{time}"))
        .map_err(Into::into);
    after_fallback(unreachable, local)
}

fn rrdtool_info(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    if args.len() == 1 {
        print_rrdtool_help("info");
        return Ok(());
    }
    const LONGOPTS: &[OptionSpec<char>] = &[
        OptionSpec::value("daemon", Some('d'), 'd'),
        OptionSpec::flag("noflush", Some('F'), 'F'),
    ];
    let mut daemon = None::<String>;
    let mut noflush = false;
    let mut options = OptionScanner::new(args.get(1..).unwrap_or_default(), LONGOPTS);
    for found in options.by_ref() {
        let found = found?;
        match found.key {
            'd' => daemon = Some(found.text().to_owned()),
            'F' => noflush = true,
            _ => {}
        }
    }
    let [filename] = options.operands() else {
        return Err(format!(
            "Usage: rrdtool {} [--daemon |-d <addr> [--noflush|-F]] <file>",
            args[0]
        )
        .into());
    };
    let mut unreachable = None;
    if let Some(address) = daemon_address(daemon) {
        // Compatibility: the daemon flushes the file unless --noflush is
        // given and then answers INFO, whose fields are printed.
        // Provenance: black-box compatibility test (cli.md CLI-83).
        let flushed = if noflush {
            Ok(())
        } else {
            send_rrdcached_flush(&address, filename)
        };
        let info = flushed.and_then(|()| {
            let command = format!("info {}", escape_rrdcached_field(filename));
            send_rrdcached_multiline_command(&address, &command)
        });
        match daemon_reply(info)? {
            DaemonReply::Answered(body) => return print_daemon_info(&body),
            DaemonReply::Unreachable(message) => unreachable = Some(message),
        }
    }
    after_fallback(unreachable, print_info(filename))
}

/// Prints an INFO reply's `<key> <type> <value>` lines as `info` prints a
/// file's fields: type 0 like `%0.10e` (or `NaN`), type 1 as an unsigned
/// number and type 2 quoted (rrdcached.md RC-60, cli.md CLI-83).
fn print_daemon_info(body: &str) -> Result<(), Box<dyn std::error::Error>> {
    // Compatibility: a type-0 value is read with the locale's strtod and
    // printed with its decimal point, so under a comma locale the daemon's
    // `5.0e-01` reads as 5 and prints as `5,0000000000e+00`.
    // Provenance: black-box; docs/compatibility/cli.md CLI-49, CLI-83.
    let point = print_format::locale_decimal_point();
    let mut out = Vec::new();
    for line in body.lines() {
        let mut fields = line.splitn(3, ' ');
        let key = fields.next().unwrap_or_default();
        let kind = rondi::c_strtol(fields.next().unwrap_or_default(), 10).0;
        let value = fields.next().unwrap_or_default();
        match kind {
            0 => writeln!(
                out,
                "{key} = {}",
                format_info_float(c_strtod(value), &point)
            )?,
            // strtoul: a negative number wraps around.
            1 => writeln!(out, "{key} = {}", c_strtoul(value))?,
            2 => writeln!(out, "{key} = \"{value}\"")?,
            _ => return Err(format!("rrdc_info: Unsupported info type {kind}").into()),
        }
    }
    std::io::stdout().write_all(&out)?;
    Ok(())
}

/// The C library's `strtoul` in base 10: a negative number wraps around and
/// a value past the range saturates.
fn c_strtoul(text: &str) -> u64 {
    let text = text.trim_start();
    let (negative, digits) = match text.as_bytes().first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    let mut value = 0_u64;
    for digit in digits.bytes().take_while(u8::is_ascii_digit) {
        match value
            .checked_mul(10)
            .and_then(|value| value.checked_add(u64::from(digit - b'0')))
        {
            Some(next) => value = next,
            None => return u64::MAX,
        }
    }
    if negative {
        value.wrapping_neg()
    } else {
        value
    }
}

/// The C library's `strtod`, which also reads hexadecimal numbers.
fn c_strtod(text: &str) -> f64 {
    let Ok(text) = std::ffi::CString::new(text) else {
        return 0.0;
    };
    // SAFETY: `text` is a NUL-terminated string that outlives the call, and
    // a null end pointer is allowed.
    unsafe { libc::strtod(text.as_ptr(), std::ptr::null_mut()) }
}

/// Prints the `info` listing of a file.
fn print_info(filename: &str) -> Result<(), Box<dyn std::error::Error>> {
    ensure_rrd_file_exists(std::path::Path::new(filename))?;
    let info = inspect_rrd(filename)?;
    // info prints a DS or RRA whose name the type or consolidation function check
    // rejects through its default branch and reports the error afterwards.
    if info.archives.iter().any(|archive| {
        !matches!(
            archive.consolidation.as_str(),
            "AVERAGE" | "MIN" | "MAX" | "LAST"
        ) && rondi::cf_conv_error(&archive.raw_consolidation).is_none()
            && rondi::holt_winters::Role::from_cf(&archive.raw_consolidation).is_none()
    }) {
        return Err("rrdtool info output for this consolidation type is not implemented".into());
    }
    // RRDtool's info output writes names and strings with %s, byte for byte.
    let mut out = Vec::new();
    // Compatibility: floating point values use the numeric locale's decimal
    // separator. Provenance: black-box; docs/compatibility/cli.md CLI-49.
    let point = print_format::locale_decimal_point();
    writeln!(out, "filename = \"{filename}\"")?;
    writeln!(out, "rrd_version = \"{}\"", info.version)?;
    writeln!(out, "step = {}", info.step)?;
    writeln!(out, "last_update = {}", info.last_update)?;
    writeln!(out, "header_size = {}", info.header_size)?;
    for (index, source) in info.data_sources.iter().enumerate() {
        let key = |out: &mut Vec<u8>, field: &str| {
            out.extend_from_slice(b"ds[");
            out.extend_from_slice(&source.raw_name);
            out.extend_from_slice(b"].");
            out.extend_from_slice(field.as_bytes());
            out.extend_from_slice(b" = ");
        };
        let quoted = |out: &mut Vec<u8>, field: &str, value: &[u8]| {
            key(out, field);
            out.push(b'"');
            out.extend_from_slice(value);
            out.extend_from_slice(b"\"\n");
        };
        key(&mut out, "index");
        writeln!(out, "{index}")?;
        quoted(&mut out, "type", &source.raw_kind);
        if let Some(cdef) = &source.cdef {
            // CP-9: a computed source shows its expression instead of the
            // heartbeat and bounds.
            quoted(&mut out, "cdef", cdef);
        } else {
            key(&mut out, "minimal_heartbeat");
            writeln!(out, "{}", source.heartbeat)?;
            key(&mut out, "min");
            writeln!(out, "{}", format_info_value(source.minimum, &point))?;
            key(&mut out, "max");
            writeln!(out, "{}", format_info_value(source.maximum, &point))?;
        }
        quoted(&mut out, "last_ds", &source.raw_last_value);
        key(&mut out, "value");
        writeln!(out, "{}", format_info_float(source.pdp_value, &point))?;
        key(&mut out, "unknown_sec");
        writeln!(out, "{}", source.unknown_seconds)?;
    }
    for (index, archive) in info.archives.iter().enumerate() {
        write!(out, "rra[{index}].cf = \"")?;
        out.extend_from_slice(&archive.raw_consolidation);
        out.extend_from_slice(b"\"\n");
        writeln!(out, "rra[{index}].rows = {}", archive.rows)?;
        writeln!(out, "rra[{index}].cur_row = {}", archive.current_row)?;
        writeln!(out, "rra[{index}].pdp_per_row = {}", archive.pdp_per_row)?;
        // Compatibility: a Holt-Winters archive prints its own parameter and
        // CDP keys instead of xff and the classic CDP lines.
        // Provenance: specification (docs/compatibility/holt-winters.md HW-3).
        if let Some(fields) = rondi::holt_winters::info_fields(archive, &info.version)? {
            for (key, value) in fields {
                write!(out, "rra[{index}].{key} = ")?;
                match value {
                    rondi::holt_winters::InfoValue::Float(v) => {
                        write!(out, "{}", format_info_float(v, &point))?;
                    }
                    rondi::holt_winters::InfoValue::Uint(v) => write!(out, "{v}")?,
                    // `info` quotes strings; rrdcached's INFO does not.
                    rondi::holt_winters::InfoValue::Text(t) => {
                        out.push(b'"');
                        out.extend_from_slice(&t);
                        out.push(b'"');
                    }
                }
                out.push(b'\n');
            }
            continue;
        }
        writeln!(
            out,
            "rra[{index}].xff = {}",
            format_info_float(archive.xff, &point)
        )?;
        for (ds_index, prep) in archive.cdp_prep.iter().enumerate() {
            writeln!(
                out,
                "rra[{index}].cdp_prep[{ds_index}].value = {}",
                format_info_float(prep.value, &point)
            )?;
            writeln!(
                out,
                "rra[{index}].cdp_prep[{ds_index}].unknown_datapoints = {}",
                prep.unknown_datapoints
            )?;
        }
    }
    std::io::stdout().write_all(&out)?;
    match rondi::rrd_name_error(&info) {
        Some(message) => Err(RawMessage(message).into()),
        None => Ok(()),
    }
}

fn rrdtool_dump(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    if args.len() == 1 {
        print_rrdtool_help("dump");
        return Ok(());
    }
    const LONGOPTS: &[OptionSpec<char>] = &[
        OptionSpec::value("daemon", Some('d'), 'd'),
        OptionSpec::value("header", Some('h'), 'h'),
        OptionSpec::flag("no-header", Some('n'), 'n'),
    ];
    let usage = format!(
        "usage rrdtool {} [--header|-h {{none,xsd,dtd}}]\n[--no-header|-n]\n[--daemon|-d address]\nfile.rrd [file.xml]",
        args[0]
    );
    let mut header = RrdDumpHeader::Dtd;
    let mut daemon = None::<String>;
    let mut options = OptionScanner::new(args.get(1..).unwrap_or_default(), LONGOPTS);
    for found in options.by_ref() {
        let Ok(found) = found else {
            return Err(usage.into());
        };
        match found.key {
            'd' => daemon = Some(found.text().to_owned()),
            'n' => header = RrdDumpHeader::None,
            // parse_opt_xmlheader returns -1 for other words, which
            // RRDtool's dump writes like "none".
            'h' => {
                header = match found.text() {
                    "dtd" => RrdDumpHeader::Dtd,
                    "xsd" => RrdDumpHeader::Xsd,
                    _ => RrdDumpHeader::None,
                };
            }
            _ => return Err(usage.into()),
        }
    }
    let positional = options.operands().to_vec();
    if !(1..=2).contains(&positional.len()) {
        return Err(usage.into());
    }
    let mut unreachable = None;
    if let Some(address) = daemon_address(daemon) {
        let dumped = send_rrdcached_flush(&address, &positional[0])
            .and_then(|()| dump_through_daemon(&address, &positional, header));
        match daemon_reply(dumped)? {
            DaemonReply::Answered(()) => return Ok(()),
            DaemonReply::Unreachable(message) => unreachable = Some(message),
        }
    }
    after_fallback(unreachable, dump_file(&positional, header))
}

/// Writes the document the daemon's DUMP sends.
// Compatibility: the request names the header (`dtd`, `xsd` or `none`) and
// everything the daemon sends until it closes the connection is the
// document. A reply that starts with a status line is an error; on
// standard output that line is printed first, and an output file is not
// created.
// Provenance: black-box compatibility test (cli.md CLI-83).
fn dump_through_daemon(
    address: &str,
    positional: &[String],
    header: RrdDumpHeader,
) -> Result<(), Box<dyn std::error::Error>> {
    let word = match header {
        RrdDumpHeader::Dtd => "dtd",
        RrdDumpHeader::Xsd => "xsd",
        RrdDumpHeader::None => "none",
    };
    let mut stream = connect_rrdcached(address)?;
    let command = format!("dump {} {word}", escape_rrdcached_field(&positional[0]));
    let command = translate_rrdcached_file_command(address, &command)?;
    writeln!(stream, "{command}")?;
    let mut reader = std::io::BufReader::new(stream);
    let mut first = Vec::new();
    (&mut reader)
        .take(MAX_RRDCACHED_LINE_BYTES as u64)
        .read_until(b'\n', &mut first)?;
    let first_text = String::from_utf8_lossy(&first);
    let first_text = first_text.trim_end_matches(['\n', '\r']);
    if rrdcached_status(first_text).is_some() {
        if positional.len() == 1 {
            std::io::stdout().write_all(&first)?;
        }
        return Err(format!("rrdc_dump: failed to dump: {first_text}").into());
    }
    let Some(output) = positional.get(1) else {
        let mut out = std::io::BufWriter::new(std::io::stdout().lock());
        out.write_all(&first)?;
        std::io::copy(&mut reader, &mut out)?;
        out.flush()?;
        return Ok(());
    };
    let Ok(file) = open_output(output) else {
        // As for a local dump, a failed open reports nothing (DU-13).
        return Ok(());
    };
    // Rondi policy (COMPATIBILITY_DEFECTS.md ID-004), as for a local dump.
    if is_same_regular_file(std::path::Path::new(&positional[0]), &file) {
        return Err(format!(
            "refusing to write the dump over its input '{}'",
            positional[0]
        )
        .into());
    }
    let file =
        truncate_output(file).map_err(|error| format!("error writing output file: {error}"))?;
    let mut out = TrackedWriter {
        inner: std::io::BufWriter::new(file),
        failed: None,
    };
    let copied = out
        .write_all(&first)
        .and_then(|()| std::io::copy(&mut reader, &mut out).map(drop))
        .and_then(|()| out.flush());
    if let Some(errno) = out.failed {
        return Err(format!("error writing output file: {}", system_error_text(errno)).into());
    }
    copied?;
    Ok(())
}

/// Writes the dump of `positional[0]` to `positional[1]` or standard output.
fn dump_file(
    positional: &[String],
    header: RrdDumpHeader,
) -> Result<(), Box<dyn std::error::Error>> {
    let input = std::path::Path::new(&positional[0]);
    let dump = if let Some(output) = positional.get(1) {
        // Compatibility: the output file is opened and emptied before the
        // input is read, and removed again when the input cannot be read.
        // Provenance: black-box; dump.md DU-13.
        let Ok(file) = open_output(output) else {
            // RRDtool's dump returns -1 from a failed fopen without setting
            // an error, so rrdtool reports nothing and exits 0.
            return Ok(());
        };
        // Rondi policy: the dump is streamed from the input, so an output
        // that is the input file itself, under any name, is refused before
        // it is emptied (COMPATIBILITY_DEFECTS.md ID-004).
        if is_same_regular_file(input, &file) {
            return Err(format!(
                "refusing to write the dump over its input '{}'",
                positional[0]
            )
            .into());
        }
        let file =
            truncate_output(file).map_err(|error| format!("error writing output file: {error}"))?;
        let mut dump = match open_dump_input(input) {
            Ok(dump) => dump,
            Err(error) => {
                // Rondi policy: a device such as /dev/null is never removed,
                // even by root; a link to one is (COMPATIBILITY_DEFECTS.md
                // ID-004).
                if !names_device(std::path::Path::new(output)) {
                    let _ = std::fs::remove_file(output);
                }
                return Err(error);
            }
        };
        let mut out = TrackedWriter {
            inner: std::io::BufWriter::new(file),
            failed: None,
        };
        let written = dump.write_to(header, &mut out);
        if let Some(errno) = out.failed {
            return Err(format!("error writing output file: {}", system_error_text(errno)).into());
        }
        written?;
        dump
    } else {
        let mut dump = open_dump_input(input)?;
        let mut out = std::io::BufWriter::new(std::io::stdout().lock());
        dump.write_to(header, &mut out)?;
        dump
    };
    // The whole document is written before the error an unknown DS type or
    // consolidation function leaves behind (DU-13).
    match dump.name_error() {
        Some(message) => Err(RawMessage(message.to_vec()).into()),
        None => Ok(()),
    }
}

/// Opens and checks the input of `dump` (open.md).
fn open_dump_input(input: &std::path::Path) -> Result<rondi::RrdDump, Box<dyn std::error::Error>> {
    ensure_rrd_file_exists(input)?;
    Ok(rondi::RrdDump::open_path(input)?)
}

/// Whether `path` itself, not what a symbolic link there points to, is a
/// character or block device.
fn names_device(path: &std::path::Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        std::fs::symlink_metadata(path).is_ok_and(|metadata| {
            metadata.file_type().is_char_device() || metadata.file_type().is_block_device()
        })
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        false
    }
}

/// Whether `file` is the regular file `path` names, through any symbolic
/// or hard link.
fn is_same_regular_file(path: &std::path::Path, file: &std::fs::File) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        match (std::fs::metadata(path), file.metadata()) {
            (Ok(named), Ok(opened)) => {
                opened.is_file() && named.dev() == opened.dev() && named.ino() == opened.ino()
            }
            _ => false,
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (path, file);
        false
    }
}

fn rrdtool_restore(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    if args.len() == 1 {
        print_rrdtool_help("restore");
        return Ok(());
    }
    // Upstream keeps both flags in file statics that
    // nothing resets, so in pipe mode they stay set for later restores.
    static RANGE_CHECK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    static FORCE_OVERWRITE: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);
    const LONGOPTS: &[OptionSpec<char>] = &[
        OptionSpec::flag("range-check", Some('r'), 'r'),
        OptionSpec::flag("force-overwrite", Some('f'), 'f'),
    ];
    let mut options = OptionScanner::new(args.get(1..).unwrap_or_default(), LONGOPTS);
    for found in options.by_ref() {
        let found = found?;
        match found.key {
            'r' => {
                RANGE_CHECK.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            'f' => {
                FORCE_OVERWRITE.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            _ => {}
        }
    }
    let positional = options.operands();
    if positional.len() != 2 {
        return Err(format!(
            "usage rrdtool {} [--range-check|-r] [--force-overwrite|-f] file.xml file.rrd",
            args[0]
        )
        .into());
    }
    let range_check = RANGE_CHECK.load(std::sync::atomic::Ordering::Relaxed);
    let force_overwrite = FORCE_OVERWRITE.load(std::sync::atomic::Ordering::Relaxed);
    // Stdin ends at the first ctrl-Z and silences
    // libxml2's error printing for the rest of the process, as
    // xmlSetGenericErrorFunc does upstream.
    static XML_ERRORS_SILENCED: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);
    let xml = if positional[0] == "-" {
        XML_ERRORS_SILENCED.store(true, std::sync::atomic::Ordering::Relaxed);
        let mut xml = Vec::new();
        std::io::stdin().read_to_end(&mut xml)?;
        if let Some(end) = xml.iter().position(|byte| *byte == 0x1a) {
            xml.truncate(end);
        }
        xml
    } else {
        std::fs::read(&positional[0])
            .map_err(|_| format!("Could not create xml reader for: {}", positional[0]))?
    };
    let input = if positional[0] == "-" {
        rondi::RestoreInput::Stdin(&xml)
    } else {
        rondi::RestoreInput::File {
            name: &positional[0],
            xml: &xml,
        }
    };
    let mut stderr = std::io::stderr();
    let mut sink = std::io::sink();
    let diagnostics: &mut dyn std::io::Write =
        if XML_ERRORS_SILENCED.load(std::sync::atomic::Ordering::Relaxed) {
            &mut sink
        } else {
            &mut stderr
        };
    rondi::restore_rrd_input(
        input,
        &positional[1],
        force_overwrite,
        range_check,
        diagnostics,
    )?;
    Ok(())
}

fn rrdtool_tune(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    if args.len() == 1 {
        print_rrdtool_help("tune");
        return Ok(());
    }
    // RRDtool's tune reads only --daemon in a first pass that
    // ignores errors; RRDtool's tune then applies every option in order.
    const LONGOPTS: &[OptionSpec<char>] = &[
        OptionSpec::value("heartbeat", Some('h'), 'h'),
        OptionSpec::value("minimum", Some('i'), 'i'),
        OptionSpec::value("maximum", Some('a'), 'a'),
        OptionSpec::value("data-source-type", Some('d'), 'd'),
        OptionSpec::value("data-source-rename", Some('r'), 'r'),
        OptionSpec::value("deltapos", Some('p'), 'p'),
        OptionSpec::value("deltaneg", Some('n'), 'n'),
        OptionSpec::value("window-length", Some('w'), 'w'),
        OptionSpec::value("failure-threshold", Some('f'), 'f'),
        OptionSpec::value("alpha", Some('x'), 'x'),
        OptionSpec::value("beta", Some('y'), 'y'),
        OptionSpec::value("gamma", Some('z'), 'z'),
        OptionSpec::value("gamma-deviation", Some('v'), 'v'),
        OptionSpec::value("smoothing-window", Some('s'), 's'),
        OptionSpec::value("smoothing-window-deviation", Some('S'), 'S'),
        OptionSpec::value("aberrant-reset", Some('b'), 'b'),
        OptionSpec::value("step", Some('t'), 't'),
        OptionSpec::value("daemon", Some('D'), 'D'),
    ];
    let mut first_pass = OptionScanner::new(args.get(1..).unwrap_or_default(), LONGOPTS);
    let daemon_address = tune_first_pass(&mut first_pass);
    let mut operands = first_pass.operands().to_vec();
    // Compatibility: a long option left without its value at the end also
    // drops the last operand before it, so `tune a.rrd --heartbeat`
    // reports a missing file name while `tune a.rrd b.rrd --heartbeat`
    // reports the missing value.
    // Provenance: black-box compatibility test (CLI-31, cli-truncate-006
    // to -011).
    if first_pass.has_dangling_long() {
        operands.pop();
    }
    let Some(filename) = operands.first().cloned() else {
        return Err("missing file name".into());
    };
    if let Some(address) = daemon_address
        .or_else(|| std::env::var("RRDCACHED_ADDRESS").ok())
        .filter(|address| !address.is_empty())
    {
        return tune_through_daemon(&address, &filename, &tune_daemon_words(&first_pass));
    }
    ensure_rrd_file_exists(std::path::Path::new(&filename))?;
    // Compatibility: every option and structure word reads the file in the
    // layout it had when the command opened it, even after `-s` or `-S`
    // raised a version 0001 or 0002 file to 0004.
    // Provenance: black-box; docs/compatibility/holt-winters.md HW-34b.
    let layout = rondi::TuneLayout::of(&rondi::inspect_rrd_file(&filename)?);
    // --step feeds handle_modify's stretch.
    let mut state = TuneState {
        newstep: -1,
        layout,
    };
    // The second pass sees the options before the operands, so a trailing
    // short option without a value takes the file name as its value there.
    let second_words = first_pass.rearranged();
    let mut options = OptionScanner::new(&second_words, LONGOPTS);
    // RRDtool's tune edits the header through the file mapping, so settings
    // applied before a failing option stay written.
    let applied = apply_tune_options(&mut options, &filename, &mut state);
    applied?;

    // Only reached when an option consumed the file name.
    if options.operands().is_empty() {
        print_tune_data_sources(&filename, layout)?;
    }

    // The words after the file name are all classified and parsed before
    // anything changes (docs/compatibility/tune-modify.md, TM-8 to TM-13).
    let mut structure_ops = Vec::new();
    for argument in options.operands().get(1..).unwrap_or_default() {
        structure_ops.push(rondi::RrdStructureOp::parse(argument)?);
    }
    if !structure_ops.is_empty() {
        rondi::modify_rrd_file(&filename, &structure_ops, state.newstep, layout)?;
    }
    Ok(())
}

/// What `tune` collects while it reads its options.
struct TuneState {
    newstep: libc::c_int,
    /// The layout the file was first read with (HW-34b).
    layout: rondi::TuneLayout,
}

/// Reads `--daemon`; the second pass reports option errors.
fn tune_first_pass(first_pass: &mut OptionScanner<'_, char>) -> Option<String> {
    let mut daemon_address = None::<String>;
    for found in first_pass.by_ref().flatten() {
        if found.key == 'D' {
            daemon_address = Some(found.text().to_owned());
        }
    }
    daemon_address
}

/// The argument vector `tune` sends after its name: the words as the first
/// pass rearranged them, options first (RC-93).
// Compatibility: a long option left without its value at the end goes after
// the other options and the last operand is not sent, so the daemon reads
// the first operand as its value. Provenance: black-box compatibility test.
// Rondi policy (RC-93): the count covers only the words sent, where the
// reference also counts the operand it leaves out.
fn tune_daemon_words(first_pass: &OptionScanner<'_, char>) -> Vec<String> {
    let mut words = first_pass.rearranged();
    if first_pass.has_dangling_long() {
        let operands = first_pass.operands().len();
        let dangling = words.pop().unwrap_or_default();
        let at = words.len() - operands;
        words.insert(at, dangling);
        words.pop();
    }
    words
}

// Compatibility: the file is flushed, the argument vector is sent as
// `tune <file> <count> tune <words...>` and the file is forgotten; only a
// failed connection or the TUNE reply's error fails the command, as
// `Cannot connect to daemon` or `rrdcached@<address>: <message>` (RC-93).
// Provenance: black-box compatibility test.
fn tune_through_daemon(
    address: &str,
    filename: &str,
    words: &[String],
) -> Result<(), Box<dyn std::error::Error>> {
    let escaped_filename = escape_rrdcached_field(filename);
    let flushed = send_rrdcached_command(address, &format!("flush {escaped_filename}"));
    if flushed.is_err_and(|error| error.is::<RrdcachedConnectError>()) {
        return Err("Cannot connect to daemon".into());
    }
    let mut fields = vec![
        "tune".to_owned(),
        filename.to_owned(),
        (words.len() + 1).to_string(),
        "tune".to_owned(),
    ];
    fields.extend_from_slice(words);
    let command = fields
        .iter()
        .map(|field| escape_rrdcached_field(field))
        .collect::<Vec<_>>()
        .join(" ");
    let tuned = send_rrdcached_command(address, &command);
    let _ = send_rrdcached_command(address, &format!("forget {escaped_filename}"));
    match tuned {
        Ok(_) => Ok(()),
        Err(error) if error.is::<RrdcachedConnectError>() => Err("Cannot connect to daemon".into()),
        Err(error) if error.is::<RrdcachedReplyError>() => Err(error),
        Err(error) => Err(format!("rrdcached@{address}: {error}").into()),
    }
}

/// Applies the options in order, each to the file as the earlier ones left
/// it, so settings before a failing option stay written (TH-1, TH-2).
fn apply_tune_options(
    options: &mut OptionScanner<'_, char>,
    filename: &str,
    state: &mut TuneState,
) -> Result<(), Box<dyn std::error::Error>> {
    let path = std::path::Path::new(filename);
    let layout = state.layout;
    let header = |option| rondi::tune_header(path, &[option], layout);
    for found in options.by_ref() {
        let found = found?;
        let value = found.text().to_owned();
        match found.key {
            'h' => header(rondi::HeaderOption::Heartbeat(value))?,
            'i' => header(rondi::HeaderOption::Minimum(value))?,
            'a' => header(rondi::HeaderOption::Maximum(value))?,
            'd' => header(rondi::HeaderOption::DataSourceType(value))?,
            'r' => header(rondi::HeaderOption::Rename(value))?,
            kind @ ('x' | 'y' | 'z' | 'v' | 's' | 'S' | 'p' | 'n' | 'w' | 'f') => {
                rondi::tune_holt_winters(path, &[tune_holt_winters_option(kind, &value)], layout)?;
            }
            'b' => {
                // The name is looked up after the earlier renames (HW-35).
                let info = layout.inspect_path(path)?;
                let source = rondi::find_data_source(&info, &value)?;
                rondi::tune_holt_winters(
                    path,
                    &[rondi::HwTuneOption::AberrantReset(source)],
                    layout,
                )?;
            }
            't' => state.newstep = cparse::atoi(&value),
            _ => {}
        }
    }
    Ok(())
}

fn tune_holt_winters_option(kind: char, value: &str) -> rondi::HwTuneOption {
    use rondi::HwTuneOption as O;
    let text = value.to_owned();
    match kind {
        'x' => O::Alpha(text),
        'y' => O::Beta(text),
        'z' => O::Gamma(text),
        'v' => O::GammaDeviation(text),
        's' => O::SmoothingWindow(text),
        'S' => O::SmoothingWindowDeviation(text),
        'p' => O::DeltaPos(text),
        'n' => O::DeltaNeg(text),
        'w' => O::WindowLength(text),
        _ => O::FailureThreshold(text),
    }
}

fn print_tune_data_sources(
    filename: &str,
    layout: rondi::TuneLayout,
) -> Result<(), Box<dyn std::error::Error>> {
    for source in layout
        .inspect_path(std::path::Path::new(filename))?
        .data_sources
    {
        if source.kind == "COMPUTE" {
            return Err("rrdtool tune output for COMPUTE data sources is not implemented".into());
        }
        // An unknown bound is DNAN, whose sign bit is set on x86_64,
        // where glibc prints it as -nan.
        let bound = |value: Option<f64>| c_printf_double("%1.4f", value.unwrap_or_else(rrd_nan));
        println!(
            "DS[{}] typ: {}\thbt: {}\tmin: {}\tmax: {}",
            source.name,
            source.kind,
            source.heartbeat,
            bound(source.minimum),
            bound(source.maximum)
        );
    }
    Ok(())
}

fn rrdtool_resize(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    if args.len() == 1 {
        print_rrdtool_help("resize");
        return Ok(());
    }
    // Checks run in this order: reserved name, argument count, then values.
    if args[1] == "resize.rrd" {
        return Err("resize.rrd is a reserved name".into());
    }
    if args.len() != 5 {
        return Err("wrong number of parameters".into());
    }
    let target_rra = rondi::c_strtol(&args[2], 0).0 as u64;
    let action = match args[3].as_str() {
        "GROW" => RrdResizeAction::Grow,
        "SHRINK" => RrdResizeAction::Shrink,
        _ => return Err("I can only GROW or SHRINK".into()),
    };
    let modify = rondi::c_strtol(&args[4], 0).0;
    if modify < 1 {
        return Err("Please grow or shrink with at least 1 row".into());
    }
    resize_rrd_file(
        &args[1],
        // Compatibility: the output is `resize.rrd` in the working directory,
        // and errors name it so (`Can't create 'resize.rrd': ...`).
        // Provenance: black-box; docs/compatibility/resize.md RZ-12.
        "resize.rrd",
        usize::try_from(target_rra).unwrap_or(usize::MAX),
        action,
        modify as u64,
        &mut |mut ignored| {
            // One warning pair per 8 ignored bytes (docs/compatibility/resize.md RZ-15).
            while ignored > 0 {
                let part = ignored.min(8);
                eprintln!("WARNING: ignoring last {part} bytes");
                eprintln!(
                    "WARNING: if you see this message multiple times for a single file you're in trouble"
                );
                ignored -= part;
            }
        },
    )?;
    Ok(())
}

fn rrdtool_list(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    if args.len() == 1 {
        print_rrdtool_help("list");
        return Ok(());
    }
    const LONGOPTS: &[OptionSpec<char>] = &[
        OptionSpec::value("daemon", Some('d'), 'd'),
        OptionSpec::flag("noflush", Some('F'), 'F'),
        OptionSpec::flag("recursive", Some('r'), 'r'),
    ];
    let mut recursive = false;
    let mut daemon = None;
    let mut noflush = false;
    let mut options = OptionScanner::new(args.get(1..).unwrap_or_default(), LONGOPTS);
    for found in options.by_ref() {
        let found = found?;
        match found.key {
            'd' => daemon = Some(found.text().to_owned()),
            'F' => noflush = true,
            'r' => recursive = true,
            _ => {
                return Err(format!(
                    "Usage: rrdtool {} [--daemon <addr> [--noflush]] <file>",
                    args[0]
                )
                .into());
            }
        }
    }
    let [directory] = options.operands() else {
        return Err(format!(
            "Usage: rrdtool {} [--daemon <addr> [--noflush]] [--recursive] <directory>",
            args[0]
        )
        .into());
    };
    let directory = PathBuf::from(directory);
    // An empty address means no daemon (cli.md CLI-30).
    let mut unreachable = None;
    if let Some(address) = daemon_address(daemon.clone()) {
        // Compatibility: the directory is sent as given; the daemon refuses
        // a relative one without RECURSIVE.
        // Provenance: black-box compatibility test (cli.md CLI-85).
        let path = escape_rrdcached_field(&directory.to_string_lossy());
        let command = if recursive {
            format!("list RECURSIVE {path}")
        } else {
            format!("list {path}")
        };
        let flushed = if noflush {
            Ok(String::new())
        } else {
            send_rrdcached_command(&address, "flushall")
        };
        let listed = flushed.and_then(|_| send_rrdcached_multiline_command(&address, &command));
        match daemon_reply(listed)? {
            DaemonReply::Answered(response) => {
                print!("{response}");
                return Ok(());
            }
            // Compatibility: an address given with --daemon that cannot be
            // reached is reported twice and nothing is listed; one from
            // RRDCACHED_ADDRESS is reported after the local listing.
            // Provenance: black-box compatibility test (cli.md CLI-85).
            DaemonReply::Unreachable(message) if daemon.is_some() => {
                eprintln!("Error connecting to rrdcached: {message}");
                return Err(message.into());
            }
            DaemonReply::Unreachable(message) => unreachable = Some(message),
        }
    }
    if daemon.is_some() {
        // Compatibility: an empty --daemon lists nothing and reports a
        // connection error without a reason, with status 0 (cli.md CLI-30).
        // Provenance: black-box compatibility test.
        eprintln!("Error connecting to rrdcached");
        return Ok(());
    }
    // A failed listing prints the system error text without a newline and
    // the command still succeeds.
    match frontend::list::list_local(recursive, directory.as_os_str()) {
        Ok(bytes) => std::io::Write::write_all(&mut std::io::stdout(), &bytes)?,
        Err(errno) => eprint!("{}", system_error_text(errno)),
    }
    after_fallback(unreachable, Ok(()))
}

fn escape_rrdcached_field(value: &str) -> String {
    String::from_utf8_lossy(&escape_rrdcached_bytes(value.as_bytes())).into_owned()
}

/// A file name as the daemon protocol writes it: backslashes and spaces
/// escaped.
fn escape_rrdcached_bytes(value: &[u8]) -> Vec<u8> {
    let mut escaped = Vec::with_capacity(value.len());
    for &byte in value {
        if matches!(byte, b'\\' | b' ') {
            escaped.push(b'\\');
        }
        escaped.push(byte);
    }
    escaped
}

/// Path selection can yield no path without setting an error (empty local
/// paths and a remote strip-prefix mismatch). FIRST and LAST then print -1
/// without making RRDtool's final error check fail.
#[derive(Debug)]
struct RrdcachedPathUnavailable;

impl std::fmt::Display for RrdcachedPathUnavailable {
    fn fmt(&self, _: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        Ok(())
    }
}

impl std::error::Error for RrdcachedPathUnavailable {}

/// The time a LAST or FIRST reply carries.
// Compatibility: the reply's message is read as a decimal number with any
// trailing text ignored, and as 0 when it holds no digits.
// Provenance: black-box compatibility test (cli.md CLI-84).
fn rrdcached_time_value(address: &str, command: &str) -> Result<i64, Box<dyn std::error::Error>> {
    let response = send_rrdcached_command(address, command)?;
    let message = response.split_once(' ').map_or("", |(_, message)| message);
    Ok(rondi::c_strtol(message, 10).0)
}

// The rrdcached client helpers below derive from RRDtool 1.11.0's client
// library source file, which is MIT-licensed (Copyright (C) 2008-2013 Florian octo
// Forster). See THIRD-PARTY-NOTICES.md for the copyright notice and license text.
/// Chooses the path sent to the daemon, as RRDtool 1.11.0 does. A local
/// daemon receives a canonical absolute path; a remote daemon receives its
/// own relative path after the configured literal prefix is stripped.
fn rrdcached_client_path(
    address: &str,
    filename: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    rrdcached_client_path_bytes(address.as_bytes(), filename.as_bytes())
        .map(|path| String::from_utf8_lossy(&path).into_owned())
}

/// [`rrdcached_client_path`] for an address and a file name that are bytes,
/// which `graph` and `xport` send as given.
fn rrdcached_client_path_bytes(
    address: &[u8],
    filename: &[u8],
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    if address.starts_with(b"/") || address.starts_with(b"unix:") {
        if filename.is_empty() {
            return Err(RrdcachedPathUnavailable.into());
        }
        let path_of = |bytes: &[u8]| rondi::ArgText::from_bytes(bytes).to_path();
        if let Ok(path) = std::fs::canonicalize(path_of(filename)) {
            return Ok(rondi::ArgText::from_os(path.as_os_str())
                .to_bytes()
                .into_owned());
        }
        // get_path also handles files that CREATE has not made yet. Keep
        // its last-slash rule, including its "." directory for /new.rrd.
        let slash = filename.iter().rposition(|byte| *byte == b'/');
        let directory = match slash {
            Some(index) if index > 0 => &filename[..index],
            _ => b".",
        };
        let directory = std::fs::canonicalize(path_of(directory)).map_err(|error| {
            let text = error.to_string();
            let detail = text.split(" (os error ").next().unwrap_or(&text);
            RawMessage([b"realpath(".as_slice(), filename, b"): ", detail.as_bytes()].concat())
        })?;
        let suffix = slash.map_or_else(
            || [b"/".as_slice(), filename].concat(),
            |index| filename[index..].to_vec(),
        );
        let directory = rondi::ArgText::from_os(directory.as_os_str());
        return Ok([&*directory.to_bytes(), &suffix].concat());
    }
    if filename.starts_with(b"/") {
        return match std::env::var("RRDCACHED_STRIPPATH") {
            Ok(prefix) => filename
                .strip_prefix(prefix.as_bytes())
                .map(|path| {
                    let start = path.iter().position(|byte| *byte != b'/');
                    path[start.unwrap_or(path.len())..].to_vec()
                })
                .ok_or_else(|| RrdcachedPathUnavailable.into()),
            Err(_) => Err("absolute path names not allowed when talking to a remote daemon".into()),
        };
    }
    Ok(filename.to_vec())
}

/// Rewrites the file field after connecting, preserving RRDtool's
/// connection-error precedence. LIST uses daemon-relative directory names
/// directly upstream and deliberately does not pass through get_path.
fn translate_rrdcached_file_command(
    address: &str,
    command: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let Some((verb, fields)) = command.split_once(' ') else {
        return Ok(command.to_owned());
    };
    if !matches!(
        verb.to_ascii_uppercase().as_str(),
        "CREATE" | "DUMP" | "FETCH" | "FIRST" | "FLUSH" | "FORGET" | "INFO" | "LAST" | "TUNE"
    ) {
        return Ok(command.to_owned());
    }
    let mut filename = String::new();
    let mut escaped = false;
    let mut end = fields.len();
    for (index, character) in fields.char_indices() {
        if escaped {
            filename.push(character);
            escaped = false;
        } else if character == '\\' {
            escaped = true;
        } else if character == ' ' {
            end = index;
            break;
        } else {
            filename.push(character);
        }
    }
    if escaped {
        return Err("invalid rrdcached filename escape".into());
    }
    let path = rrdcached_client_path(address, &filename)?;
    if path.contains(['\n', '\r', '\0']) {
        return Err("invalid rrdcached socket or filename".into());
    }
    Ok(format!(
        "{verb} {}{}",
        escape_rrdcached_field(&path),
        &fields[end..]
    ))
}

/// The lines of a daemon's multi-line reply as text.
fn send_rrdcached_multiline_command(
    address: &str,
    command: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let body = send_rrdcached_multiline_bytes(address, command)?;
    Ok(String::from_utf8(body)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?)
}

/// The lines of a daemon's multi-line reply after its status line, as the
/// daemon sent them.
#[cfg(unix)]
fn send_rrdcached_multiline_bytes(
    address: &str,
    command: &str,
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut stream = connect_rrdcached(address)?;
    let command = translate_rrdcached_file_command(address, command)?;
    writeln!(stream, "{command}")?;
    let mut reader = std::io::BufReader::new(stream);
    let mut header = String::new();
    read_bounded_line(&mut reader, &mut header, 1024 * 1024)?;
    if header.starts_with('-') {
        check_rrdcached_status(address, header.trim_end())?;
    }
    let count: usize = header
        .split_whitespace()
        .next()
        .ok_or("empty rrdcached LIST response")?
        .parse()?;
    const MAX_RESPONSE_BYTES: usize = 64 * 1024 * 1024;
    if count > MAX_RESPONSE_BYTES {
        return Err("rrdcached response exceeds 64 MiB limit".into());
    }
    let mut body = Vec::new();
    let mut line = Vec::new();
    for _ in 0..count {
        let remaining = MAX_RESPONSE_BYTES.saturating_sub(body.len());
        if remaining == 0 {
            return Err("rrdcached response exceeds 64 MiB limit".into());
        }
        if read_bounded_bytes(&mut reader, &mut line, remaining.min(1024 * 1024))? == 0 {
            return Err("incomplete rrdcached LIST response".into());
        }
        body.extend_from_slice(&line);
    }
    Ok(body)
}

fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    line: &mut String,
    max_bytes: usize,
) -> std::io::Result<usize> {
    line.clear();
    let mut bytes = Vec::new();
    let length = read_bounded_bytes(reader, &mut bytes, max_bytes)?;
    *line = String::from_utf8(bytes)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
    Ok(length)
}

/// Reads one line, with its line end, into `bytes`; returns its length,
/// 0 at the end of the stream.
fn read_bounded_bytes<R: BufRead>(
    reader: &mut R,
    bytes: &mut Vec<u8>,
    max_bytes: usize,
) -> std::io::Result<usize> {
    bytes.clear();
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            break;
        }
        let count = available
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(available.len(), |index| index + 1);
        if bytes.len().saturating_add(count) > max_bytes {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "rrdcached response line exceeds 1 MiB",
            ));
        }
        let complete = available[count - 1] == b'\n';
        bytes.extend_from_slice(&available[..count]);
        reader.consume(count);
        if complete {
            break;
        }
    }
    Ok(bytes.len())
}

const MAX_RRDCACHED_LINE_BYTES: usize = 1024 * 1024;

#[cfg(unix)]
trait RrdcachedStream: Read + Write {}

#[cfg(unix)]
impl<T: Read + Write> RrdcachedStream for T {}

#[cfg(unix)]
fn connect_rrdcached(
    address: &str,
) -> Result<Box<dyn RrdcachedStream>, Box<dyn std::error::Error>> {
    connect_rrdcached_bytes(address.as_bytes())
}

/// [`connect_rrdcached`] for an address that is bytes, which `graph` and
/// `xport` keep as given.
#[cfg(unix)]
fn connect_rrdcached_bytes(
    address: &[u8],
) -> Result<Box<dyn RrdcachedStream>, Box<dyn std::error::Error>> {
    open_rrdcached_stream(address).map_err(|error| {
        let detail = match error.downcast_ref::<RawMessage>() {
            Some(raw) => raw.0.clone(),
            None => {
                let text = error.to_string();
                text.split(" (os error ")
                    .next()
                    .unwrap_or("Internal error")
                    .as_bytes()
                    .to_vec()
            }
        };
        RrdcachedConnectError([b"Unable to connect to rrdcached: ".as_slice(), &detail].concat())
            .into()
    })
}

/// A failed connection, kept distinct so `flushcached` can report it without
/// the per-file wrapper, as RRDtool connects once before flushing any file.
#[derive(Debug)]
struct RrdcachedConnectError(Vec<u8>);

impl std::fmt::Display for RrdcachedConnectError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&String::from_utf8_lossy(&self.0))
    }
}

impl std::error::Error for RrdcachedConnectError {}

/// The daemon a command uses: `--daemon`, else `RRDCACHED_ADDRESS`. An empty
/// address means none (cli.md CLI-41, CLI-45, CLI-46).
fn daemon_address(option: Option<String>) -> Option<String> {
    option
        .or_else(|| std::env::var("RRDCACHED_ADDRESS").ok())
        .filter(|address| !address.is_empty())
}

/// How a daemon request ended for a command that can use the file instead.
enum DaemonReply<T> {
    Answered(T),
    /// The connection failed; the message is reported after the command
    /// has worked on the file itself (cli.md CLI-81).
    Unreachable(String),
}

/// Sorts a request's result: a failed connection is not an error yet.
fn daemon_reply<T>(
    result: Result<T, Box<dyn std::error::Error>>,
) -> Result<DaemonReply<T>, Box<dyn std::error::Error>> {
    match result {
        Ok(value) => Ok(DaemonReply::Answered(value)),
        Err(error) if error.is::<RrdcachedConnectError>() => {
            Ok(DaemonReply::Unreachable(error.to_string()))
        }
        Err(error) => Err(error),
    }
}

/// Ends a command that used the file because the daemon could not be
/// reached: its own error wins, else the connection error follows the
/// output (cli.md CLI-81, CLI-82).
fn after_fallback(
    unreachable: Option<String>,
    local: Result<(), Box<dyn std::error::Error>>,
) -> Result<(), Box<dyn std::error::Error>> {
    local?;
    match unreachable {
        Some(message) => Err(Box::new(frontend::AfterOutput(message))),
        None => Ok(()),
    }
}

/// Opens the daemon connection, as RRDtool 1.11.0 does. Only a
/// `unix:` prefix or a leading slash names a socket path; everything else,
/// including a bare host, is a network address.
#[cfg(unix)]
fn open_rrdcached_stream(
    address: &[u8],
) -> Result<Box<dyn RrdcachedStream>, Box<dyn std::error::Error>> {
    if let Some(path) = address.strip_prefix(b"unix:") {
        return Ok(Box::new(connect_rrdcached_unix(path)?));
    }
    if address.starts_with(b"/") {
        return Ok(Box::new(connect_rrdcached_unix(address)?));
    }
    let (host, port) = split_rrdcached_network_address(address)?;
    Ok(Box::new(connect_rrdcached_network(&host, &port)?))
}

/// Unix socket connect. The path is truncated to `sun_path` and the
/// whole structure goes to connect(2), so an empty or overlong path fails
/// the way the kernel reports it rather than being rejected here.
#[cfg(unix)]
fn connect_rrdcached_unix(path: &[u8]) -> std::io::Result<std::os::unix::net::UnixStream> {
    use std::os::fd::FromRawFd;

    // SAFETY: the descriptor is owned by `stream` as soon as it exists, so
    // every return closes it, and `address` is a fully initialised
    // sockaddr_un whose size is passed to connect.
    unsafe {
        let fd = libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0);
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let stream = std::os::unix::net::UnixStream::from_raw_fd(fd);
        libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
        let mut address = std::mem::zeroed::<libc::sockaddr_un>();
        address.sun_family = libc::AF_UNIX as libc::sa_family_t;
        let capacity = address.sun_path.len() - 1;
        for (slot, byte) in address
            .sun_path
            .iter_mut()
            .zip(path.iter().copied().take(capacity))
        {
            *slot = byte as libc::c_char;
        }
        let status = libc::connect(
            fd,
            std::ptr::addr_of!(address).cast::<libc::sockaddr>(),
            std::mem::size_of::<libc::sockaddr_un>() as libc::socklen_t,
        );
        if status != 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(stream)
    }
}

/// The host and service handed to getaddrinfo:
/// `[v6]` or `[v6]:port`, otherwise a split at the last colon, with port
/// 42217 when none is given.
#[cfg(unix)]
fn split_rrdcached_network_address(
    address: &[u8],
) -> Result<(Vec<u8>, Vec<u8>), Box<dyn std::error::Error>> {
    // addr_copy is NI_MAXHOST bytes including its terminator.
    const NI_MAXHOST: usize = 1025;
    const RRDCACHED_DEFAULT_PORT: &[u8] = b"42217";

    let bytes = &address[..address.len().min(NI_MAXHOST - 1)];
    let (host, port) = if let Some(rest) = bytes.strip_prefix(b"[") {
        let Some(close) = rest.iter().position(|byte| *byte == b']') else {
            return Err(RawMessage([b"malformed address: ".as_slice(), address].concat()).into());
        };
        let after = &rest[close + 1..];
        let port = match after.first() {
            None => None,
            Some(b':') => Some(&after[1..]),
            Some(_) => {
                return Err(
                    RawMessage([b"garbage after address: ".as_slice(), after].concat()).into(),
                );
            }
        };
        (&rest[..close], port)
    } else if let Some(colon) = bytes.iter().rposition(|byte| *byte == b':') {
        (&bytes[..colon], Some(&bytes[colon + 1..]))
    } else {
        (bytes, None)
    };
    Ok((
        host.to_vec(),
        port.unwrap_or(RRDCACHED_DEFAULT_PORT).to_vec(),
    ))
}

/// Network connect: try each resolved address in turn and
/// report the errno of the last failed attempt.
#[cfg(unix)]
fn connect_rrdcached_network(
    host: &[u8],
    port: &[u8],
) -> Result<std::net::TcpStream, Box<dyn std::error::Error>> {
    use std::ffi::{CStr, CString};
    use std::os::fd::FromRawFd;

    let c_host = CString::new(host)?;
    let c_port = CString::new(port)?;
    // SAFETY: getaddrinfo receives NUL-terminated strings and zeroed hints,
    // its list is only walked while alive and is freed after a successful
    // call, and each descriptor is owned by a TcpStream as soon as it
    // exists.
    unsafe {
        let mut hints = std::mem::zeroed::<libc::addrinfo>();
        hints.ai_flags = libc::AI_ADDRCONFIG;
        hints.ai_family = libc::AF_UNSPEC;
        hints.ai_socktype = libc::SOCK_STREAM;
        let mut list: *mut libc::addrinfo = std::ptr::null_mut();
        let status = libc::getaddrinfo(c_host.as_ptr(), c_port.as_ptr(), &hints, &mut list);
        if status != 0 {
            let reason = CStr::from_ptr(libc::gai_strerror(status)).to_string_lossy();
            return Err(RawMessage(
                [
                    b"failed to resolve address '".as_slice(),
                    host,
                    b"' (port ",
                    port,
                    format!("): {reason} ({status})").as_bytes(),
                ]
                .concat(),
            )
            .into());
        }
        let mut last_error = std::io::Error::from_raw_os_error(0);
        let mut entry = list;
        let mut connected = None;
        while let Some(info) = entry.as_ref() {
            entry = info.ai_next;
            let fd = libc::socket(info.ai_family, info.ai_socktype, info.ai_protocol);
            if fd < 0 {
                last_error = std::io::Error::last_os_error();
                continue;
            }
            let stream = std::net::TcpStream::from_raw_fd(fd);
            libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
            if libc::connect(fd, info.ai_addr, info.ai_addrlen) != 0 {
                last_error = std::io::Error::last_os_error();
                continue;
            }
            connected = Some(stream);
            break;
        }
        libc::freeaddrinfo(list);
        connected.ok_or_else(|| last_error.into())
    }
}

#[cfg(not(unix))]
fn send_rrdcached_multiline_bytes(
    _address: &str,
    _command: &str,
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    Err("rrdcached Unix socket commands are unavailable on this platform".into())
}

/// An `info` number as `%0.10e` with `point` as the decimal separator;
/// NaN is spelled `NaN`.
fn format_info_float(value: f64, point: &str) -> String {
    if value.is_nan() {
        "NaN".to_owned()
    } else {
        format_rrd_float(value).replacen('.', point, 1)
    }
}

fn format_info_value(value: Option<f64>, point: &str) -> String {
    format_info_float(value.unwrap_or(f64::NAN), point)
}

fn inspect_rrd(path: &str) -> Result<rondi::RrdInfo, Box<dyn std::error::Error>> {
    // Metadata inspection takes RRDtool's shared file lock and bounds reads to its header.
    Ok(rondi::inspect_rrd_file(path)?)
}

// The C library's `%0.10e`. Fetch uses it for NaN, whose spelling depends
// on the C library, and the fetch formatter is tested against it.
fn format_fetch_value(value: f64) -> String {
    let mut buffer = [0 as libc::c_char; 64];
    let length =
        unsafe { libc::snprintf(buffer.as_mut_ptr(), buffer.len(), c"%0.10e".as_ptr(), value) };
    match usize::try_from(length) {
        Ok(length) if length < buffer.len() => {
            let bytes = unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), length) };
            String::from_utf8_lossy(bytes).into_owned()
        }
        _ => format_rrd_float(value),
    }
}

fn format_rrd_float(value: f64) -> String {
    let formatted = format!("{value:0.10e}");
    let Some((mantissa, exponent)) = formatted.split_once('e') else {
        return formatted;
    };
    let exponent = exponent.parse::<i32>().unwrap_or_default();
    format!("{mantissa}e{exponent:+03}")
}

fn parse_rrd_update_value(value: &str) -> Option<Option<f64>> {
    if value.eq_ignore_ascii_case("U") || value.eq_ignore_ascii_case("UNKNOWN") {
        return Some(None);
    }
    rondi::parse_rrd_number(value).map(Some)
}

fn parse_value(value: &str) -> Result<Option<f64>, Box<dyn std::error::Error>> {
    if value.eq_ignore_ascii_case("U") || value.eq_ignore_ascii_case("UNKNOWN") {
        return Ok(None);
    }
    Ok(Some(value.parse()?))
}

fn parse_rrd_resolution(value: &str) -> Result<u64, Box<dyn std::error::Error>> {
    parse_scaled_duration_option(value, "resolution")
}

/// The duration parser with a scale of 1 and its message after `label: `.
fn parse_scaled_duration_option(
    value: &str,
    label: &str,
) -> Result<u64, Box<dyn std::error::Error>> {
    Ok(parse_rrd_scaled_duration(value, 1).map_err(|error| format!("{label}: {error}"))?)
}

async fn server_mode(
    socket: PathBuf,
    command: Command,
    locale: rondi::Locale,
) -> Result<(), Box<dyn std::error::Error>> {
    use bytes::Bytes;
    use http_body_util::{BodyExt, Full};
    use hyper::Request;
    use hyper::client::conn::http1;
    use hyper_util::rt::TokioIo;
    use tokio::net::UnixStream;
    let cat = i18n::catalog(locale);
    let (method, path, body) = match command {
        Command::Create {
            name,
            step,
            heartbeat,
            rows,
            start,
        } => (
            "POST",
            "/v1/databases".to_string(),
            serde_json::json!({"name":name,"config":{"step":step,"heartbeat":heartbeat,"rows":rows,"start":start}}),
        ),
        Command::Update {
            name,
            timestamp,
            value,
        } => (
            "POST",
            format!("/v1/databases/{name}/updates"),
            serde_json::json!({"id":format!("cli-{timestamp}-{name}"),"timestamp":timestamp,"value":parse_value(&value)?}),
        ),
        Command::Fetch { name } => (
            "GET",
            format!("/v1/databases/{name}/points"),
            serde_json::Value::Null,
        ),
        Command::Health => ("GET", "/v1/health".to_string(), serde_json::Value::Null),
        Command::Server { .. } => return Err(cat.native_err_server_client_request.into()),
    };
    let stream = UnixStream::connect(socket).await?;
    let encoded = if body.is_null() {
        Vec::new()
    } else {
        serde_json::to_vec(&body)?
    };
    let (mut sender, connection) = http1::handshake(TokioIo::new(stream)).await?;
    tokio::spawn(async move {
        let _ = connection.await;
    });
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header(hyper::header::HOST, "localhost")
        .header(hyper::header::CONTENT_TYPE, "application/json")
        .body(Full::new(Bytes::from(encoded)))?;
    let response = sender.send_request(request).await?;
    let status = response.status();
    let body = response.into_body().collect().await?.to_bytes();
    let body = std::str::from_utf8(&body)?;
    if !status.is_success() {
        return Err(
            i18n::fmt2(cat.native_err_server_http, &status.to_string(), body.trim()).into(),
        );
    }
    if !body.trim().is_empty() {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::from_str::<serde_json::Value>(body)?)?
        );
    }
    Ok(())
}

#[cfg(test)]
mod graph_stroke_tests {
    use super::{
        GraphCanvas, GraphPngOptions, GraphRows, GraphSeries, GraphStacking, RenderedGraphXport,
        draw_line_with_width, draw_styled_line, draw_vertical_text, graph_render_input,
        interpolate_graph_color, render_graph_png, set_pixel, tick_mark_range,
    };
    use rondi::ArgText;

    /// Parses one drawing element through the graph element parser after DEFs for
    /// every source name used here, and returns its renderer series with
    /// the source name as its column.
    /// A renderer series plus the legend and scale exclusion of its element.
    #[derive(Clone)]
    struct TestElement {
        series: GraphSeries,
        legend: String,
        skip_scale: bool,
    }

    impl std::ops::Deref for TestElement {
        type Target = GraphSeries;

        fn deref(&self) -> &GraphSeries {
            &self.series
        }
    }

    fn element(definition: &str) -> Result<TestElement, rondi::graph::ScriptError> {
        let names = [
            "rate", "base", "x", "upper", "normal", "spike", "load", "events", "extra",
        ];
        let mut script: Vec<ArgText> = names
            .iter()
            .map(|name| ArgText::from(format!("DEF:{name}=unused.rrd:x:AVERAGE").as_str()))
            .collect();
        script.push(ArgText::from(definition));
        let mut im = rondi::graph::Graph::new(1_000_000_000, 1_000_000_100, 10);
        im.parse_elements(&script, &|_, _, start, end| Ok((start, end)))?;
        let last = im.elements.last().expect("a drawing element");
        let source = last
            .source
            .and_then(|source| im.elements[source].name.clone())
            .map(|name| name.parse_str().to_owned())
            .unwrap_or_default();
        // TICKs and skipscale elements do not take part in the value range.
        let skip_scale = last.skip_scale || last.kind == rondi::graph::Kind::Tick;
        let legend = last
            .legend
            .parse_str()
            .strip_prefix("  ")
            .unwrap_or(last.legend.parse_str())
            .to_owned();
        let (_, series) = graph_render_input(&im).map_err(|error| {
            rondi::graph::ScriptError(ArgText::from(error.to_string().as_str()))
        })?;
        let mut series = series.into_iter().last().expect("a drawing element");
        series.variable = source;
        Ok(TestElement {
            series,
            legend,
            skip_scale,
        })
    }

    #[test]
    fn render_grid_reads_coprime_steps_without_a_row_limit() {
        // 1800 s and 1801 s series share a 1 s grid; its rows are read from
        // the series as they are drawn, so a long window is not refused.
        let script = [
            "DEF:a=a.rrd:x:AVERAGE",
            "DEF:b=b.rrd:x:AVERAGE",
            "LINE1:a#ff0000",
            "LINE1:b#0000ff",
        ]
        .map(ArgText::from);
        let window = |seconds: i64| {
            let start = 1_000_000_800;
            let mut im = rondi::graph::Graph::new(start, start + seconds, 1);
            im.parse_elements(&script, &|_, _, start, end| Ok((start, end)))
                .unwrap();
            im.elements[0].series = rondi::graph::Series {
                start,
                step: 1800,
                values: vec![1.0; 4],
                beyond: 0.0,
            };
            im.elements[1].series = rondi::graph::Series {
                start,
                step: 1801,
                values: vec![2.0; 4],
                beyond: 0.0,
            };
            im
        };
        let long = window(20_000_000);
        let (rendered, _) = graph_render_input(&long).unwrap();
        assert_eq!(rendered.rows.len(), 20_000_000);
        assert_eq!(rendered.rows.value(19_999_999, 0), None);
        let short = window(7200);
        let (rendered, _) = graph_render_input(&short).unwrap();
        assert_eq!(rendered.rows.len(), 7200);
        assert_eq!(
            (rendered.rows.value(0, 0), rendered.rows.value(0, 1)),
            (Some(1.0), Some(2.0))
        );
        let exported = short.export(true).unwrap();
        assert_eq!(
            (exported.start, exported.end),
            (rendered.start, rendered.end)
        );
        assert_eq!(exported.rows, rendered.rows.len());
    }

    fn parse_graph_series(
        definition: &str,
    ) -> Result<(TestElement, ()), rondi::graph::ScriptError> {
        element(definition).map(|series| (series, ()))
    }

    #[test]
    fn line_directive_width_is_retained_and_defaults_to_one() {
        assert_eq!(
            parse_graph_series("LINE:rate#ffffff:rate")
                .unwrap()
                .0
                .line_width,
            1.0
        );
        assert_eq!(
            parse_graph_series("LINE2.5:rate#ffffff:rate")
                .unwrap()
                .0
                .line_width,
            2.5
        );
        assert_eq!(
            parse_graph_series("LINE0:rate#ffffff:rate")
                .unwrap()
                .0
                .line_width,
            0.0
        );
        assert_eq!(
            parse_graph_series("AREA:rate#ffffff:rate")
                .unwrap()
                .0
                .line_width,
            0.0
        );
    }

    #[test]
    fn wider_line_directive_paints_a_wider_stroke() {
        let mut thin = vec![0; 20 * 20 * 3];
        let mut thick = vec![0; 20 * 20 * 3];
        draw_line_with_width(&mut thin, 20, 20, (3, 10), (16, 10), [255, 0, 0, 255], 1.0);
        draw_line_with_width(&mut thick, 20, 20, (3, 10), (16, 10), [255, 0, 0, 255], 3.0);
        let colored_pixels = |pixels: &[u8]| {
            pixels
                .as_chunks::<3>()
                .0
                .iter()
                .filter(|pixel| *pixel == &[255, 0, 0])
                .count()
        };
        assert!(colored_pixels(&thick) > colored_pixels(&thin));
    }

    #[test]
    fn absent_line_color_is_invisible_and_cannot_have_a_legend() {
        let series = parse_graph_series("LINE:base::STACK").unwrap().0;
        assert_eq!(series.color, None);
        assert!(series.stack);
        // The empty field is the legend; the next one is left unused.
        assert!(parse_graph_series("LINE:base::Hidden base").is_err());
    }

    #[test]
    fn absent_area_color_is_invisible_but_remains_a_valid_series() {
        let series = parse_graph_series("AREA:base").unwrap().0;
        assert_eq!(series.color, None);
        assert_eq!(series.style, "area");
        assert!(series.legend.is_empty());
    }

    #[test]
    fn dashes_default_to_five_pixel_on_and_off_segments() {
        let series = parse_graph_series("LINE:rate#ffffff:rate:dashes")
            .unwrap()
            .0;
        assert_eq!(series.dash_pattern, [5.0, 5.0]);
        assert_eq!(series.dash_offset, 0.0);
    }

    #[test]
    fn custom_dash_patterns_accept_one_or_even_positive_lengths() {
        assert_eq!(
            parse_graph_series("LINE:x#ffffff:x:dashes=3")
                .unwrap()
                .0
                .dash_pattern,
            [3.0]
        );
        assert_eq!(
            parse_graph_series("LINE:x#ffffff:x:dashes=2,4,6,8")
                .unwrap()
                .0
                .dash_pattern,
            [2.0, 4.0, 6.0, 8.0]
        );
        // getDouble accepts any number the number parser accepts, so these parse.
        for accepted in ["0", "-1,2", "1,2,3", "NaN", "inf"] {
            assert!(
                parse_graph_series(&format!("LINE:x#ffffff:x:dashes={accepted}")).is_ok(),
                "{accepted}"
            );
        }
        assert!(parse_graph_series("LINE:x#ffffff:x:dashes=a").is_err());
    }

    #[test]
    fn dash_offset_is_parsed() {
        let parsed = parse_graph_series("LINE:x#ffffff:x:dashes=2,3:dash-offset=-1.5")
            .unwrap()
            .0;
        assert_eq!(parsed.dash_pattern, [2.0, 3.0]);
        assert_eq!(parsed.dash_offset, -1.5);
        assert!(parse_graph_series("LINE:x#ffffff:x:dash-offset=abc").is_err());
    }

    #[test]
    fn line_dash_renderer_draws_gaps_and_honors_offset() {
        let mut pixels = vec![255; 30 * 3];
        draw_styled_line(
            &mut pixels,
            30,
            1,
            (0, 0),
            (29, 0),
            super::DashStroke {
                color: [0, 0, 0, 255],
                pattern: &[3.0, 3.0],
                offset: 0.0,
                width: 1.0,
            },
        );
        let black: Vec<_> = pixels
            .as_chunks::<3>()
            .0
            .iter()
            .enumerate()
            .filter_map(|(x, p)| (p == &[0, 0, 0]).then_some(x))
            .collect();
        assert_eq!(black, (0..30).filter(|x| x % 6 < 3).collect::<Vec<_>>());
        let mut offset = vec![255; 30 * 3];
        draw_styled_line(
            &mut offset,
            30,
            1,
            (0, 0),
            (29, 0),
            super::DashStroke {
                color: [0, 0, 0, 255],
                pattern: &[3.0, 3.0],
                offset: 3.0,
                width: 1.0,
            },
        );
        assert_ne!(offset, pixels);
    }

    #[test]
    fn horizontal_rule_accepts_dash_options() {
        let rule = element("HRULE:4#ff0000:limit:dashes=2,4:dash-offset=1").unwrap();
        assert_eq!(rule.legend, "limit");
        assert_eq!(rule.dash_pattern, [2.0, 4.0]);
        assert_eq!(rule.dash_offset, 1.0);
    }

    #[test]
    fn vertical_rule_accepts_default_dash_options() {
        let rule = element("VRULE:1000000030#00ff00:deploy:dashes").unwrap();
        assert_eq!(rule.dash_pattern, [5.0, 5.0]);
        assert_eq!(rule.legend, "deploy");
    }

    #[test]
    fn legend_samples_use_dash_style() {
        let series = parse_graph_series("LINE:x#ffffff:label:dashes=2,2")
            .unwrap()
            .0;
        assert_eq!(series.dash_pattern, [2.0, 2.0]);
        assert!(!series.legend.is_empty());
    }

    #[test]
    fn invisible_stack_series_keeps_values_for_following_stack_and_scale() {
        let hidden = parse_graph_series("AREA:base::STACK").unwrap().0;
        let visible = parse_graph_series("AREA:upper#ff0000:Upper:STACK")
            .unwrap()
            .0;
        let graph = RenderedGraphXport {
            start: 0,
            end: 1,
            variables: vec!["base".into(), "upper".into()],
            rows: GraphRows::Fixed(vec![vec![Some(3.0), Some(2.0)]]),
        };
        let stacking = GraphStacking::new(&graph, &[hidden.series, visible.series]);
        assert_eq!(stacking.at(&graph, 1, 0).value, Some(5.0));
    }

    #[test]
    fn graph_color_alpha_is_parsed_and_blended_over_the_existing_pixel() {
        let series = parse_graph_series("LINE:rate#ff000080:rate").unwrap().0;
        assert_eq!(series.color, Some([255, 0, 0, 128]));

        let mut pixel = [255, 255, 255];
        set_pixel(&mut pixel, 1, 1, 0, 0, [255, 0, 0, 128]);
        assert_eq!(pixel, [255, 127, 127]);
        set_pixel(&mut pixel, 1, 1, 0, 0, [0, 0, 255, 0]);
        assert_eq!(pixel, [255, 127, 127]);
    }

    #[test]
    fn skipscale_series_is_parsed_as_excluded_from_automatic_bounds() {
        let excluded = parse_graph_series("LINE:spike#ffffff:spike:skipscale")
            .unwrap()
            .0;
        assert_eq!(excluded.legend, "spike");
        assert!(excluded.skip_scale);
    }

    #[test]
    fn area_gradient_colors_and_height_are_parsed_and_interpolated() {
        let area = parse_graph_series("AREA:load#ff0000ff#0000ff80:Load:gradheight=24:skipscale")
            .unwrap()
            .0;
        assert_eq!(area.legend, "Load");
        assert_eq!(area.color, Some([255, 0, 0, 255]));
        assert_eq!(area.color2, Some([0, 0, 255, 128]));
        assert_eq!(area.grad_height, 24.0);
        assert_eq!(
            interpolate_graph_color([255, 0, 0, 255], [0, 0, 255, 127], 0.5),
            [128, 0, 128, 191]
        );
        assert!(parse_graph_series("AREA:load#ff0000#00ff00:Load:gradheight=abc").is_err());
        // RRDtool's AREA parser does not enable PARSE_DASHES, so the keyword
        // is an unused argument.
        assert!(parse_graph_series("AREA:load#ff0000:Load:dashes").is_err());
    }

    #[test]
    fn tick_directive_uses_source_default_fraction_and_vertical_direction() {
        // RRDtool requires the positional fraction.
        assert!(element("TICK:events#ff000080").is_err());

        let labeled_tick = element("TICK:events#ff0000:-0.25:Events").unwrap();
        assert!(labeled_tick.skip_scale);
        assert_eq!(labeled_tick.tick_fraction, -0.25);
        assert_eq!(labeled_tick.legend, "Events");
        assert_eq!(tick_mark_range(10, 110, 25, -0.25), (10, 35));
        assert_eq!(tick_mark_range(10, 110, 25, 0.25), (85, 110));
    }

    #[test]
    fn zero_fraction_tick_is_invisible_like_rrdtool() {
        let graph = RenderedGraphXport {
            start: 0,
            end: 10,
            variables: vec!["events".to_owned()],
            rows: GraphRows::Fixed(vec![vec![Some(1.0)]; 11]),
        };
        let zero = element("TICK:events#ff0000:0").unwrap();
        let visible = element("TICK:events#ff0000:0.5").unwrap();
        let render = |tick: TestElement| {
            let png = render_graph_png(
                &graph,
                &[tick.series],
                GraphPngOptions {
                    canvas: GraphCanvas {
                        width: 121,
                        height: 71,
                        surface_width: 121,
                        surface_height: 71,
                        left: 51,
                        top: 15,
                        plot_width: 40,
                        plot_height: 30,
                        minimum: 0.0,
                        maximum: 1.0,
                    },
                    legends: &[],
                    title: None,
                    vertical_label: None,
                    vertical_label_angle: 90.0,
                    only_graph: false,
                    colors: super::GraphColors::default(),
                    grid_dash: Vec::new(),
                    border_width: 0,
                },
            )
            .unwrap();
            let mut reader = png::Decoder::new(std::io::Cursor::new(png))
                .read_info()
                .unwrap();
            let mut bytes = vec![0; reader.output_buffer_size().unwrap()];
            let info = reader.next_frame(&mut bytes).unwrap();
            bytes.truncate(info.buffer_size());
            bytes
        };
        let contains_red = |pixels: &[u8]| {
            pixels
                .as_chunks::<3>()
                .0
                .iter()
                .any(|pixel| pixel == &[255, 0, 0])
        };
        assert!(!contains_red(&render(zero)));
        assert!(contains_red(&render(visible)));
    }

    #[test]
    fn vertical_label_rotation_handles_both_directions_and_arbitrary_angles() {
        let mut normal = vec![255; 48 * 40 * 3];
        let mut reverse = normal.clone();
        let mut diagonal = normal.clone();
        draw_vertical_text(&mut normal, 48, 40, 2, 2, "RRD", [0, 0, 0, 255], 90.0);
        draw_vertical_text(&mut reverse, 48, 40, 2, 2, "RRD", [0, 0, 0, 255], 270.0);
        draw_vertical_text(&mut diagonal, 48, 40, 2, 2, "RRD", [0, 0, 0, 255], 45.0);
        assert_ne!(normal, reverse);
        assert_ne!(normal, diagonal);
        assert!(
            diagonal
                .as_chunks::<3>()
                .0
                .iter()
                .any(|pixel| pixel == &[0, 0, 0])
        );
    }

    #[test]
    fn numeric_hrule_is_parsed_without_expanding_data_scale_bounds() {
        let rule = element("HRULE:20#ff000080:Threshold").unwrap();
        assert_eq!(rule.rule_value, Some(20.0));
        assert_eq!(rule.legend, "Threshold");
        assert_eq!(rule.color, Some([255, 0, 0, 128]));
        assert!(element("HRULE:abc#ff0000").is_err());
    }

    #[test]
    fn vrule_accepts_numeric_timestamps_only() {
        let rule = element("VRULE:1000000030#00ff0080:Maintenance").unwrap();
        assert_eq!(rule.rule_time, Some(1_000_000_030));
        assert_eq!(rule.legend, "Maintenance");
        assert_eq!(rule.color, Some([0, 255, 0, 128]));
        // A VRULE value is a VDEF or a number, not an at-style time.
        assert!(element("VRULE:now#00ff00").is_err());
    }

    #[test]
    fn stacked_series_adds_previous_values_and_carries_unknown_as_baseline() {
        let first = parse_graph_series("AREA:base#ff0000:Base").unwrap().0;
        let second = parse_graph_series("AREA:extra#0000ff:Extra:STACK")
            .unwrap()
            .0;
        assert!(second.stack);
        let graph = RenderedGraphXport {
            start: 0,
            end: 30,
            variables: vec![String::from("base"), String::from("extra")],
            rows: GraphRows::Fixed(vec![
                vec![Some(2.0), Some(3.0)],
                vec![Some(4.0), None],
                vec![None, Some(1.0)],
            ]),
        };
        let stacking = GraphStacking::new(&graph, &[first.series, second.series]);
        let column = |index: usize| -> Vec<_> {
            (0..3).map(|row| stacking.at(&graph, index, row)).collect()
        };
        let values = |index| -> Vec<_> { column(index).iter().map(|row| row.value).collect() };
        assert_eq!(values(0), [Some(2.0), Some(4.0), None]);
        assert_eq!(
            column(1).iter().map(|row| row.baseline).collect::<Vec<_>>(),
            [Some(2.0), Some(4.0), Some(0.0)]
        );
        assert_eq!(values(1), [Some(5.0), Some(4.0), Some(1.0)]);
    }
}

#[cfg(test)]
mod rrdcached_response_tests {
    use super::{MAX_RRDCACHED_LINE_BYTES, read_bounded_line};
    use std::io::Cursor;

    #[test]
    fn bounded_rrdcached_line_accepts_the_configured_limit() {
        let response = format!("{}\n", "x".repeat(MAX_RRDCACHED_LINE_BYTES - 1));
        let mut reader = Cursor::new(response.as_bytes());
        let mut line = String::new();
        assert_eq!(
            read_bounded_line(&mut reader, &mut line, MAX_RRDCACHED_LINE_BYTES).unwrap(),
            MAX_RRDCACHED_LINE_BYTES
        );
        assert_eq!(line.as_bytes().last(), Some(&b'\n'));
    }

    #[test]
    fn bounded_rrdcached_line_rejects_an_oversized_unterminated_response() {
        let response = "x".repeat(MAX_RRDCACHED_LINE_BYTES + 1);
        let mut reader = Cursor::new(response.as_bytes());
        let mut line = String::new();
        let error =
            read_bounded_line(&mut reader, &mut line, MAX_RRDCACHED_LINE_BYTES).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    }

    // The helper tests above pass even if a call site reads with an unbounded
    // read_line, so drive each client path against a daemon that never sends a
    // newline. The daemon stops writing once the client hangs up.
    #[cfg(unix)]
    fn serve_oversized_response(prefix: &'static str) -> (tempfile::TempDir, String) {
        use std::io::{BufRead, BufReader, Write};
        use std::os::unix::net::UnixListener;

        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("rrdcached.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut command = String::new();
            BufReader::new(stream.try_clone().unwrap())
                .read_line(&mut command)
                .unwrap();
            let _ = stream.write_all(prefix.as_bytes());
            let chunk = [b'x'; 64 * 1024];
            for _ in 0..(2 * MAX_RRDCACHED_LINE_BYTES / chunk.len()) {
                if stream.write_all(&chunk).is_err() {
                    break;
                }
            }
        });
        (dir, format!("unix:{}", socket.display()))
    }

    #[cfg(unix)]
    fn assert_oversized_line_error(error: &dyn std::error::Error) {
        let message = error.to_string();
        // An unbounded read surfaces the payload itself as the error text.
        assert!(
            message == "rrdcached response line exceeds 1 MiB",
            "{message:.80}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn network_daemon_addresses_split_like_connect_network() {
        let split = |address: &str| {
            super::split_rrdcached_network_address(address.as_bytes())
                .map(|(host, port)| {
                    (
                        String::from_utf8(host).unwrap(),
                        String::from_utf8(port).unwrap(),
                    )
                })
                .map_err(|error| error.to_string())
        };
        let pair = |host: &str, port: &str| Ok((host.to_owned(), port.to_owned()));
        assert_eq!(split("127.0.0.1"), pair("127.0.0.1", "42217"));
        assert_eq!(split("localhost"), pair("localhost", "42217"));
        assert_eq!(split("[::1]"), pair("::1", "42217"));
        assert_eq!(split("[::1]:9"), pair("::1", "9"));
        assert_eq!(split("host:"), pair("host", ""));
        assert_eq!(split("tcp:host:9"), pair("tcp:host", "9"));
        assert_eq!(split("::1"), pair(":", "1"));
        assert_eq!(split("[::1"), Err("malformed address: [::1".to_owned()));
        assert_eq!(split("[::1]x"), Err("garbage after address: x".to_owned()));
    }

    #[cfg(unix)]
    #[test]
    fn single_line_commands_reject_an_oversized_daemon_response() {
        let (_dir, address) = serve_oversized_response("");
        let error = super::send_rrdcached_command(&address, "FLUSH x.rrd").unwrap_err();
        assert_oversized_line_error(&*error);
    }

    #[cfg(unix)]
    #[test]
    fn updates_reject_an_oversized_daemon_response() {
        let (_dir, address) = serve_oversized_response("");
        let stream = super::connect_rrdcached(&address).unwrap();
        let error = super::send_rrdcached_update_on_stream(
            stream,
            &address,
            std::path::Path::new("x.rrd"),
            &["1000000010:1".to_owned()],
        )
        .unwrap_err();
        assert_oversized_line_error(&*error);
    }

    #[cfg(unix)]
    #[test]
    fn multiline_commands_reject_an_oversized_header_or_body_line() {
        for prefix in ["", "1 entries follow\n"] {
            let (_dir, address) = serve_oversized_response(prefix);
            let error = super::send_rrdcached_multiline_command(&address, "LIST /").unwrap_err();
            assert_oversized_line_error(&*error);
        }
    }
}

#[cfg(test)]
mod fetch_format_tests {
    use super::fetch_format::FetchValueFormatter;
    use super::format_fetch_value;

    fn rust(formatter: &mut FetchValueFormatter, value: f64) -> String {
        let mut out = Vec::new();
        formatter.push(&mut out, value);
        String::from_utf8(out).unwrap()
    }

    /// The safe formatter spells every value as the C library's `%0.10e`
    /// does, including exact ties, subnormals, three-digit exponents and
    /// signed zero.
    #[test]
    fn matches_c_library_printf() {
        let mut formatter = FetchValueFormatter::new(".".to_owned());
        let mut values = vec![
            0.0,
            -0.0,
            1.0,
            -1.0,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::MAX,
            f64::MIN,
            f64::MIN_POSITIVE,
            f64::from_bits(1),
            f64::EPSILON,
            0.1,
            1e-5,
            1e100,
            1e-100,
            9.999_999_999_95,
            9.999_999_999_949_999,
        ];
        // Integers with twelve significant digits ending in 5 are exact
        // halfway cases for ten fraction digits.
        for mantissa in [
            100_000_000_005_i64,
            123_456_789_015,
            123_456_789_025,
            999_999_999_995,
        ] {
            for scale in [1_i64, 10, 100, 1_000_000] {
                values.push((mantissa * scale) as f64);
                values.push(-(mantissa * scale) as f64);
            }
        }
        // Fractions with exact binary expansions also land on ties.
        for numerator in 1..2048_u32 {
            values.push(f64::from(numerator) / 1024.0 * 1e10);
            values.push(f64::from(numerator) / 4096.0);
        }
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        while values.len() < 300_000 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let value = f64::from_bits(state);
            if !value.is_nan() {
                values.push(value);
            }
        }
        for value in values {
            assert_eq!(
                rust(&mut formatter, value),
                format_fetch_value(value),
                "bits {:#x}",
                value.to_bits()
            );
        }
    }

    #[test]
    fn uses_the_locale_decimal_point() {
        let mut formatter = FetchValueFormatter::new(",".to_owned());
        assert_eq!(rust(&mut formatter, 1.5), "1,5000000000e+00");
        assert_eq!(rust(&mut formatter, -2.5e-300), "-2,5000000000e-300");
    }
}

#[cfg(test)]
mod info_format_tests {
    use super::{format_info_float, format_info_value};

    #[test]
    fn info_numbers_take_the_locale_decimal_point() {
        assert_eq!(format_info_float(1100.0, ","), "1,1000000000e+03");
        assert_eq!(format_info_float(-2.5e-300, ","), "-2,5000000000e-300");
        assert_eq!(format_info_float(0.5, "."), "5.0000000000e-01");
        assert_eq!(format_info_float(f64::NEG_INFINITY, ","), "-inf");
        assert_eq!(format_info_float(f64::NAN, ","), "NaN");
        assert_eq!(format_info_value(None, ","), "NaN");
        assert_eq!(format_info_value(Some(1000.0), ","), "1,0000000000e+03");
    }
}
