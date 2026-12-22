//! Secret detection — prevents secrets from entering canonical files.
//!
//! Knowledge, rules, and observations are all committed to git in
//! team-sharing mode. This module scans entity content before write
//! and rejects if a secret pattern is found.

pub mod containment;
pub mod injection;
pub mod scan;

pub use containment::ensure_writeable_leaf;
pub use injection::{InjectionHit, scan_rule_content};
pub use scan::{ScanResult, redact_secrets, scan_content};
