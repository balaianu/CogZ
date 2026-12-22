use tree_sitter::Node;

use super::{RawEdge, node_text};

pub(super) fn collect_js_imports(
    node: &Node,
    source: &[u8],
    file_path: &str,
    edges: &mut Vec<RawEdge>,
) {
    // import_statement children: import_clause (named), string (source)
    // The string is the module specifier. Resolve it against the
    // importing file's directory so the edge target matches the file
    // entity's file_path key (e.g. "src/utils.js", not "utils").
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        if child.kind() == "string" {
            let spec = node_text(&child, source)
                .unwrap_or_default()
                .trim_matches(|c: char| c == '"' || c == '\'')
                .to_string();
            if spec.is_empty() {
                continue;
            }

            // Resolve relative specifiers (./foo, ../foo) against the
            // importing file's directory. Bare specifiers (react, lodash)
            // are external packages — skip them, they have no file entity.
            let resolved = if spec.starts_with("./") || spec.starts_with("../") {
                resolve_relative_module(file_path, &spec)
            } else {
                // Bare specifier — external package, no file entity to
                // link to. Skip rather than creating a dangling edge.
                continue;
            };

            if let Some(target_path) = resolved {
                edges.push(RawEdge {
                    source_type: "file",
                    source_name: file_path.to_string(),
                    target_name: target_path,
                    edge_type: "imports",
                });
            }
        }
    }
}

/// Resolve a relative module specifier (./foo, ../foo) against the
/// importing file's directory. Returns the normalized file path
/// with a supported extension.
///
/// Since the extractor has no filesystem access, it cannot check which
/// extension the target file actually uses. It emits the `.ts` variant
/// for extensionless specifiers (most common in modern TS projects).
/// If the actual file is `.js`, the edge won't resolve — but this is
/// strictly better than the old behavior of reducing to a bare name
/// that could match an unrelated function/class.
///
/// Handles:
/// - `./utils` → `src/utils.ts`
/// - `./utils.js` → `src/utils.js`
/// - `../lib/helper` → `lib/helper.ts`
/// - `./components/` → `src/components/index.ts`
fn resolve_relative_module(importer_path: &str, spec: &str) -> Option<String> {
    let dir = importer_path
        .rsplit_once('/')
        .map(|(d, _)| d)
        .unwrap_or(".");
    let joined = join_paths(dir, spec);

    // If the specifier already has a supported extension, use it as-is.
    if has_js_extension(&joined) {
        return Some(normalize_path(&joined));
    }

    // Directory import (ends with /): try index.ts
    if joined.ends_with('/') {
        let index_path = format!("{}index.ts", joined);
        return Some(normalize_path(&index_path));
    }

    // Extensionless specifier: default to .ts
    Some(normalize_path(&format!("{}.ts", joined)))
}

fn join_paths(dir: &str, spec: &str) -> String {
    if let Some(rest) = spec.strip_prefix("./") {
        format!("{}/{}", dir, rest)
    } else if spec.starts_with("../") {
        // Handle parent directory traversal.
        let mut parts: Vec<&str> = dir.split('/').collect();
        let spec_parts: Vec<&str> = spec.split('/').collect();
        for sp in &spec_parts {
            if *sp == ".." {
                parts.pop();
            } else if *sp != "." && !sp.is_empty() {
                parts.push(sp);
            }
        }
        parts.join("/")
    } else {
        spec.to_string()
    }
}

fn normalize_path(path: &str) -> String {
    // Collapse consecutive slashes and ./ components.
    let mut result = String::new();
    for component in path.split('/') {
        if component == "." || component.is_empty() {
            continue;
        }
        if !result.is_empty() {
            result.push('/');
        }
        result.push_str(component);
    }
    result
}

fn has_js_extension(path: &str) -> bool {
    [".js", ".jsx", ".ts", ".tsx", ".mjs", ".cjs"]
        .iter()
        .any(|ext| path.ends_with(ext))
}

pub(super) fn collect_js_calls(
    node: &Node,
    source: &[u8],
    source_type: &'static str,
    source_name: &str,
    edges: &mut Vec<RawEdge>,
) {
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        collect_js_calls_scoped(&child, source, source_type, source_name, edges);
    }
}

