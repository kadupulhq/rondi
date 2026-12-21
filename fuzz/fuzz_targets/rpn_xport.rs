//! RPN/CDEF/VDEF/PRINT expressions and markup through xport and graph.
//!
//! Input lines are appended as arguments after fixed DEFs over the seed
//! files. The first byte picks xport or graph, the output format and
//! `--pango-markup`.
#![no_main]
use libfuzzer_sys::fuzz_target;

const FORMATS: [&str; 10] = [
    "JSON", "XML", "PNG", "SVG", "PDF", "EPS", "JSONTIME", "CSV", "TSV", "SSV",
];

fuzz_target!(|data: &[u8]| {
    let Some((&mode, rest)) = data.split_first() else {
        return;
    };
    let Ok(text) = std::str::from_utf8(rest) else {
        return;
    };
    let root = rondi_fuzz::fresh_root();
    let g = root.join("g.rrd").display().to_string();
    let c = root.join("c.rrd").display().to_string();
    let mut args = vec![
        "--start".to_owned(),
        "1000000000".to_owned(),
        "--end".to_owned(),
        "1000000080".to_owned(),
        format!("DEF:a={g}:g:AVERAGE"),
        format!("DEF:b={c}:c:AVERAGE"),
        format!("DEF:m={g}:g:MAX:step=20"),
    ];
    args.extend(text.lines().map(str::to_owned));
    if mode & 1 == 0 {
        if mode & 2 != 0 {
            args.push("--json".to_owned());
        }
        let _ = rondi_fuzz::cli::fuzz_xport(&args);
    } else {
        let format = FORMATS[usize::from(mode >> 2) % FORMATS.len()];
        if mode & 2 != 0 {
            args.insert(0, "--pango-markup".to_owned());
        }
        args.splice(0..0, ["--imgformat".to_owned(), format.to_owned()]);
        let _ = rondi_fuzz::cli::fuzz_graph(&args);
    }
});
