//! Headless workspace application. OS ownership is isolated from terminal semantics.
mod api;
mod api_cli;
mod api_help;
mod api_observe;
mod api_output;
mod api_wait;
mod cli;
mod commands;
mod config_cli;
mod config_sync;
mod device_probes;
mod files;
mod frames;
mod handoff;
mod handoff_io;
#[cfg(feature = "heap-profile")]
mod heap_profile;
mod inotify;
mod jobs;
mod manage_script;
mod master_history;
mod masters;
pub mod process;
pub mod queue;
mod reactor;
mod remote_connect;
mod remote_install;
mod service;
mod service_handoff;
mod service_io;
mod service_upgrade;
mod ssh;
mod state;
mod terminal_view;
mod upgrade_io;
pub use cli::run;
pub use service::serve;

#[cfg(test)]
mod perf_tests;

#[cfg(test)]
mod changed_frame_perf;

#[cfg(all(test, target_env = "gnu"))]
mod heap_perf;
