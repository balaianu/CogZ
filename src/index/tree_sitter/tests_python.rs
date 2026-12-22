use super::{Language, Path, extract_entities};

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

/// Decorated functions and classes — `@app.route`, `@dataclass`,
/// `@pytest.fixture` — nest their definition inside a
/// `decorated_definition` node in tree-sitter-python. Both entities
/// and edges vanished before the walker unwrapped them.
#[test]
fn extract_python_decorated_defs() {
    let code = "
import functools

def deco(f):
    return f

@deco
def decorated_fn():
    helper()

@deco
class DecoratedClass:
    def method(self):
        pass

def outer():
    @deco
    def nested_decorated():
        pass
";
    let entities = extract_entities(Path::new("mod.py"), code, Language::Python);
    let q: Vec<&str> = entities
        .iter()
        .filter(|e| e.entity_type == "function" || e.entity_type == "class")
        .map(|e| e.properties["qualified_name"].as_str().unwrap())
        .collect();
    assert!(q.contains(&"decorated_fn"), "decorated fn: {q:?}");
    assert!(q.contains(&"DecoratedClass"), "decorated class: {q:?}");
    assert!(
        q.contains(&"DecoratedClass::method"),
        "decorated class method: {q:?}"
    );
    assert!(
        q.contains(&"outer::nested_decorated"),
        "nested decorated fn: {q:?}"
    );
}
