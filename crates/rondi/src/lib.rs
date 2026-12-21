//! Rondi's storage and time-series semantics.
#![cfg_attr(not(test), warn(clippy::undocumented_unsafe_blocks))]
mod archive;
pub mod arg_text;
pub use arg_text::ArgText;
pub mod compatibility;
mod create_prefill;
mod data_source;
mod definition;
pub mod font;
mod format;
pub mod format_value;
pub mod graph;
pub mod holt_winters;
mod hw_tune;
pub mod import_export;
pub mod layout;
pub mod locale;
mod native_dump;
mod native_info;
mod native_log;
mod native_restore;
pub mod numeric_cast;
mod queries;
mod rpn;
mod rrd_binary;
mod rrd_create;
mod rrd_definitions;
mod rrd_dump;
mod rrd_fetch;
mod rrd_number;
mod rrd_open;
mod rrd_resize;
mod rrd_restore;
#[cfg(unix)]
pub mod safe_fs;
pub(crate) mod storage;
pub mod time;
mod tune_header;
mod tune_modify;
mod tune_words;
mod update;
pub mod vdef;
mod xml_reader;

pub use format::{
    ArchiveDefinition, ArchiveFetch, ArchivePoint, Consolidation, DataSourceDefinition,
    DataSourceKind, DatabaseConfig, DatabaseDefinition, FORMAT_VERSION, FetchResult, FetchRow,
    RangeFetch, RrdFetchResult, RrdFetchRow, Update,
};
pub use hw_tune::{HwTuneOption, tune_holt_winters, tune_holt_winters_file};
pub use locale::{Locale, TimeLocale};
pub use rrd_binary::{
    RrdArchiveInfo, RrdCdpPrepInfo, RrdDataSourceInfo, RrdDump, RrdDumpHeader, RrdFetchRows,
    RrdInfo, RrdResizeAction, TuneLayout, cf_conv_error, close_rrd_unlocked, create_rrd_file,
    dst_conv_error, dump_rrd_file, dump_rrd_file_with_header, dump_rrd_file_with_header_bytes,
    dump_rrd_open_file, dump_rrd_open_file_bytes, fetch_rrd_file, fetch_rrd_open_file,
    fetch_rrd_open_rows, fetch_rrd_rows, first_rrd_time, first_rrd_time_from_info,
    inspect_rrd_file, inspect_rrd_open_file, is_rrd_locking_mode, open_output_file,
    parse_rrd_scaled_duration, rrd_name_error, with_rrd_locking,
};
pub use rrd_create::{CreateOptions, OpenInput, create_rrd, create_rrd_with_open};
#[cfg(unix)]
pub use rrd_create::{
    DAEMON_CREATE_MAX_BYTES, DAEMON_CREATE_MAX_INPUT_BYTES, create_rrd_at, create_rrd_at_with,
};
pub use rrd_number::{c_strtol, c_strtoll_errno, parse_rrd_number};
pub use rrd_resize::resize_rrd_file;
pub use rrd_restore::{
    RestoreError, RestoreInput, RestoreInteger, RestoreScope, restore_rrd_file, restore_rrd_input,
};
pub use storage::{DEFAULT_IDEMPOTENCY_WINDOW, DEFAULT_MAX_ROWS, Store, StoreError, StoreOptions};
pub use tune_header::{HeaderOption, find_data_source, tune_header, tune_header_file};
#[cfg(unix)]
pub use tune_modify::modify_rrd_file_at;
pub use tune_modify::{RrdRowChange, RrdStructureOp, modify_rrd_file};
pub use update::{
    RrdRawUpdate, RrdUpdateSummary, update_rrd_file, update_rrd_file_precise, update_rrd_raw_batch,
    update_rrd_raw_batch_file, update_rrd_raw_values, update_rrd_raw_values_precise,
    update_rrd_raw_values_precise_verbose, update_rrd_raw_values_verbose, update_rrd_text,
    update_rrd_text_file, update_rrd_text_file_quiet, update_rrd_text_quiet, update_rrd_values,
    update_rrd_values_verbose,
};
pub use vdef::{VdefError, VdefFunction, VdefResult, evaluate_vdef};
