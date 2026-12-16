//! Engine-independent core of phantomrows.
//!
//! The crate deliberately knows nothing about any particular database. It
//! holds the plan model that every engine is translated into, the shape
//! comparison the merge gate is built on, the rules that turn a comparison
//! into findings, and the renderers for those findings.
//!
//! The one piece of engine awareness that does live here is
//! [`Capabilities`]: what a shadow database of a given engine can and cannot
//! be trusted to reproduce. That is not a style choice. `bench/RESULTS.md`
//! measures PostgreSQL reproducing 12 of 12 plan shapes against MySQL's and
//! MariaDB's inability to reproduce any indexed range selectivity, and the
//! rules must refuse to gate on what the measurement says is not there.

pub mod capabilities;
pub mod envelope;
pub mod plan;
pub mod redact;
pub mod report;
pub mod rules;

pub use capabilities::Capabilities;
pub use envelope::{Engine, Envelope, FORMAT};
pub use plan::{PlanNode, QueryPlan, Shape};
pub use redact::{RedactionMode, RedactionReport};
pub use report::{Format, Report};
pub use rules::{Finding, RuleId, Severity, Thresholds, evaluate};

/// Errors that do not belong to any one engine.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("unsupported statistics format {found:?}; this build understands {expected:?}")]
    Format {
        found: String,
        expected: &'static str,
    },
    #[error(
        "statistics were exported from {exported} but the target is {target}; \
         re-export against the target engine"
    )]
    EngineMismatch { exported: Engine, target: Engine },
    #[error("could not understand the plan returned by the database: {0}")]
    Plan(String),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

pub type Result<T> = std::result::Result<T, Error>;
