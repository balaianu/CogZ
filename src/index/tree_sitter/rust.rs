//! Rust AST extraction — functions, types, impls, modules.

use serde_json::json;
use tree_sitter::Node;

use super::{CodeEntity, node_text};

pub(super) fn extract_rust(
    root: &Node,
    source: &[u8],
    file_path: &str,
    entities: &mut Vec<CodeEntity>,
) {
    extract_rust_scope(root, source, file_path, "", entities);
}

/// Recursive scope walk: inline modules, impls, and function bodies
/// are all scopes whose contents are real entities. `prefix` is the
/// `::`-separated path of the enclosing scope and prepends every
/// qualified name inside it — empty at the root, so top-level names
/// (and their derived UUIDs) are byte-identical to flat extraction.
/// Methods come out as `Type::method` exactly as before, because the
/// impl body recurses with the type name as its prefix.
fn extract_rust_scope(
    node: &Node,
    source: &[u8],
    file_path: &str,
    prefix: &str,
    entities: &mut Vec<CodeEntity>,
) {
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        match child.kind() {
            "function_item" => {
                if let Some(mut entity) = extract_rust_function(&child, source, file_path) {
                    let bare = entity
                        .properties
                        .get("qualified_name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    qualify(&mut entity, prefix);
                    entities.push(entity);
                    if let Some(body) = child.child_by_field_name("body") {
                        let nested = format!("{prefix}{bare}::");
                        extract_rust_scope(&body, source, file_path, &nested, entities);
                    }
                }
            }
            "struct_item" | "enum_item" => {
                if let Some(mut entity) = extract_rust_type(&child, source, file_path, child.kind())
                {
                    qualify(&mut entity, prefix);
                    entities.push(entity);
                }
            }
            "trait_item" => {
                if let Some(mut entity) = extract_rust_type(&child, source, file_path, child.kind())
                {
                    qualify(&mut entity, prefix);
                    entities.push(entity);
                }
                // Trait bodies hold default method implementations —
                // real executable behavior that belongs in the index
                // exactly like impl methods.
                if let Some(body) = child.child_by_field_name("body") {
                    let type_name = child
                        .child_by_field_name("name")
                        .and_then(|n| node_text(&n, source))
                        .unwrap_or_default();
                    let nested = format!("{prefix}{type_name}::");
                    extract_rust_scope(&body, source, file_path, &nested, entities);
                }
            }
            "impl_item" => {
                if let Some(mut entity) = extract_rust_impl(&child, source, file_path) {
                    qualify(&mut entity, prefix);
                    entities.push(entity);
                }
                if let Some(body) = child.child_by_field_name("body") {
                    let type_name = child
                        .child_by_field_name("type")
                        .and_then(|n| node_text(&n, source))
                        .unwrap_or_default();
                    let nested = format!("{prefix}{type_name}::");
                    extract_rust_scope(&body, source, file_path, &nested, entities);
                }
            }
            "mod_item" => {
                if let Some(mut entity) = extract_rust_module(&child, source, file_path) {
                    qualify_module(&mut entity, prefix);
                    entities.push(entity);
                }
                if let Some(body) = child.child_by_field_name("body") {
                    let mod_name = child
                        .child_by_field_name("name")
                        .and_then(|n| node_text(&n, source))
                        .unwrap_or_default();
                    let nested = format!("{prefix}{mod_name}::");
                    extract_rust_scope(&body, source, file_path, &nested, entities);
                }
            }
            _ => {}
        }
    }
}

/// Prefix an entity's qualified_name with its module path. A no-op at
/// the root — the whole point is that flat extraction names survive.
fn qualify(entity: &mut CodeEntity, prefix: &str) {
    if prefix.is_empty() {
        return;
    }
    if let Some(props) = entity.properties.as_object_mut()
        && let Some(q) = props
            .get("qualified_name")
            .and_then(|v| v.as_str())
            .map(str::to_string)
    {
        props.insert("qualified_name".to_string(), json!(format!("{prefix}{q}")));
    }
}

/// Modules carry their path in `module_path` rather than
/// `qualified_name`; prefix that instead.
fn qualify_module(entity: &mut CodeEntity, prefix: &str) {
    if prefix.is_empty() {
        return;
    }
    if let Some(props) = entity.properties.as_object_mut()
        && let Some(q) = props
            .get("module_path")
            .and_then(|v| v.as_str())
            .map(str::to_string)
    {
        let trimmed = prefix.trim_end_matches("::");
        props.insert("module_path".to_string(), json!(format!("{trimmed}::{q}")));
    }
}

fn extract_rust_function(node: &Node, source: &[u8], file_path: &str) -> Option<CodeEntity> {
    let name_node = node.child_by_field_name("name")?;
    let name = node_text(&name_node, source)?;
    let line_start = node.start_position().row + 1;
    let line_end = node.end_position().row + 1;
    let signature = node_text(node, source)?
        .lines()
        .next()
        .unwrap_or("")
        .to_string();

    CodeEntity::new(
        "function",
        name.clone(),
        node,
        source,
        json!({
            "file_path": file_path,
            "line_start": line_start,
            "line_end": line_end,
            "language": "rust",
            "signature": signature,
            "qualified_name": name,
        }),
    )
}

fn extract_rust_type(
    node: &Node,
    source: &[u8],
    file_path: &str,
    kind: &str,
) -> Option<CodeEntity> {
    let name_node = node.child_by_field_name("name")?;
    let name = node_text(&name_node, source)?;
    let line_start = node.start_position().row + 1;
    let line_end = node.end_position().row + 1;

    CodeEntity::new(
        "class",
        name.clone(),
        node,
        source,
        json!({
            "file_path": file_path,
            "line_start": line_start,
            "line_end": line_end,
            "language": "rust",
            "qualified_name": name,
            "kind": kind,
        }),
    )
}

fn extract_rust_impl(node: &Node, source: &[u8], file_path: &str) -> Option<CodeEntity> {
    let type_node = node.child_by_field_name("type")?;
    let type_name = node_text(&type_node, source)?;
    let trait_name = node
        .child_by_field_name("trait")
        .and_then(|n| node_text(&n, source));
    let line_start = node.start_position().row + 1;
    let line_end = node.end_position().row + 1;

    let title = match &trait_name {
        Some(trait_) => format!("impl {trait_} for {type_name}"),
        None => format!("impl {type_name}"),
    };

    let qualified_name = match &trait_name {
        Some(trait_) => format!("impl {trait_} for {type_name}"),
        None => format!("impl {type_name}"),
    };

    CodeEntity::new(
        "class",
        title,
        node,
        source,
        json!({
            "file_path": file_path,
            "line_start": line_start,
            "line_end": line_end,
            "language": "rust",
            "qualified_name": qualified_name,
            "kind": "impl",
            "trait": trait_name,
        }),
    )
}

fn extract_rust_module(node: &Node, source: &[u8], file_path: &str) -> Option<CodeEntity> {
    let name_node = node.child_by_field_name("name")?;
    let name = node_text(&name_node, source)?;

    CodeEntity::new(
        "module",
        name.clone(),
        node,
        source,
        json!({
            "file_path": file_path,
            "language": "rust",
            "module_path": name,
        }),
    )
}
