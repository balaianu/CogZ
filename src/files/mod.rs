//! File layer — canonical markdown entity files and DB synchronization.
//!
//! Files are the source of truth. The database is a derived index.
//! This module handles reading, writing, and syncing entity files
//! to the storage layer.

pub(crate) mod atomic;
pub(crate) mod duplicates;
pub mod embed_sync;
pub mod entities;
pub mod events;
pub mod fm_json;
pub mod fm_serialize;
pub mod frontmatter;
pub mod hash;
pub mod refs;
pub mod reject;
pub mod scan;
pub mod slugs;
pub mod sync;
mod yaml_escape;

pub use entities::{EntityFile, FileEntityType, read_entity_file, slugify, write_entity_file};
pub use frontmatter::{FmValue, Frontmatter, FrontmatterError};
pub use hash::{content_hash, semantic_hash};
pub use scan::scan_entity_files;
pub use sync::{SyncError, SyncResult, sync_all, sync_incremental, sync_single_file};
