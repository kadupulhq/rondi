//! `rrdtool dump` XML for a `.rondi` database.
//!
//! The layout, spacing and comments are those `rrdtool dump` writes, so the
//! text can be restored by either tool and compared line by line with
//! RRDtool's dump of the same updates. The rules are in
//! docs/compatibility/dump.md (DU-n).
//!
//! Compatibility: the document reproduces RRDtool 1.11.0's dump of a
//! version 0003 file with these data source and archive kinds.
//! Provenance: black-box compatibility tests and the specification in
//! docs/compatibility/dump.md, written from rrddump(1) and `rrdtool dump`
//! output.

use std::fmt::Write;

use crate::format::{Consolidation, DataSourceKind, DatabaseFile};
use crate::format_value::data_value;
use crate::rrd_binary::RrdDumpHeader;

const DTD_HEADER: &str = "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
<!DOCTYPE rrd SYSTEM \"https://oss.oetiker.ch/rrdtool/rrdtool.dtd\">\n\
<!-- Round Robin Database Dump -->\n\
<rrd>\n";

const XSD_HEADER: &str = "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
<!-- Round Robin Database Dump -->\n\
<rrd xmlns=\"https://oss.oetiker.ch/rrdtool/rrdtool-dump.xml\" \
xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\"\n\
\txsi:schemaLocation=\"https://oss.oetiker.ch/rrdtool/rrdtool-dump.xml \
https://oss.oetiker.ch/rrdtool/rrdtool-dump.xsd\">\n";

const BARE_HEADER: &str = "<!-- Round Robin Database Dump -->\n<rrd>\n";

/// The dump of `db` with the given header (DU-1).
pub(crate) fn dump(db: &DatabaseFile, header: RrdDumpHeader) -> String {
    let definition = &db.definition;
    let mut out = String::with_capacity(4096);
    out.push_str(match header {
        RrdDumpHeader::Dtd => DTD_HEADER,
        RrdDumpHeader::Xsd => XSD_HEADER,
        RrdDumpHeader::None => BARE_HEADER,
    });
    // Writing to a String cannot fail, so the results are ignored.
    let _ = write!(
        out,
        "\t<version>0003</version>\n\
         \t<step>{}</step> <!-- Seconds -->\n\
         \t<lastupdate>{}</lastupdate> <!-- {} -->\n\n",
        definition.step,
        db.last_update,
        local_time_text(db.last_update)
    );
    for ((source, step), reading) in definition
        .data_sources
        .iter()
        .zip(&db.steps)
        .zip(&db.readings)
    {
        // DU-4: the reading's shortest text cut to the 29 bytes RRDtool
        // keeps; the text is ASCII, so any cut is a character boundary.
        let mut last = reading.map_or_else(|| "U".to_owned(), |value| value.to_string());
        last.truncate(29);
        let _ = write!(
            out,
            "\t<ds>\n\
             \t\t<name> {} </name>\n\
             \t\t<type> {} </type>\n\
             \t\t<minimal_heartbeat>{}</minimal_heartbeat>\n\
             \t\t<min>{}</min>\n\
             \t\t<max>{}</max>\n\n\
             \t\t<!-- PDP Status -->\n\
             \t\t<last_ds>{last}</last_ds>\n\
             \t\t<value>{}</value>\n\
             \t\t<unknown_sec> {} </unknown_sec>\n\
             \t</ds>\n\n",
            source.name,
            kind_name(source.kind),
            source.heartbeat,
            value(source.min),
            value(source.max),
            value(step.value),
            step.unknown_seconds,
        );
    }
    out.push_str("\t<!-- Round Robin Archives -->\n");
    for (archive, state) in definition.archives.iter().zip(&db.archives) {
        let row_seconds = definition.step.saturating_mul(archive.steps_per_row);
        let _ = write!(
            out,
            "\t<rra>\n\
             \t\t<cf>{}</cf>\n\
             \t\t<pdp_per_row>{}</pdp_per_row> <!-- {row_seconds} seconds -->\n\n\
             \t\t<params>\n\
             \t\t<xff>{}</xff>\n\
             \t\t</params>\n\
             \t\t<cdp_prep>\n",
            cf_name(archive.consolidation),
            archive.steps_per_row,
            value(Some(archive.xff)),
        );
        // DU-6: Rondi does not keep the primary and secondary values, which
        // RRDtool rewrites before it reads them for these archives.
        for accumulator in &state.accumulators {
            let _ = write!(
                out,
                "\t\t\t<ds>\n\
                 \t\t\t<primary_value>NaN</primary_value>\n\
                 \t\t\t<secondary_value>NaN</secondary_value>\n\
                 \t\t\t<value>{}</value>\n\
                 \t\t\t<unknown_datapoints>{}</unknown_datapoints>\n\
                 \t\t\t</ds>\n",
                value(accumulator.value),
                accumulator.unknown_pdps,
            );
        }
        out.push_str("\t\t</cdp_prep>\n\t\t<database>\n");
        // DU-7: every row position, oldest first, ending at the newest row
        // end; positions Rondi holds no row for are unknown.
        let row_seconds = i64::try_from(row_seconds).unwrap_or(i64::MAX);
        let newest = db.last_update.div_euclid(row_seconds) * row_seconds;
        let mut held = state.rows().peekable();
        let width = state.accumulators.len();
        for position in (0..archive.rows).rev() {
            let back = i64::try_from(position).unwrap_or(i64::MAX);
            let stamp = newest.saturating_sub(back.saturating_mul(row_seconds));
            while held.next_if(|&(time, _)| time < stamp).is_some() {}
            let values = held.next_if(|&(time, _)| time == stamp).map(|(_, row)| row);
            let _ = write!(
                out,
                "\t\t\t<!-- {} / {stamp} --> <row>",
                local_time_text(stamp)
            );
            for index in 0..width {
                let cell = values.and_then(|row| row[index]);
                let _ = write!(out, "<v>{}</v>", value(cell));
            }
            out.push_str("</row>\n");
        }
        out.push_str("\t\t</database>\n\t</rra>\n");
    }
    out.push_str("</rrd>\n");
    out
}

