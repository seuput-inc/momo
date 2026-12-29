//! A private, ordinary Git repository holds only Markdown. Search state is
//! disposable. The publication journal and proposal receipts are durable.

pub mod curator;
mod diagnostics;
mod error;
mod firewall;
mod git;
mod inbox;
mod index;
mod repository;
mod service;
mod storage;
mod sync;
mod templates;
mod watch;

pub use diagnostics::{LearningOutcome, PipelineEvent, QuorumReason, QuorumStatus};
pub use error::{AgentDenial, Error, Result};
pub use service::{Authority, Changes, Channel, HomeRepo};
use storage::open_database;

/// Recheck metadata decoded from a skill before exposing it to another lane.
pub fn validate_skill_text(text: &str) -> Result<()> {
    firewall::validate_text(text)
}
