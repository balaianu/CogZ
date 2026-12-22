//! Entity file I/O — read and write canonical markdown entity files.
//!
//! Each entity file has YAML frontmatter (id, title, type, status,
//! timestamps, references) and a markdown body. Type-specific fields
//! live in the frontmatter alongside the common fields.

use std::path::{Path, PathBuf};

use uuid::Uuid;

use super::FrontmatterError;
use super::frontmatter::{FmValue, Frontmatter};
use super::slugs::slug_or_id;

pub use super::slugs::{sanitize_category, slug_with_hash, slugify};

#[cfg(test)]
pub(crate) use super::slugs::MAX_SLUG_LEN;

/// Convert a frontmatter value to a JSON value for storage in the
/// entity `properties` field.
pub fn fm_value_to_json(value: &FmValue) -> serde_json::Value {
    match value {
        FmValue::String(s) => serde_json::Value::String(s.clone()),
        FmValue::Float(f) => {
            serde_json::Value::Number(serde_json::Number::from_f64(*f).unwrap_or(0.into()))
        }
        FmValue::Int(i) => serde_json::Value::Number((*i).into()),
        FmValue::Bool(b) => serde_json::Value::Bool(*b),
        FmValue::Array(a) => serde_json::Value::Array(
            a.iter()
                .map(|s| serde_json::Value::String(s.clone()))
                .collect(),
        ),
    }
}

/// The entity types that are file-backed (not code entities).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileEntityType {
    Observation,
    Rule,
    Knowledge,
}

impl FileEntityType {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Observation => "observation",
            Self::Rule => "rule",
            Self::Knowledge => "knowledge",
        }
    }
}

impl std::str::FromStr for FileEntityType {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "observation" => Ok(Self::Observation),
            "rule" => Ok(Self::Rule),
            "knowledge" => Ok(Self::Knowledge),
            _ => Err(format!("invalid file entity type: {}", s)),
        }
    }
}

/// A parsed entity file — frontmatter + body.
#[derive(Debug, Clone)]
pub struct EntityFile {
    pub id: String,
    pub title: String,
    pub entity_type: FileEntityType,
    pub status: String,
    pub created_at: String,
    pub updated_at: String,
    pub references: Vec<String>,
    /// All frontmatter entries, including type-specific fields.
    pub frontmatter: Frontmatter,
    /// The markdown body (content after frontmatter).
    pub body: String,
}

impl EntityFile {
    /// Create a new entity file with a fresh UUID and current timestamps.
    pub fn new(title: &str, entity_type: FileEntityType, body: &str) -> Self {
        let now = crate::timestamps::now_rfc3339();
        let id = Uuid::new_v4().to_string();
        Self {
            id,
            title: title.to_string(),
            entity_type,
            status: "active".to_string(),
            created_at: now.clone(),
            updated_at: now,
            references: Vec::new(),
            frontmatter: Frontmatter::new(),
            body: body.to_string(),
        }
    }

    /// Build the full file content (frontmatter + body).
    pub fn to_file_content(&self) -> String {
        // Start with common fields in canonical order
        let mut fm = Frontmatter::new();
        fm.insert("id", FmValue::String(self.id.clone()));
        fm.insert("title", FmValue::String(self.title.clone()));
        fm.insert(
            "type",
            FmValue::String(self.entity_type.as_str().to_string()),
        );
        fm.insert("status", FmValue::String(self.status.clone()));
        fm.insert("created_at", FmValue::String(self.created_at.clone()));
        fm.insert("updated_at", FmValue::String(self.updated_at.clone()));
        fm.insert("references", FmValue::Array(self.references.clone()));

        // Merge in any extra frontmatter fields (type-specific)
        for (key, value) in &self.frontmatter.entries {
            // Skip fields we've already set
            if !matches!(
                key.as_str(),
                "id" | "title" | "type" | "status" | "created_at" | "updated_at" | "references"
            ) {
                fm.insert(key, value.clone());
            }
        }

        let fm_text = super::frontmatter::serialize(&fm);
        format!("---\n{}---\n\n{}", fm_text, self.body)
    }

