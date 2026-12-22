//! CogZ — Local-first, code-aware engineering cognition runtime.
//!
//! This crate provides the library API used by the CLI and MCP server.
//! The public surface grows phase by phase per the implementation plan.

pub mod bg_lock;
pub mod config;
pub mod configure;
pub mod consolidate;
pub mod context;
pub mod doctor;
pub mod embed;
pub mod files;
pub mod hooks;
pub mod index;
pub mod init;
pub mod mcp;
pub mod net;
pub mod paths;
pub mod search;
pub mod security;
pub mod seeds;
pub mod storage;
pub mod timestamps;
pub mod update;
pub mod volatility;