/// Descend collecting calls, but do not cross into named nested
/// entities: a nested function declaration or function-valued
/// variable is its own entity now and owns the calls it makes.
/// Anonymous callbacks (inline arrows, function expressions passed
/// as arguments) are not entities — their calls still belong to the
/// enclosing function, so the walker descends straight through them.
fn collect_js_calls_scoped(
    node: &Node,
    source: &[u8],
    source_type: &'static str,
    source_name: &str,
    edges: &mut Vec<RawEdge>,
) {
    match node.kind() {
        "function_declaration" | "method_definition" => return,
        "variable_declarator" => {
            let is_named_fn = node
                .child_by_field_name("value")
                .is_some_and(|v| matches!(v.kind(), "arrow_function" | "function_expression"));
            if is_named_fn {
                return;
            }
        }
        _ => {}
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
        collect_js_calls_scoped(&child, source, source_type, source_name, edges);
    }
}

// ── Raw edge scope walk ─────────────────────────────────────────

pub(crate) fn extract_javascript_raw_edges(
    root: &Node,
    source: &[u8],
    file_path: &str,
    edges: &mut Vec<RawEdge>,
) {
    extract_js_edges_scope(root, source, file_path, "", edges);
}

/// Recursive scope walk mirroring entity extraction — calls inside
/// nested functions, methods, and arrow constants belong to the
/// entity that makes them, and the same `::` prefixes keep sources
/// resolvable to the entities the recursive extractor produces.
fn extract_js_edges_scope(
    node: &Node,
    source: &[u8],
    file_path: &str,
    prefix: &str,
    edges: &mut Vec<RawEdge>,
) {
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        match child.kind() {
            "import_statement" => {
                collect_js_imports(&child, source, file_path, edges);
            }
            "function_declaration" => {
                let func_name = child
                    .child_by_field_name("name")
                    .and_then(|n| node_text(&n, source))
                    .unwrap_or_default();
                if !func_name.is_empty() {
                    let qualified = format!("{prefix}{func_name}");
                    collect_js_calls(&child, source, "function", &qualified, edges);
                    if let Some(body) = child.child_by_field_name("body") {
                        let nested = format!("{qualified}::");
                        extract_js_edges_scope(&body, source, file_path, &nested, edges);
                    }
                }
            }
            "method_definition" => {
                let method_name = child
                    .child_by_field_name("name")
                    .and_then(|n| node_text(&n, source))
                    .unwrap_or_default();
                if !method_name.is_empty() {
                    let qualified = format!("{prefix}{method_name}");
                    collect_js_calls(&child, source, "function", &qualified, edges);
                    if let Some(body) = child.child_by_field_name("body") {
                        let nested = format!("{qualified}::");
                        extract_js_edges_scope(&body, source, file_path, &nested, edges);
                    }
                }
            }
            "variable_declaration" | "lexical_declaration" => {
                let mut decl_cursor = child.walk();
                for decl in child.named_children(&mut decl_cursor) {
                    if decl.kind() != "variable_declarator" {
                        continue;
                    }
                    let name = decl
                        .child_by_field_name("name")
                        .and_then(|n| node_text(&n, source))
                        .unwrap_or_default();
                    let value_node = match decl.child_by_field_name("value") {
                        Some(v) => v,
                        None => continue,
                    };
                    if name.is_empty()
                        || !matches!(value_node.kind(), "arrow_function" | "function_expression")
                    {
                        continue;
                    }
                    let qualified = format!("{prefix}{name}");
                    collect_js_calls(&value_node, source, "function", &qualified, edges);
                    if let Some(body) = value_node.child_by_field_name("body") {
                        let nested = format!("{qualified}::");
                        extract_js_edges_scope(&body, source, file_path, &nested, edges);
                    }
                }
            }
            "class_declaration" => {
                let class_name = child
                    .child_by_field_name("name")
                    .and_then(|n| node_text(&n, source))
                    .unwrap_or_default();
                let sc_node = child.child_by_field_name("superclass").or_else(|| {
                    let mut c = child.walk();
                    child
                        .named_children(&mut c)
                        .find(|ch| ch.kind() == "class_heritage")
                });
                if let Some(sc_node) = sc_node
                    && let Some(sc_inner) = sc_node.named_child(0)
                {
                    let sc_name = node_text(&sc_inner, source).unwrap_or_default();
                    if !sc_name.is_empty() && !class_name.is_empty() {
                        edges.push(RawEdge {
                            source_type: "class",
                            source_name: format!("{prefix}{class_name}"),
                            target_name: sc_name,
                            edge_type: "extends",
                        });
                    }
                }
                if let Some(body) = child.child_by_field_name("body") {
                    let nested = format!("{prefix}{class_name}::");
                    extract_js_edges_scope(&body, source, file_path, &nested, edges);
                }
            }
            "export_statement" => {
                extract_js_edges_scope(&child, source, file_path, prefix, edges);
            }
            _ => {}
        }
    }
}
