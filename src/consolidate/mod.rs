//! Consolidation — dedup, contradiction detection, promotion, merge.
//!
//! Every insert triggers lightweight dedup and (when the NLI model is
//! available) contradiction detection. Promotion and merge are
//! background operations triggered by `cogz consolidate` or the
//! `consolidate` MCP tool.

pub mod contradict;
pub mod dedup;
mod dedup_title;
pub mod merge;
pub mod numgate;
pub mod promote;
pub(crate) mod supersede;

pub use dedup::{
    DedupResult, DuplicateWarning, RejectedMatch, check_duplicate, confirm_duplicate_nli,
};
