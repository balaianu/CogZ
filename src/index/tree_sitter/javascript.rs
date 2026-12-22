//! JavaScript/TypeScript AST extraction — functions, classes, imports.

use serde_json::json;
use tree_sitter::Node;

#[path = "js_ts_types.rs"]
mod js_ts_types;

#[path = "js_edges.rs"]
mod js_edges;

pub(super) use js_edges::extract_javascript_raw_edges;
use js_ts_types::{extract_ts_enum, extract_ts_interface};

use super::{CodeEntity, RawEdge, node_text};

pub(super) fn extract_javascript(
    root: &Node,
    source: &[u8],
    file_path: &str,
    language: &str,
    entities: &mut Vec<CodeEntity>,
) {
    extract_js_scope(root, source, file_path, language, "", entities);
}

/// Recursive scope walk: nested function declarations, methods, and
/// arrow-function constants are real entities however deep they sit.
/// `prefix` is the `::`-separated enclosing path, empty at the root,
/// so top-level names (and their derived UUIDs) are byte-identical to
/// flat extraction — methods still come out titled and qualified
/// `Class::method` because the class body recurses with the class
/// name as its prefix.
fn extract_js_scope(
    node: &Node,
    source: &[u8],
    file_path: &str,
    language: &str,
    prefix: &str,
    entities: &mut Vec<CodeEntity>,
) {
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        match child.kind() {
            "function_declaration" => {
                if let Some(mut entity) = extract_js_function(&child, source, file_path, language) {
                    let bare = entity
                        .properties
                        .get("qualified_name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    qualify_js(&mut entity, prefix);
                    entities.push(entity);
                    if let Some(body) = child.child_by_field_name("body") {
                        let nested = format!("{prefix}{bare}::");
                        extract_js_scope(&body, source, file_path, language, &nested, entities);
                    }
                }
            }
            "class_declaration" => {
                if let Some(mut entity) = extract_js_class(&child, source, file_path, language) {
                    let bare = entity
                        .properties
                        .get("qualified_name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    qualify_js(&mut entity, prefix);
                    entities.push(entity);
                    if let Some(body) = child.child_by_field_name("body") {
                        let nested = format!("{prefix}{bare}::");
                        extract_js_scope(&body, source, file_path, language, &nested, entities);
                    }
                }
            }
            "method_definition" => {
                // Reached by recursing into a class body — the prefix
                // is the class path, so title and qualified_name come
                // out `Class::method` exactly as the flat extractor
                // produced them.
                if let Some(name) = child
                    .child_by_field_name("name")
                    .and_then(|n| node_text(&n, source))
                {
                    let is_static = child.child_by_field_name("static").is_some();
                    let line_start = child.start_position().row + 1;
                    let line_end = child.end_position().row + 1;
                    let signature = node_text(&child, source)
                        .and_then(|c| c.lines().next().map(|l| l.to_string()))
                        .unwrap_or_default();
                    let qualified = format!("{prefix}{name}");
                    if let Some(entity) = CodeEntity::new(
                        "function",
                        qualified.clone(),
                        &child,
                        source,
                        json!({
                            "file_path": file_path,
                            "line_start": line_start,
                            "line_end": line_end,
                            "language": language,
                            "signature": signature,
                            "qualified_name": qualified,
                            "is_static": is_static,
                        }),
                    ) {
                        entities.push(entity);
                    }
                    if let Some(body) = child.child_by_field_name("body") {
                        let nested = format!("{prefix}{name}::");
                        extract_js_scope(&body, source, file_path, language, &nested, entities);
                    }
                }
            }
            "variable_declaration" | "lexical_declaration" => {
                extract_js_variables_scoped(&child, source, file_path, language, prefix, entities);
            }
            "export_statement" => {
                // export is a transparent wrapper — recurse with the
                // same prefix so exported and unexported declarations
                // get identical names.
                extract_js_scope(&child, source, file_path, language, prefix, entities);
            }
            "interface_declaration" if language == "typescript" || language == "tsx" => {
                if let Some(mut entity) = extract_ts_interface(&child, source, file_path, language)
                {
                    qualify_js(&mut entity, prefix);
                    entities.push(entity);
                }
            }
            "enum_declaration" if language == "typescript" || language == "tsx" => {
                if let Some(mut entity) = extract_ts_enum(&child, source, file_path, language) {
                    qualify_js(&mut entity, prefix);
                    entities.push(entity);
                }
            }
            _ => {}
        }
    }
}

/// Prefix an entity's qualified_name with its scope path — a no-op
/// at the root, so flat-extraction names survive unchanged.
fn qualify_js(entity: &mut CodeEntity, prefix: &str) {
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

/// Extract function-valued variable declarations at any depth and
/// recurse into their bodies — arrow-function constants are how half
/// of modern JS defines functions, and they nest freely.
fn extract_js_variables_scoped(
    node: &Node,
    source: &[u8],
    file_path: &str,
    language: &str,
    prefix: &str,
    entities: &mut Vec<CodeEntity>,
) {
    let mut cursor = node.walk();
    for decl in node.named_children(&mut cursor) {
        if decl.kind() != "variable_declarator" {
            continue;
        }
        let name = match decl
            .child_by_field_name("name")
            .and_then(|n| node_text(&n, source))
        {
            Some(n) => n,
            None => continue,
        };
        let value_node = match decl.child_by_field_name("value") {
            Some(v) => v,
            None => continue,
        };
        if !matches!(value_node.kind(), "arrow_function" | "function_expression") {
            continue;
        }
        let line_start = decl.start_position().row + 1;
        let line_end = decl.end_position().row + 1;
        let signature = node_text(&decl, source)
            .and_then(|c| c.lines().next().map(|l| l.to_string()))
            .unwrap_or_default();
        let qualified = format!("{prefix}{name}");
        if let Some(entity) = CodeEntity::new(
            "function",
            name.clone(),
            &decl,
            source,
            json!({
                "file_path": file_path,
                "line_start": line_start,
                "line_end": line_end,
                "language": language,
                "signature": signature,
                "qualified_name": qualified,
                "kind": "arrow_function",
            }),
        ) {
            entities.push(entity);
        }
        if let Some(body) = value_node.child_by_field_name("body") {
            let nested = format!("{prefix}{name}::");
            extract_js_scope(&body, source, file_path, language, &nested, entities);
        }
    }
}

fn extract_js_function(
    node: &Node,
    source: &[u8],
    file_path: &str,
    language: &str,
) -> Option<CodeEntity> {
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
            "language": language,
            "signature": signature,
            "qualified_name": name,
        }),
    )
}

fn extract_js_class(
    node: &Node,
    source: &[u8],
    file_path: &str,
    language: &str,
) -> Option<CodeEntity> {
    let name_node = node.child_by_field_name("name")?;
    let name = node_text(&name_node, source)?;
    let line_start = node.start_position().row + 1;
    let line_end = node.end_position().row + 1;

    let superclass = node
        .child_by_field_name("superclass")
        .or_else(|| {
            // tree-sitter-javascript uses class_heritage, not superclass field
            let mut cursor = node.walk();
            node.named_children(&mut cursor)
                .find(|c| c.kind() == "class_heritage")
        })
        .and_then(|sc| sc.named_child(0).and_then(|v| node_text(&v, source)));

    CodeEntity::new(
        "class",
        name.clone(),
        node,
        source,
        json!({
            "file_path": file_path,
            "line_start": line_start,
            "line_end": line_end,
            "language": language,
            "qualified_name": name,
            "superclass": superclass,
        }),
    )
}

// ── JS/TS raw edge extraction ──────────────────────────────────────
