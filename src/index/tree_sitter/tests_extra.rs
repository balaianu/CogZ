use super::{Language, Path, extract_entities};

#[test]
fn extract_go_package_as_module() {
    let code = r#"
package mypackage

func foo() {}
"#;
    let entities = extract_entities(Path::new("pkg.go"), code, Language::Go);
    let modules: Vec<_> = entities
        .iter()
        .filter(|e| e.entity_type == "module")
        .collect();
    assert_eq!(modules.len(), 1);
    assert_eq!(modules[0].title, "mypackage");
}

#[test]
fn extract_go_file_entity_always_present() {
    let code = "package main\n";
    let entities = extract_entities(Path::new("main.go"), code, Language::Go);
    let files: Vec<_> = entities
        .iter()
        .filter(|e| e.entity_type == "file")
        .collect();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].title, "main.go");
    assert_eq!(files[0].properties["language"], "go");
}

// ── JavaScript tests ───────────────────────────────────────────────

#[test]
fn extract_js_function() {
    let code = r#"
function add(a, b) {
    return a + b;
}
"#;
    let entities = extract_entities(Path::new("math.js"), code, Language::JavaScript);
    let funcs: Vec<_> = entities
        .iter()
        .filter(|e| e.entity_type == "function")
        .collect();
    assert_eq!(funcs.len(), 1);
    assert_eq!(funcs[0].title, "add");
    assert_eq!(funcs[0].properties["language"], "javascript");
}

#[test]
fn extract_js_arrow_function() {
    let code = r#"
const multiply = (a, b) => a * b;
"#;
    let entities = extract_entities(Path::new("arrow.js"), code, Language::JavaScript);
    let funcs: Vec<_> = entities
        .iter()
        .filter(|e| e.entity_type == "function")
        .collect();
    assert_eq!(funcs.len(), 1);
    assert_eq!(funcs[0].title, "multiply");
    assert_eq!(funcs[0].properties["kind"], "arrow_function");
}

#[test]
fn extract_js_class_with_methods() {
    let code = r#"
class Calculator {
    add(a, b) {
        return a + b;
    }
    static create() {
        return new Calculator();
    }
}
"#;
    let entities = extract_entities(Path::new("calc.js"), code, Language::JavaScript);
    let classes: Vec<_> = entities
        .iter()
        .filter(|e| e.entity_type == "class")
        .collect();
    assert_eq!(classes.len(), 1);
    assert_eq!(classes[0].title, "Calculator");

    let methods: Vec<_> = entities
        .iter()
        .filter(|e| e.entity_type == "function")
        .collect();
    assert_eq!(methods.len(), 2);
    assert!(methods.iter().any(|m| m.title == "Calculator::add"));
    assert!(methods.iter().any(|m| m.title == "Calculator::create"));
}

#[test]
fn extract_js_class_extends() {
    let code = r#"
class Dog extends Animal {
    bark() {}
}
"#;
    let entities = extract_entities(Path::new("dog.js"), code, Language::JavaScript);
    let classes: Vec<_> = entities
        .iter()
        .filter(|e| e.entity_type == "class")
        .collect();
    assert_eq!(classes.len(), 1);
    assert_eq!(classes[0].properties["superclass"], "Animal");
}

#[test]
fn extract_js_exported_function() {
    let code = r#"
export function handler(req, res) {
    return res.json({});
}
"#;
    let entities = extract_entities(Path::new("handler.js"), code, Language::JavaScript);
    let funcs: Vec<_> = entities
        .iter()
        .filter(|e| e.entity_type == "function")
        .collect();
    assert_eq!(funcs.len(), 1);
    assert_eq!(funcs[0].title, "handler");
}

#[test]
fn extract_js_file_entity_always_present() {
    let code = "const x = 1;";
    let entities = extract_entities(Path::new("script.js"), code, Language::JavaScript);
    let files: Vec<_> = entities
        .iter()
        .filter(|e| e.entity_type == "file")
        .collect();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].title, "script.js");
    assert_eq!(files[0].properties["language"], "javascript");
}

