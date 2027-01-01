//! The client's own state on this machine: settings, bindings, files and logs, the window, the
//! frame limit and its clocks, the pipeline warm pass.

pub(crate) mod account_data;
pub(crate) mod async_clock;
pub(crate) mod bindings;
pub(crate) mod chr_classes;
pub(crate) mod client_logs;
pub(crate) mod console;
pub(crate) mod cvars;
pub(crate) mod fps_limit;
pub(crate) mod local_state;
pub(crate) mod locale_names;
pub(crate) mod loose_files;
/// Ships in part (the FPS journal and the clocks it reads); the rest is `dev`.
pub(crate) mod perf;
pub(crate) mod pipe_warm;
pub(crate) mod query_cache;
pub(crate) mod screenshot;
pub(crate) mod video;
pub(crate) mod wdb;