    /// Parse an entity file from its full text content.
    pub fn from_content(content: &str) -> Result<Self, FrontmatterError> {
        let (fm_text, body) = super::frontmatter::split_frontmatter(content)?;
        let fm = super::frontmatter::parse(&fm_text)?;

        let id = fm
            .get("id")
            .and_then(|v| v.as_str())
            .ok_or(FrontmatterError::Parse {
                line: 0,
                message: "missing required field: id".to_string(),
            })?
            .to_string();

        // Validate that the ID is a well-formed UUID. Entity IDs must
        // be UUIDs to preserve the self-contained, portable invariant
        // — non-UUID IDs would break references and DB rebuilds.
        if uuid::Uuid::parse_str(&id).is_err() {
            return Err(FrontmatterError::Parse {
                line: 0,
                message: format!("invalid id '{}': must be a valid UUID", id),
            });
        }

        let title = fm
            .get("title")
            .and_then(|v| v.as_str())
            .ok_or(FrontmatterError::Parse {
                line: 0,
                message: "missing required field: title".to_string(),
            })?
            .to_string();

        let type_str = fm
            .get("type")
            .and_then(|v| v.as_str())
            .ok_or(FrontmatterError::Parse {
                line: 0,
                message: "missing required field: type".to_string(),
            })?;

        let entity_type =
            type_str
                .parse::<FileEntityType>()
                .map_err(|_| FrontmatterError::Parse {
                    line: 0,
                    message: format!("invalid entity type: {}", type_str),
                })?;

        let status = fm
            .get("status")
            .and_then(|v| v.as_str())
            .unwrap_or("active");
        if !crate::storage::status::is_valid_status(status) {
            return Err(FrontmatterError::Parse {
                line: 0,
                message: format!(
                    "invalid status '{}': must be one of active, stale, superseded, rejected, pruned",
                    status
                ),
            });
        }
        let status = status.to_string();

        if let Some(v) = fm.get("volatility").and_then(|v| v.as_str())
            && !crate::volatility::is_valid(v)
        {
            return Err(FrontmatterError::Parse {
                line: 0,
                message: format!("invalid volatility '{}': must be one of living, record", v),
            });
        }

        let created_at = fm
            .get("created_at")
            .and_then(|v| v.as_str())
            .ok_or(FrontmatterError::Parse {
                line: 0,
                message: "missing required field: created_at".to_string(),
            })?
            .to_string();
        if chrono::DateTime::parse_from_rfc3339(&created_at).is_err() {
            return Err(FrontmatterError::Parse {
                line: 0,
                message: format!(
                    "invalid created_at '{created_at}': must be RFC 3339 (e.g. 2026-08-27T12:00:00Z)"
                ),
            });
        }

        let updated_at = fm
            .get("updated_at")
            .and_then(|v| v.as_str())
            .ok_or(FrontmatterError::Parse {
                line: 0,
                message: "missing required field: updated_at".to_string(),
            })?
            .to_string();
        if chrono::DateTime::parse_from_rfc3339(&updated_at).is_err() {
            return Err(FrontmatterError::Parse {
                line: 0,
                message: format!(
                    "invalid updated_at '{updated_at}': must be RFC 3339 (e.g. 2026-08-27T12:00:00Z)"
                ),
            });
        }

        let references = fm
            .get("references")
            .and_then(|v| v.as_array())
            .map(|a| a.to_vec())
            .unwrap_or_default();

        // Validate that every reference ID is a well-formed UUID.
        // Dangling or malformed references break graph edges and
        // DB rebuilds.
        for ref_id in &references {
            if uuid::Uuid::parse_str(ref_id).is_err() {
                return Err(FrontmatterError::Parse {
                    line: 0,
                    message: format!("invalid reference '{}': must be a valid UUID", ref_id),
                });
            }
        }

        Ok(Self {
            id,
            title,
            entity_type,
            status,
            created_at,
            updated_at,
            references,
            frontmatter: fm,
            body,
        })
    }

