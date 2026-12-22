use super::{Language, extract_all, extract_entities};
use std::path::Path;

#[path = "tests_extra.rs"]
mod tests_extra;
#[path = "tests_python.rs"]
mod tests_python;

#[test]
fn extract_rust_function() {
    let code = r#"
pub fn add(a: i32, b: i32) -> i32 {
    a + b
}
"#;
    let entities = extract_entities(Path::new("src/math.rs"), code, Language::Rust);
    let funcs: Vec<_> = entities
        .iter()
        .filter(|e| e.entity_type == "function")
        .collect();
    assert_eq!(funcs.len(), 1);
    assert_eq!(funcs[0].title, "add");
    assert_eq!(funcs[0].properties["line_start"], 2);
    assert_eq!(funcs[0].properties["line_end"], 4);
    assert_eq!(funcs[0].properties["language"], "rust");
    assert!(
        funcs[0].properties["signature"]
            .as_str()
            .unwrap()
            .contains("fn add")
    );
}

#[test]
fn extract_rust_struct() {
    let code = r#"
pub struct Point {
    x: f64,
    y: f64,
}
"#;
    let entities = extract_entities(Path::new("src/point.rs"), code, Language::Rust);
    let classes: Vec<_> = entities
        .iter()
        .filter(|e| e.entity_type == "class")
        .collect();
    assert_eq!(classes.len(), 1);
    assert_eq!(classes[0].title, "Point");
    assert_eq!(classes[0].properties["kind"], "struct_item");
}

#[test]
fn extract_rust_impl_with_methods() {
    let code = r#"
impl Point {
    pub fn new(x: f64, y: f64) -> Self {
        Point { x, y }
    }

    pub fn distance(&self, other: &Point) -> f64 {
        0.0
    }
}
"#;
    let entities = extract_entities(Path::new("src/point.rs"), code, Language::Rust);
    let classes: Vec<_> = entities
        .iter()
        .filter(|e| e.entity_type == "class")
        .collect();
    assert_eq!(classes.len(), 1);
    assert_eq!(classes[0].title, "impl Point");

    let funcs: Vec<_> = entities
        .iter()
        .filter(|e| e.entity_type == "function")
        .collect();
    assert_eq!(funcs.len(), 2);
    assert_eq!(funcs[0].properties["qualified_name"], "Point::new");
    assert_eq!(funcs[1].properties["qualified_name"], "Point::distance");
}

#[test]
fn extract_rust_module() {
    let code = r#"
pub mod storage {
    pub fn foo() {}
}
"#;
    let entities = extract_entities(Path::new("src/lib.rs"), code, Language::Rust);
    let mods: Vec<_> = entities
        .iter()
        .filter(|e| e.entity_type == "module")
        .collect();
    assert_eq!(mods.len(), 1);
    assert_eq!(mods[0].title, "storage");
    assert_eq!(mods[0].properties["module_path"], "storage");
}

#[test]
fn extract_rust_file_entity_always_present() {
    let code = "fn main() {}";
    let entities = extract_entities(Path::new("src/main.rs"), code, Language::Rust);
    let files: Vec<_> = entities
        .iter()
        .filter(|e| e.entity_type == "file")
        .collect();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].title, "main.rs");
    assert_eq!(files[0].properties["language"], "rust");
    assert_eq!(files[0].properties["line_count"], 1);
}

#[test]
fn extract_python_function() {
    let code = r#"
def add(a, b):
    return a + b
"#;
    let entities = extract_entities(Path::new("math.py"), code, Language::Python);
    let funcs: Vec<_> = entities
        .iter()
        .filter(|e| e.entity_type == "function")
        .collect();
    assert_eq!(funcs.len(), 1);
    assert_eq!(funcs[0].title, "add");
    assert_eq!(funcs[0].properties["line_start"], 2);
    assert_eq!(funcs[0].properties["language"], "python");
}

#[test]
fn extract_python_class_with_methods() {
    let code = r#"
class Point:
    def __init__(self, x, y):
        self.x = x
        self.y = y

    def distance(self, other):
        return 0.0
"#;
    let entities = extract_entities(Path::new("point.py"), code, Language::Python);
    let classes: Vec<_> = entities
        .iter()
        .filter(|e| e.entity_type == "class")
        .collect();
    assert_eq!(classes.len(), 1);
    assert_eq!(classes[0].title, "Point");

    let funcs: Vec<_> = entities
        .iter()
        .filter(|e| e.entity_type == "function")
        .collect();
    assert_eq!(funcs.len(), 2);
    assert_eq!(funcs[0].properties["qualified_name"], "Point::__init__");
    assert_eq!(funcs[1].properties["qualified_name"], "Point::distance");
}

#[test]
fn extract_python_class_with_superclass() {
    let code = r#"
class Dog(Animal):
    def bark(self):
        pass
"#;
    let entities = extract_entities(Path::new("dog.py"), code, Language::Python);
    let classes: Vec<_> = entities
        .iter()
        .filter(|e| e.entity_type == "class")
        .collect();
    assert_eq!(classes.len(), 1);
    let superclasses = classes[0].properties["superclasses"].as_array().unwrap();
    assert_eq!(superclasses.len(), 1);
    assert_eq!(superclasses[0], "Animal");
}

#[test]
fn extract_python_file_entity_always_present() {
    let code = "x = 1";
    let entities = extract_entities(Path::new("script.py"), code, Language::Python);
    let files: Vec<_> = entities
        .iter()
        .filter(|e| e.entity_type == "file")
        .collect();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].title, "script.py");
    assert_eq!(files[0].properties["language"], "python");
}

