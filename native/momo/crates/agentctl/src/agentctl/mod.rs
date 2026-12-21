//! The agent-control service (`momo_*` tools; was `src/main/agent-control/**`): batch H3/H4a.
//!
//! - `journal`: the files the service keeps across launches (9g).
//! - `rules`: the small rules the service and its host read synchronously (9g).
//! - `app`: `momo_app` and `momo_app_list` (9l).

pub mod app;
pub mod bot_folder;
pub mod journal;
pub mod resources;
pub mod rules;
pub mod runtime;
pub mod service;
pub mod spawn_folder;
pub mod target_answer;
pub mod trace;

use crate::server::Registry;

pub fn register(registry: &mut Registry) {
    app::register(registry);
    bot_folder::register(registry);
    runtime::register(registry);
    service::register(registry);
}