    /// Compute the expected file path for this entity.
    ///
    /// - Knowledge: `.cogz/knowledge/<category>/<slug>.md`
    /// - Rule: `.cogz/rules/<slug>.md`
    /// - Observation: `.cogz/observations/<year-month>/<uuid>.md`
    pub fn file_path(&self, cogz_dir: &Path) -> PathBuf {
        match self.entity_type {
            FileEntityType::Knowledge => {
                let category = self
                    .frontmatter
                    .get("category")
                    .and_then(|v| v.as_str())
                    .unwrap_or("uncategorized");
                let safe_category = sanitize_category(category);
                // A title with no transliterable characters slugifies
                // to empty — fall back to the UUID or every such
                // entity collides on `<category>/.md`.
                let slug = slug_or_id(&self.title, &self.id);
                cogz_dir
                    .join("knowledge")
                    .join(safe_category)
                    .join(format!("{}.md", slug))
            }
            FileEntityType::Rule => {
                let slug = slug_or_id(&self.title, &self.id);
                cogz_dir.join("rules").join(format!("{}.md", slug))
            }
            FileEntityType::Observation => {
                // Year-month comes from the parsed timestamp — string
                // slicing trusts whatever prefix the file carried;
                // from_content guarantees RFC 3339 so parse succeeds.
                let year_month = chrono::DateTime::parse_from_rfc3339(&self.created_at)
                    .map(|d| d.format("%Y-%m").to_string())
                    .unwrap_or_else(|_| "unknown".to_string());
                cogz_dir
                    .join("observations")
                    .join(year_month)
                    .join(format!("{}.md", self.id))
            }
        }
    }

    /// Compute the file path, appending a short hash suffix if a
    /// different entity already owns the slug-based path. This
    /// prevents silent overwrites when two knowledge entries or rules
    /// have titles that slugify identically.
    ///
    /// Observations use UUID-based filenames and never collide.
    pub fn file_path_safe(&self, cogz_dir: &Path) -> PathBuf {
        let path = self.file_path(cogz_dir);
        if self.entity_type == FileEntityType::Observation {
            return path;
        }
        if !path.exists() {
            return path;
        }
        // File exists — check if it belongs to this entity already.
        if let Ok(existing) = read_entity_file(&path)
            && existing.id == self.id
        {
            return path; // Same entity, safe to overwrite.
        }
        // Collision: a different entity owns this path. Use slug + hash.
        let slug = slugify(&self.title);
        let hashed = slug_with_hash(&slug, &self.id);
        match self.entity_type {
            FileEntityType::Knowledge => {
                let category = self
                    .frontmatter
                    .get("category")
                    .and_then(|v| v.as_str())
                    .unwrap_or("uncategorized");
                let safe_category = sanitize_category(category);
                cogz_dir
                    .join("knowledge")
                    .join(safe_category)
                    .join(format!("{}.md", hashed))
            }
            FileEntityType::Rule => cogz_dir.join("rules").join(format!("{}.md", hashed)),
            FileEntityType::Observation => path, // unreachable
        }
    }
}

/// Read an entity file from disk.
pub fn read_entity_file(path: &Path) -> Result<EntityFile, FrontmatterError> {
    let content = std::fs::read_to_string(path).map_err(|e| FrontmatterError::Parse {
        line: 0,
        message: format!("failed to read {}: {}", path.display(), e),
    })?;
    EntityFile::from_content(&content)
}

/// Write an entity file to disk. Creates parent directories as needed.
/// Refuses to write content the parser cannot read back — a canonical
/// file that fails `from_content` would poison every later sync.
/// The write is atomic: the existing file is never truncated in place.
pub fn write_entity_file(path: &Path, entity: &EntityFile) -> Result<(), std::io::Error> {
    let content = entity.to_file_content();
    EntityFile::from_content(&content).map_err(|e| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("entity content does not round-trip through the parser: {e}"),
        )
    })?;
    crate::security::containment::ensure_no_symlinked_entity_dirs(path)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    crate::files::atomic::atomic_write(path, content.as_bytes())
}

#[cfg(test)]
#[path = "entities_tests.rs"]
mod tests;
