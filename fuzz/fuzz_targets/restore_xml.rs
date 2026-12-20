//! Arbitrary raw bytes (including UTF-16 BOM, ISO-8859-1 and malformed UTF-8)
//! through `restore_rrd_input`, then read back what it wrote.
#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let out = rondi_fuzz::scratch().join("restored.rrd");
    for (from_stdin, range_check) in [(false, false), (true, true)] {
        let _ = std::fs::remove_file(&out);
        let input = if from_stdin {
            rondi::RestoreInput::Stdin(data)
        } else {
            rondi::RestoreInput::File {
                name: "in.xml",
                xml: data,
            }
        };
        let mut sink = std::io::sink();
        if rondi::restore_rrd_input(input, &out, true, range_check, &mut sink).is_err() {
            continue;
        }
        // A restored file must be readable by our own reader.
        let info = rondi::inspect_rrd_file(&out).expect("restore wrote an unreadable file");
        for archive in &info.archives {
            let _ = rondi::fetch_rrd_file(
                &out,
                &archive.consolidation,
                info.last_update.saturating_sub(3_600),
                info.last_update,
                1,
            );
        }
        let _ = rondi::dump_rrd_file(&out);
    }
});
