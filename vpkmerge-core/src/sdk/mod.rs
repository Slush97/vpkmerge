//! SDK discovery and resourcecompiler execution without a transport or shell.

mod build;
mod compile;
mod config;
mod inspect;
mod preflight;
mod process;
mod sync;

pub use build::{build_resolved, build_source_tree, BuildReport, BuildRequest};
pub use compile::{
    compile, compile_resolved, parse_summary, read_filelist, CompileReport, CompileRequest,
    CompileSummary, ProcessStatus,
};
pub use config::{ResolvedSdkConfig, SdkConfig};
pub use inspect::{
    inspect, status, BuildVersion, Diagnostic, DiagnosticLevel, Freshness, SdkLayout, SdkStatus,
    StageStamp,
};
pub use preflight::map_source;
pub use sync::{sync, sync_resolved, SyncReport};
