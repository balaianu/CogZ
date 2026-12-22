//! Python AST extraction — functions, classes, files, raw edges.

use serde_json::json;
use tree_sitter::Node;

use super::{CodeEntity, RawEdge, node_text};

pub(super) fn extract_python(
    root: &Node,
    source: &[u8],
    file_path: &str,
    entities: &mut Vec<CodeEntity>,
) {
    extract_python_scope(root, source, file_path, "", entities);
}

/// Recursive scope walk: nested defs inside function and class bodies
/// are real entities — a large share of Python logic lives in inner
/// functions. `prefix` is the `::`-separated enclosing path, empty at
/// the root, so top-level and method names (and their derived UUIDs)
/// are byte-identical to flat extraction: a class body recurses with
/// the class name as prefix, producing the same `Class::method`
/// qualified names the flat method extractor produced.
fn extract_python_scope(
    node: &Node,
    source: &[u8],
    file_path: &str,
    prefix: &str,
    entities: &mut Vec<CodeEntity>,
) {
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        // Decorated definitions nest the real function/class under a
        // decorated_definition node's `definition` field — unwrap or
        // @deco definitions vanish from the index entirely.
        let child = if child.kind() == "decorated_definition" {
            match child.child_by_field_name("definition") {
                Some(def) => def,
                None => continue,
            }
        } else {
            child
        };
        match child.kind() {
            "function_definition" => {
                if let Some(mut entity) = extract_python_function(&child, source, file_path) {
                    let bare = entity
                        .properties
                        .get("qualified_name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    qualify_python(&mut entity, prefix);
                    entities.push(entity);
                    if let Some(body) = child.child_by_field_name("body") {
                        let nested = format!("{prefix}{bare}::");
                        extract_python_scope(&body, source, file_path, &nested, entities);
                    }
                }
            }
            "class_definition" => {
                if let Some(mut entity) = extract_python_class(&child, source, file_path) {
                    let bare = entity
                        .properties
                        .get("qualified_name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    qualify_python(&mut entity, prefix);
                    entities.push(entity);
                    if let Some(body) = child.child_by_field_name("body") {
                        let nested = format!("{prefix}{bare}::");
                        extract_python_scope(&body, source, file_path, &nested, entities);
                    }
                }
            }
            _ => {}
        }
    }
}

/// Prefix an entity's qualified_name with its scope path — a no-op
/// at the root, so flat-extraction names survive unchanged.
fn qualify_python(entity: &mut CodeEntity, prefix: &str) {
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

fn extract_python_function(node: &Node, source: &[u8], file_path: &str) -> Option<CodeEntity> {
    let name_node = node.child_by_field_name("name")?;
    let name = node_text(&name_node, source)?;
    let line_start = node.start_position().row + 1;
    let line_end = node.end_position().row + 1;

    let signature = node_text(node, source)?
        .lines()
        .take_while(|l| !l.trim_start().starts_with('"') && !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n");

    CodeEntity::new(
        "function",
        name.clone(),
        node,
        source,
        json!({
            "file_path": file_path,
            "line_start": line_start,
            "line_end": line_end,
            "language": "python",
            "signature": signature,
            "qualified_name": name,
        }),
    )
}

fn extract_python_class(node: &Node, source: &[u8], file_path: &str) -> Option<CodeEntity> {
    let name_node = node.child_by_field_name("name")?;
    let name = node_text(&name_node, source)?;
    let line_start = node.start_position().row + 1;
    let line_end = node.end_position().row + 1;

    let superclasses: Vec<String> = node
        .child_by_field_name("superclasses")
        .map(|sc| {
            let mut cursor = sc.walk();
            sc.named_children(&mut cursor)
                .filter_map(|c| node_text(&c, source))
                .collect()
        })
        .unwrap_or_default();

    CodeEntity::new(
        "class",
        name.clone(),
        node,
        source,
        json!({
            "file_path": file_path,
            "line_start": line_start,
            "line_end": line_end,
            "language": "python",
            "qualified_name": name,
            "superclasses": superclasses,
        }),
    )
}

// ── Python raw edge extraction ────────────────────────────────────

pub(super) fn extract_python_raw_edges(
    root: &Node,
    source: &[u8],
    file_path: &str,
    edges: &mut Vec<RawEdge>,
) {
    extract_python_edges_scope(root, source, file_path, "", edges);
}

/// Recursive scope walk mirroring entity extraction — calls inside
/// nested defs belong to the nested function, and the same `::`
/// prefixes keep sources resolvable to the entities the recursive
/// extractor now produces. Methods come out as `Class::method`
/// because the class body recurses with the class name as prefix.
fn extract_python_edges_scope(
    node: &Node,
    source: &[u8],
    file_path: &str,
    prefix: &str,
    edges: &mut Vec<RawEdge>,
) {
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        // Same decorated_definition unwrap as the entity walker —
        // otherwise decorated functions contribute no call edges.
        let child = if child.kind() == "decorated_definition" {
            match child.child_by_field_name("definition") {
                Some(def) => def,
                None => continue,
            }
        } else {
            child
        };
        match child.kind() {
            "import_statement" | "import_from_statement" => {
                let mut imp_cursor = child.walk();
                for part in child.named_children(&mut imp_cursor) {
                    let name = node_text(&part, source).unwrap_or_default();
                    if !name.is_empty() {
                        edges.push(RawEdge {
                            source_type: "file",
                            source_name: file_path.to_string(),
                            target_name: name,
                            edge_type: "imports",
                        });
                    }
                }
            }
            "function_definition" => {
                let func_name = child
                    .child_by_field_name("name")
                    .and_then(|n| node_text(&n, source))
                    .unwrap_or_default();
                if !func_name.is_empty() {
                    let qualified = format!("{prefix}{func_name}");
                    collect_python_calls(&child, source, "function", &qualified, edges);
                    if let Some(body) = child.child_by_field_name("body") {
                        let nested = format!("{qualified}::");
                        extract_python_edges_scope(&body, source, file_path, &nested, edges);
                    }
                }
            }
            "class_definition" => {
                let class_name = child
                    .child_by_field_name("name")
                    .and_then(|n| node_text(&n, source))
                    .unwrap_or_default();
                if let Some(sc_node) = child.child_by_field_name("superclasses") {
                    let mut sc_cursor = sc_node.walk();
                    for sc in sc_node.named_children(&mut sc_cursor) {
                        let sc_name = node_text(&sc, source).unwrap_or_default();
                        if !sc_name.is_empty() && !class_name.is_empty() {
                            edges.push(RawEdge {
                                source_type: "class",
                                source_name: format!("{prefix}{class_name}"),
                                target_name: sc_name,
                                edge_type: "extends",
                            });
                        }
                    }
                }
                if let Some(body) = child.child_by_field_name("body") {
                    let nested = format!("{prefix}{class_name}::");
                    extract_python_edges_scope(&body, source, file_path, &nested, edges);
                }
            }
            _ => {}
        }
    }
}

fn collect_python_calls(
    node: &Node,
    source: &[u8],
    source_type: &'static str,
    source_name: &str,
    edges: &mut Vec<RawEdge>,
) {
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        collect_python_calls_scoped(&child, source, source_type, source_name, edges);
    }
}

/// Descend collecting calls, but do not cross into nested function
/// or class bodies: a nested def is its own entity now and owns the
/// calls it makes — attributing them to the outer def would double
/// every edge.
fn collect_python_calls_scoped(
    node: &Node,
    source: &[u8],
    source_type: &'static str,
    source_name: &str,
    edges: &mut Vec<RawEdge>,
) {
    if node.kind() == "function_definition" || node.kind() == "class_definition" {
        return;
    }
    if node.kind() == "call"
        && let Some(func_node) = node.child_by_field_name("function")
    {
        let call_name = node_text(&func_node, source).unwrap_or_default();
        if !call_name.is_empty() {
            edges.push(RawEdge {
                source_type,
                source_name: source_name.to_string(),
                target_name: call_name,
                edge_type: "calls",
            });
        }
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        collect_python_calls_scoped(&child, source, source_type, source_name, edges);
    }
}