/// A dumped value: `NaN` when unknown (DU-2), else `%0.10e` in RRDtool's
/// own printf.
fn value(value: Option<f64>) -> String {
    match value {
        Some(number) if !number.is_nan() => data_value(number),
        _ => "NaN".to_owned(),
    }
}

fn kind_name(kind: DataSourceKind) -> &'static str {
    match kind {
        DataSourceKind::Gauge => "GAUGE",
        DataSourceKind::Counter => "COUNTER",
        DataSourceKind::Derive => "DERIVE",
        DataSourceKind::Absolute => "ABSOLUTE",
    }
}

fn cf_name(consolidation: Consolidation) -> &'static str {
    match consolidation {
        Consolidation::Average => "AVERAGE",
        Consolidation::Min => "MIN",
        Consolidation::Max => "MAX",
        Consolidation::Last => "LAST",
    }
}

/// A time as the dump's comments show it, `2001-09-08 18:47:11 -0700`, in
/// the process's local zone (DU-3).
fn local_time_text(time: i64) -> String {
    format_fields(&local::fields(time))
}

fn format_fields(local: &local::Fields) -> String {
    let offset = local.offset_seconds;
    let sign = if offset < 0 { '-' } else { '+' };
    let minutes = offset.unsigned_abs() / 60;
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02} {sign}{:02}{:02}",
        local.year,
        local.month,
        local.day,
        local.hour,
        local.minute,
        local.second,
        minutes / 60,
        minutes % 60
    )
}

mod local {
    /// A broken-down local time: calendar fields and the zone's offset east
    /// of UTC.
    pub(super) struct Fields {
        pub year: i64,
        pub month: i64,
        pub day: i64,
        pub hour: i64,
        pub minute: i64,
        pub second: i64,
        pub offset_seconds: i64,
    }

    #[cfg(unix)]
    pub(super) fn fields(time: i64) -> Fields {
        // SAFETY: libc::tm is plain integers plus, on some targets, a
        // nullable zone pointer; all-zero is a valid value.
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        let clock = time as libc::time_t;
        // SAFETY: both pointers are valid for the call, and localtime_r,
        // the reentrant form, keeps neither. A time it cannot convert
        // leaves the zeroed fields.
        let _ = unsafe { libc::localtime_r(&clock, &mut tm) };
        Fields {
            year: i64::from(tm.tm_year) + 1900,
            month: i64::from(tm.tm_mon) + 1,
            day: i64::from(tm.tm_mday),
            hour: i64::from(tm.tm_hour),
            minute: i64::from(tm.tm_min),
            second: i64::from(tm.tm_sec),
            #[allow(clippy::useless_conversion)]
            offset_seconds: i64::from(tm.tm_gmtoff),
        }
    }