// ── TypeScript tests ───────────────────────────────────────────────

#[test]
fn extract_ts_function_with_types() {
    let code = r#"
function add(a: number, b: number): number {
    return a + b;
}
"#;
    let entities = extract_entities(Path::new("math.ts"), code, Language::TypeScript);
    let funcs: Vec<_> = entities
        .iter()
        .filter(|e| e.entity_type == "function")
        .collect();
    assert_eq!(funcs.len(), 1);
    assert_eq!(funcs[0].title, "add");
    assert_eq!(funcs[0].properties["language"], "typescript");
}

#[test]
fn extract_ts_interface() {
    let code = r#"
interface User {
    id: number;
    name: string;
}
"#;
    let entities = extract_entities(Path::new("user.ts"), code, Language::TypeScript);
    let classes: Vec<_> = entities
        .iter()
        .filter(|e| e.entity_type == "class")
        .collect();
    assert_eq!(classes.len(), 1);
    assert_eq!(classes[0].title, "User");
    assert_eq!(classes[0].properties["kind"], "interface");
}

#[test]
fn extract_ts_enum() {
    let code = r#"
enum Color {
    Red,
    Green,
    Blue,
}
"#;
    let entities = extract_entities(Path::new("color.ts"), code, Language::TypeScript);
    let classes: Vec<_> = entities
        .iter()
        .filter(|e| e.entity_type == "class")
        .collect();
    assert_eq!(classes.len(), 1);
    assert_eq!(classes[0].title, "Color");
    assert_eq!(classes[0].properties["kind"], "enum");
}

#[test]
fn extract_tsx_component() {
    let code = r#"
function Button(props: { label: string }) {
    return <button>{props.label}</button>;
}
"#;
    let entities = extract_entities(Path::new("Button.tsx"), code, Language::Tsx);
    let funcs: Vec<_> = entities
        .iter()
        .filter(|e| e.entity_type == "function")
        .collect();
    assert_eq!(funcs.len(), 1);
    assert_eq!(funcs[0].title, "Button");
    assert_eq!(funcs[0].properties["language"], "tsx");
}

// ── Bash tests ─────────────────────────────────────────────────────

#[test]
fn extract_bash_function() {
    let code = r#"
#!/bin/bash
build_project() {
    echo "Building"
    make all
}
"#;
    let entities = extract_entities(Path::new("build.sh"), code, Language::Bash);
    let funcs: Vec<_> = entities
        .iter()
        .filter(|e| e.entity_type == "function")
        .collect();
    assert_eq!(funcs.len(), 1);
    assert_eq!(funcs[0].title, "build_project");
    assert_eq!(funcs[0].properties["language"], "bash");
    assert_eq!(funcs[0].properties["qualified_name"], "build_project");
}

#[test]
fn extract_bash_multiple_functions() {
    let code = r#"
#!/bin/bash
foo() {
    echo "foo"
}

bar() {
    foo
    ls -la
}
"#;
    let entities = extract_entities(Path::new("script.sh"), code, Language::Bash);
    let funcs: Vec<_> = entities
        .iter()
        .filter(|e| e.entity_type == "function")
        .collect();
    assert_eq!(funcs.len(), 2);
    assert!(funcs.iter().any(|f| f.title == "foo"));
    assert!(funcs.iter().any(|f| f.title == "bar"));
}

#[test]
fn extract_bash_file_entity_always_present() {
    let code = "#!/bin/bash\necho hello\n";
    let entities = extract_entities(Path::new("run.sh"), code, Language::Bash);
    let files: Vec<_> = entities
        .iter()
        .filter(|e| e.entity_type == "file")
        .collect();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].title, "run.sh");
    assert_eq!(files[0].properties["language"], "bash");
}