#[test]
fn empty_file_produces_only_file_entity() {
    let code = "";
    let entities = extract_entities(Path::new("empty.rs"), code, Language::Rust);
    assert_eq!(entities.len(), 1);
    assert_eq!(entities[0].entity_type, "file");
}

#[test]
fn syntax_error_does_not_panic() {
    let code = "fn broken(";
    let entities = extract_entities(Path::new("bad.rs"), code, Language::Rust);
    assert!(!entities.is_empty());
    assert_eq!(entities[0].entity_type, "file");
}

// ── Go tests ───────────────────────────────────────────────────────

#[test]
fn extract_go_function() {
    let code = r#"
package main

func add(a, b int) int {
    return a + b
}
"#;
    let entities = extract_entities(Path::new("math.go"), code, Language::Go);
    let funcs: Vec<_> = entities
        .iter()
        .filter(|e| e.entity_type == "function")
        .collect();
    assert_eq!(funcs.len(), 1);
    assert_eq!(funcs[0].title, "add");
    assert_eq!(funcs[0].properties["language"], "go");
    assert_eq!(funcs[0].properties["qualified_name"], "add");
}

#[test]
fn extract_go_method() {
    let code = r#"
package main

type Calculator struct{}

func (c Calculator) Multiply(a, b int) int {
    return a * b
}
"#;
    let entities = extract_entities(Path::new("calc.go"), code, Language::Go);
    let funcs: Vec<_> = entities
        .iter()
        .filter(|e| e.entity_type == "function")
        .collect();
    assert_eq!(funcs.len(), 1);
    assert_eq!(funcs[0].title, "Calculator::Multiply");
    assert_eq!(
        funcs[0].properties["qualified_name"],
        "Calculator::Multiply"
    );
    assert_eq!(funcs[0].properties["receiver_type"], "Calculator");
}

#[test]
fn extract_go_struct_and_interface() {
    let code = r#"
package main

type Server struct {
    Addr string
}

type Handler interface {
    Serve() error
}
"#;
    let entities = extract_entities(Path::new("types.go"), code, Language::Go);
    let classes: Vec<_> = entities
        .iter()
        .filter(|e| e.entity_type == "class")
        .collect();
    assert_eq!(classes.len(), 2);
    assert!(
        classes
            .iter()
            .any(|c| c.title == "Server" && c.properties["kind"] == "struct")
    );
    assert!(
        classes
            .iter()
            .any(|c| c.title == "Handler" && c.properties["kind"] == "interface")
    );
}

fn fn_hash(source: &str, lang: Language, path: &str) -> String {
    let (entities, _) = extract_all(std::path::Path::new(path), source, lang);
    entities
        .iter()
        .find(|e| e.entity_type == "function")
        .map(|e| e.semantic_hash.clone())
        .expect("expected a function entity")
}

#[test]
fn semantic_hash_ignores_comments_and_reformat() {
    let a = "fn f(x: i32) -> i32 {\n    x + 1\n}";
    let b = "// leading\nfn f(x: i32) -> i32 {\n    // inner\n    x + 1 // trailing\n}\n";
    let c = "fn  f ( x : i32 ) -> i32 { x + 1 }";
    for (src, tag) in [(a, "orig"), (b, "commented"), (c, "reflowed")] {
        let h = fn_hash(src, Language::Rust, "src/m.rs");
        assert!(h.starts_with("v2:"), "{tag} hash not v2");
    }
    assert_eq!(
        fn_hash(a, Language::Rust, "src/m.rs"),
        fn_hash(b, Language::Rust, "src/m.rs")
    );
    assert_eq!(
        fn_hash(a, Language::Rust, "src/m.rs"),
        fn_hash(c, Language::Rust, "src/m.rs")
    );
}

#[test]
fn semantic_hash_detects_real_edits() {
    let a = "fn f(x: i32) -> i32 {\n    x + 1\n}";
    let renamed_local = "fn f(y: i32) -> i32 {\n    y + 1\n}";
    let changed_op = "fn f(x: i32) -> i32 {\n    x - 1\n}";
    let h = fn_hash(a, Language::Rust, "src/m.rs");
    assert_ne!(h, fn_hash(renamed_local, Language::Rust, "src/m.rs"));
    assert_ne!(h, fn_hash(changed_op, Language::Rust, "src/m.rs"));
}

#[test]
fn semantic_hash_handles_rust_lifetimes() {
    // The legacy text lexer treated `'a` as a string open and ate the
    // code after it; the AST walk parses lifetimes as real nodes.
    let a = "fn id<'a>(x: &'a str) -> &'a str {\n    x\n}";
    let b = "fn id<'a>(x: &'a str) -> &'a str {\n    // note\n    x\n}";
    let changed = "fn id<'a>(x: &'a str) -> &'a str {\n    let _y = x;\n    x\n}";
    assert_eq!(
        fn_hash(a, Language::Rust, "src/l.rs"),
        fn_hash(b, Language::Rust, "src/l.rs")
    );
    assert_ne!(
        fn_hash(a, Language::Rust, "src/l.rs"),
        fn_hash(changed, Language::Rust, "src/l.rs")
    );
}

#[test]
fn semantic_hash_treats_string_contents_as_code() {
    let a = "def f():\n    return \"hello # world\"\n";
    let b = "def f():\n    return \"other # world\"\n";
    assert_ne!(
        fn_hash(a, Language::Python, "s.py"),
        fn_hash(b, Language::Python, "s.py")
    );
}
