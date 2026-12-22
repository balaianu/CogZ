//! Rust raw edge extraction — calls, imports, extends.
//!
//! Produces `RawEdge` values with unresolved name references from a
//! single AST walk. The `code_graph` module resolves these to UUIDs.

use tree_sitter::Node;

use super::{RawEdge, node_text};

pub(super) fn extract_rust_raw_edges(
    root: &Node,
    source: &[u8],
    file_path: &str,
    edges: &mut Vec<RawEdge>,
) {
    extract_rust_edges_scope(root, source, file_path, "", edges);
}

/// Recursive scope walk mirroring entity extraction — a call inside
/// an inline `mod tests` belongs to the test function that makes it,
/// and the same `::` prefixes keep sources resolvable to the entities
/// the recursive extractor now produces.
fn extract_rust_edges_scope(
    node: &Node,
    source: &[u8],
    file_path: &str,
    prefix: &str,
    edges: &mut Vec<RawEdge>,
) {
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        match child.kind() {
            "use_declaration" => {
                if let Some(arg) = child.child_by_field_name("argument") {
                    let import_text = node_text(&arg, source).unwrap_or_default();
                    if !import_text.is_empty() {
                        edges.push(RawEdge {
                            source_type: "file",
                            source_name: file_path.to_string(),
                            target_name: import_text,
                            edge_type: "imports",
                        });
                    }
                }
            }
            "function_item" => {
                let func_name = child
                    .child_by_field_name("name")
                    .and_then(|n| node_text(&n, source))
                    .unwrap_or_default();
                if !func_name.is_empty() {
                    let qualified = format!("{prefix}{func_name}");
                    collect_rust_calls(&child, source, "function", &qualified, edges);
                    if let Some(body) = child.child_by_field_name("body") {
                        let nested = format!("{qualified}::");
                        extract_rust_edges_scope(&body, source, file_path, &nested, edges);
                    }
                }
            }
            "impl_item" => {
                // extends: impl Trait for Type
                let type_name = child
                    .child_by_field_name("type")
                    .and_then(|n| node_text(&n, source))
                    .unwrap_or_default();
                let trait_name = child
                    .child_by_field_name("trait")
                    .and_then(|n| node_text(&n, source));
                if let Some(tr) = trait_name.as_ref() {
                    edges.push(RawEdge {
                        source_type: "class",
                        source_name: format!("{prefix}{type_name}"),
                        target_name: tr.clone(),
                        edge_type: "extends",
                    });
                }
                if let Some(body) = child.child_by_field_name("body") {
                    let nested = format!("{prefix}{type_name}::");
                    extract_rust_edges_scope(&body, source, file_path, &nested, edges);
                }
            }
            "trait_item" => {
                // Default method bodies inside traits hold call edges
                // exactly like impl methods do.
                if let Some(body) = child.child_by_field_name("body") {
                    let type_name = child
                        .child_by_field_name("name")
                        .and_then(|n| node_text(&n, source))
                        .unwrap_or_default();
                    let nested = format!("{prefix}{type_name}::");
                    extract_rust_edges_scope(&body, source, file_path, &nested, edges);
                }
            }
            "mod_item" => {
                if let Some(body) = child.child_by_field_name("body") {
                    let mod_name = child
                        .child_by_field_name("name")
                        .and_then(|n| node_text(&n, source))
                        .unwrap_or_default();
                    let nested = format!("{prefix}{mod_name}::");
                    extract_rust_edges_scope(&body, source, file_path, &nested, edges);
                }
            }
            _ => {}
        }
    }
}

fn collect_rust_calls(
    node: &Node,
    source: &[u8],
    source_type: &'static str,
    source_name: &str,
    edges: &mut Vec<RawEdge>,
) {
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        collect_calls_scoped(&child, source, source_type, source_name, edges);
    }
}

/// Descend collecting call expressions, but do not cross into nested
/// function bodies: a nested function is its own entity now and owns
/// the calls it makes — attributing them to the outer function would
/// double every edge.
fn collect_calls_scoped(
    node: &Node,
    source: &[u8],
    source_type: &'static str,
    source_name: &str,
    edges: &mut Vec<RawEdge>,
) {
    if node.kind() == "function_item" {
        return;
    }
    if node.kind() == "call_expression"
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
        collect_calls_scoped(&child, source, source_type, source_name, edges);
    }
}