    /// Without a C library the local zone is UTC.
    #[cfg(not(unix))]
    pub(super) fn fields(time: i64) -> Fields {
        utc(time)
    }

    #[cfg_attr(unix, allow(dead_code))]
    pub(super) fn utc(time: i64) -> Fields {
        let days = time.div_euclid(86_400);
        let seconds = time.rem_euclid(86_400);
        // Civil date from a day count (proleptic Gregorian, March-based
        // years).
        let shifted = days + 719_468;
        let era = shifted.div_euclid(146_097);
        let day_of_era = shifted.rem_euclid(146_097);
        let year_of_era =
            (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
        let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
        let month_index = (5 * day_of_year + 2) / 153;
        let month = if month_index < 10 {
            month_index + 3
        } else {
            month_index - 9
        };
        Fields {
            year: era * 400 + year_of_era + i64::from(month <= 2),
            month,
            day: day_of_year - (153 * month_index + 2) / 5 + 1,
            hour: seconds / 3600,
            minute: seconds / 60 % 60,
            second: seconds % 60,
            offset_seconds: 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_source::apply_update;
    use crate::definition::new_database;
    use crate::format::{ArchiveDefinition, DataSourceDefinition, DatabaseDefinition};

    /// The dump with each comment's local time replaced by `T`, since the
    /// zone is the process's.
    fn without_times(text: &str) -> String {
        const TIME_LEN: usize = "2001-09-09 01:46:40 +0000".len();
        text.lines()
            .map(|line| match line.find("<!-- ") {
                Some(at) if line[at + 5..].get(4..5) == Some("-") => {
                    format!("{}T{}\n", &line[..at + 5], &line[at + 5 + TIME_LEN..])
                }
                _ => format!("{line}\n"),
            })
            .collect()
    }

    fn fresh() -> DatabaseFile {
        new_database(DatabaseDefinition {
            step: 10,
            start: 1_000_000_000,
            data_sources: vec![DataSourceDefinition {
                name: "x".into(),
                kind: DataSourceKind::Absolute,
                heartbeat: 20,
                min: Some(-1.5),
                max: Some(1e300),
            }],
            archives: vec![ArchiveDefinition {
                consolidation: Consolidation::Min,
                steps_per_row: 2,
                rows: 2,
                xff: 0.25,
            }],
        })
    }

    // The expected text is `rrdtool dump -n` of the same definition just
    // created, with the primary and secondary values Rondi writes (DU-6).
    #[test]
    fn a_new_database_dumps_as_rrdtool_does() {
        let expected = "<!-- Round Robin Database Dump -->\n<rrd>\n\
\t<version>0003</version>\n\
\t<step>10</step> <!-- Seconds -->\n\
\t<lastupdate>1000000000</lastupdate> <!-- T -->\n\n\
\t<ds>\n\
\t\t<name> x </name>\n\
\t\t<type> ABSOLUTE </type>\n\
\t\t<minimal_heartbeat>20</minimal_heartbeat>\n\
\t\t<min>-1.5000000000e+00</min>\n\
\t\t<max>1.0000000000e+300</max>\n\n\
\t\t<!-- PDP Status -->\n\
\t\t<last_ds>U</last_ds>\n\
\t\t<value>NaN</value>\n\
\t\t<unknown_sec> 0 </unknown_sec>\n\
\t</ds>\n\n\
\t<!-- Round Robin Archives -->\n\
\t<rra>\n\
\t\t<cf>MIN</cf>\n\
\t\t<pdp_per_row>2</pdp_per_row> <!-- 20 seconds -->\n\n\
\t\t<params>\n\
\t\t<xff>2.5000000000e-01</xff>\n\
\t\t</params>\n\
\t\t<cdp_prep>\n\
\t\t\t<ds>\n\
\t\t\t<primary_value>NaN</primary_value>\n\
\t\t\t<secondary_value>NaN</secondary_value>\n\
\t\t\t<value>NaN</value>\n\
\t\t\t<unknown_datapoints>0</unknown_datapoints>\n\
\t\t\t</ds>\n\
\t\t</cdp_prep>\n\
\t\t<database>\n\
\t\t\t<!-- T / 999999980 --> <row><v>NaN</v></row>\n\
\t\t\t<!-- T / 1000000000 --> <row><v>NaN</v></row>\n\
\t\t</database>\n\
\t</rra>\n\
</rrd>\n";
        assert_eq!(
            without_times(&dump(&fresh(), RrdDumpHeader::None)),
            expected
        );
    }

    // Headers as `rrdtool dump` writes them by default (dtd) and with
    // `-h xsd`; the body after them is the same.
    #[test]
    fn headers_follow_the_option() {
        let db = fresh();
        let bare = dump(&db, RrdDumpHeader::None);
        let body = bare.strip_prefix(BARE_HEADER).unwrap();
        let dtd = dump(&db, RrdDumpHeader::Dtd);
        assert!(dtd.starts_with(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
             <!DOCTYPE rrd SYSTEM \"https://oss.oetiker.ch/rrdtool/rrdtool.dtd\">\n\
             <!-- Round Robin Database Dump -->\n<rrd>\n\t<version>"
        ));
        assert_eq!(dtd.strip_prefix(DTD_HEADER), Some(body));
        let xsd = dump(&db, RrdDumpHeader::Xsd);
        let first_lines: Vec<&str> = xsd.lines().take(4).collect();
        assert_eq!(
            first_lines,
            [
                "<?xml version=\"1.0\" encoding=\"utf-8\"?>",
                "<!-- Round Robin Database Dump -->",
                "<rrd xmlns=\"https://oss.oetiker.ch/rrdtool/rrdtool-dump.xml\" \
                 xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\"",
                "\txsi:schemaLocation=\"https://oss.oetiker.ch/rrdtool/rrdtool-dump.xml \
                 https://oss.oetiker.ch/rrdtool/rrdtool-dump.xsd\">",
            ]
        );
        assert_eq!(xsd.strip_prefix(XSD_HEADER), Some(body));
    }

    // RRDtool keeps the reading text whatever the bounds (an ABSOLUTE
    // source with max 1 shows `500`), cut to 29 bytes.
    #[test]
    fn last_ds_is_the_reading_text() {
        let mut db = fresh();
        db.definition.data_sources[0].max = Some(1.0);
        apply_update(&mut db, 1_000_000_012, &[Some(500.0)]).unwrap();
        assert!(dump(&db, RrdDumpHeader::None).contains("\t\t<last_ds>500</last_ds>\n"));
        apply_update(&mut db, 1_000_000_013, &[Some(0.123_456_789_012_345_67)]).unwrap();
        let text = dump(&db, RrdDumpHeader::None);
        assert!(
            text.contains("<last_ds>0.12345678901234566</last_ds>"),
            "{text}"
        );
        apply_update(&mut db, 1_000_000_014, &[Some(1e300)]).unwrap();
        let cut = format!("<last_ds>1{}</last_ds>", "0".repeat(28));
        assert!(dump(&db, RrdDumpHeader::None).contains(&cut));
        apply_update(&mut db, 1_000_000_015, &[None]).unwrap();
        assert!(dump(&db, RrdDumpHeader::None).contains("<last_ds>U</last_ds>"));
    }

    #[test]
    fn utc_fallback_and_offsets_format_like_strftime() {
        for (time, text) in [
            (1_000_000_000, "2001-09-09 01:46:40 +0000"),
            (0, "1970-01-01 00:00:00 +0000"),
            (-1, "1969-12-31 23:59:59 +0000"),
            (951_782_400, "2000-02-29 00:00:00 +0000"),
            (4_107_542_399, "2100-02-28 23:59:59 +0000"),
        ] {
            assert_eq!(format_fields(&local::utc(time)), text);
        }
        let text = |offset_seconds| {
            let fields = local::Fields {
                year: 2001,
                month: 9,
                day: 9,
                hour: 1,
                minute: 46,
                second: 40,
                offset_seconds,
            };
            format_fields(&fields)
        };
        assert_eq!(text(0), "2001-09-09 01:46:40 +0000");
        assert_eq!(text(-7 * 3600), "2001-09-09 01:46:40 -0700");
        assert_eq!(text(19_800), "2001-09-09 01:46:40 +0530");
    }
}
