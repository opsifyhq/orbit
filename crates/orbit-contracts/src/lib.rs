//! Contracts shared across the control plane, workers and harness adapters.
//!
//! These types are deliberately independent of HTTP and SQL. Adapters implement the
//! traits here; the control plane only ever sees these structures.

pub mod artifact;
pub mod binding;
pub mod checks;
pub mod completion;
pub mod connector;
pub mod decision;
pub mod delivery;
pub mod events;
pub mod harness;
pub mod image_policy;
pub mod incident;
pub mod intake;
pub mod issue_sync;
pub mod output;
pub mod portable;
pub mod proposal;
pub mod provider;
pub mod reporting;
pub mod responsibility;
pub mod review;
pub mod source_claim;
pub mod step_result;
pub mod task_request;
pub mod telemetry;
pub mod tools;
pub mod work;
pub mod work_contract;
pub mod work_decision;
pub mod worker;

pub use connector::*;
pub use decision::*;
pub use events::*;
pub use harness::*;
pub use output::*;
pub use provider::*;
pub use tools::*;
pub use worker::*;
pub mod manifest;
pub mod operations;
