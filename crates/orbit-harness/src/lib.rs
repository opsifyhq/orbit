//! Harness adapters and the harness registry.
//!
//! See `docs/architecture/runtime-contract.md`. Adapters never touch PostgreSQL, HTTP or
//! the frontend. The control plane only stores their descriptors and capabilities; the
//! worker executes them.

pub mod claude_code;
pub mod mock;
mod mock_script;
pub mod opencode;
mod opencode_instance;
pub mod paths;
pub mod pi;
pub mod planned;
mod process;
mod process_env;
mod prompt;
pub mod registry;
mod stream;
pub mod testing;

pub use claude_code::ClaudeCodeHarnessAdapter;
pub use mock::MockHarnessAdapter;
pub use opencode::OpenCodeHarnessAdapter;
pub use pi::PiHarnessAdapter;
pub use planned::DescriptorOnlyAdapter;
pub use registry::HarnessRegistry;

pub use orbit_contracts::{
    ExecutionOutcome, ExecutionRequest, HarnessAdapter, HarnessCapabilities, HarnessConfig,
    HarnessDescriptor, HarnessError, HarnessErrorKind, HarnessEvent, HarnessEventKind,
    HarnessHealth,
};