/// Inline modules — above all `#[cfg(test)] mod tests` — are where a
/// large share of a Rust codebase's functions live, but extraction
/// only scanned root-level children, so every one of them was
/// invisible to search and graph. Teeth: before the fix these
/// functions simply did not exist as entities.
#[test]
fn extract_rust_inline_module_functions() {
    let code = r#"
pub fn top_level() {}

mod tests {
    fn test_one() {}
    fn test_two() {}

    mod nested {
        fn deep() {}
    }
}
"#;
    let entities = extract_entities(Path::new("src/lib.rs"), code, Language::Rust);
    let funcs: Vec<_> = entities
        .iter()
        .filter(|e| e.entity_type == "function")
        .collect();
    let qualified: Vec<&str> = funcs
        .iter()
        .map(|e| e.properties["qualified_name"].as_str().unwrap())
        .collect();
    assert!(
        qualified.contains(&"top_level"),
        "top-level fn unchanged: {qualified:?}"
    );
    assert!(
        qualified.contains(&"tests::test_one"),
        "inline-module fn visible: {qualified:?}"
    );
    assert!(
        qualified.contains(&"tests::test_two"),
        "inline-module fn visible: {qualified:?}"
    );
    assert!(
        qualified.contains(&"tests::nested::deep"),
        "nested-module fn visible: {qualified:?}"
    );
    // Titles stay bare — qualification lives in qualified_name only.
    let test_one = funcs
        .iter()
        .find(|e| e.properties["qualified_name"] == "tests::test_one")
        .unwrap();
    assert_eq!(test_one.title, "test_one");
}

/// Nested functions are real entities — they carry logic an agent
/// searching for behavior needs to find — and they get deterministic
/// collision-free qualified names.
#[test]
fn extract_rust_nested_functions() {
    let code = r#"
pub fn outer() {
    fn inner() {}
    inner();
}
"#;
    let entities = extract_entities(Path::new("src/lib.rs"), code, Language::Rust);
    let qualified: Vec<&str> = entities
        .iter()
        .filter(|e| e.entity_type == "function")
        .map(|e| e.properties["qualified_name"].as_str().unwrap())
        .collect();
    assert!(qualified.contains(&"outer"), "{qualified:?}");
    assert!(qualified.contains(&"outer::inner"), "{qualified:?}");
}

/// Top-level qualified names are byte-identical to before the
/// recursion existed — UUIDs of existing entities must not move.
#[test]
fn extract_rust_toplevel_names_unchanged() {
    let code = r#"
pub struct Point { x: f64 }
impl Point {
    pub fn new() -> Point { Point { x: 0.0 } }
}
pub fn free() {}
"#;
    let entities = extract_entities(Path::new("src/p.rs"), code, Language::Rust);
    let q: Vec<&str> = entities
        .iter()
        .filter(|e| e.entity_type == "function")
        .map(|e| e.properties["qualified_name"].as_str().unwrap())
        .collect();
    assert!(q.contains(&"Point::new"), "method naming unchanged: {q:?}");
    assert!(q.contains(&"free"), "free fn naming unchanged: {q:?}");
}

/// Python nested defs — functions and classes inside functions — were
/// equally invisible.
#[test]
fn extract_python_nested_defs() {
    let code = "
def outer():
    def inner():
        pass
    class Local:
        def method(self):
            pass
    return inner
";
    let entities = extract_entities(Path::new("mod.py"), code, Language::Python);
    let q: Vec<&str> = entities
        .iter()
        .filter(|e| e.entity_type == "function" || e.entity_type == "class")
        .map(|e| e.properties["qualified_name"].as_str().unwrap())
        .collect();
    assert!(q.contains(&"outer"), "{q:?}");
    assert!(q.contains(&"outer::inner"), "nested fn: {q:?}");
    assert!(q.contains(&"outer::Local"), "nested class: {q:?}");
    assert!(q.contains(&"outer::Local::method"), "nested method: {q:?}");
}
