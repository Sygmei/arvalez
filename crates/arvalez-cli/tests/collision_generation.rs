//! Names from a specification must never collide with the generated runtime,
//! the language, or each other.
//!
//! Every test here builds one specification out of a list of names, using each
//! name as a schema, an operation, a tag, a parameter, a field and an enum
//! value, and then checks the generated source with the language's own tools.

use std::{collections::BTreeSet, fs, path::Path, process::Command};

use serde_json::{Map, Value, json};
use tempfile::tempdir;

const TARGETS: [&str; 5] = ["go", "python", "python-mini", "typescript", "nushell"];

const PAGINATION: &str = r#"
[common.package]
name = "sdk"
[common.pagination]
strategy = "page"
page_param = "query.page"
page_size_param = "query.limit"
default_page_size = 2
items_path = "/items"
total_pages_path = "/pages"
"#;

/// Names that broke at least one target before identifiers were allocated per
/// scope, plus near-duplicates that only differ after sanitizing.
const HOSTILE: &[&str] = &[
    "Client", "NewClient", "ClientOptions", "RequestOptions", "RequestOption", "ErrorHandler",
    "APIError", "Nullable", "Null", "Paginator", "SDKVersion", "Response", "Error", "Record",
    "Promise", "Omit", "Blob", "Headers", "ApiClient", "ApiClientOptions", "JsonValue", "Field",
    "Any", "Enum", "BaseModel", "ConfigDict", "UUID", "TypeAlias", "None", "True", "Self",
    "AsyncApiClient", "SyncApiClient", "String", "JSON", "URLSearchParams", "quote", "models",
    "str", "isinstance", "warnings", "arguments", "let", "static", "await", "package", "interface",
    "private", "eval", "globalThis", "self", "params", "ctx", "client", "base_url", "body", "path",
    "full_url", "env", "nu", "in", "headers", "query", "response", "class", "type", "import",
    "close", "aclose", "constructor", "baseUrl", "onError", "fetchFn", "userId", "user_id",
    "UserId", "model_config", "model_dump", "list", "dict", "float", "int", "append", "http",
    "get", "if", "each", "user-admin", "user admin", "thing", "Thing", "things_service",
    "ThingsService", "Collect", "Raw", "asc", "ASC", "<", ">", "1", "_1",
];

fn is_identifier(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// One specification in which every name plays every role.
fn specification(names: &[String]) -> Value {
    let count = names.len();
    assert!(count >= 8, "the specification needs a few distinct names");
    let pick = |index: usize| names[index % count].as_str();
    let reference = |name: &str| json!({ "$ref": format!("#/components/schemas/{}", name.replace('~', "~0").replace('/', "~1")) });
    let string = json!({ "type": "string" });

    let mut schemas = Map::new();
    let mut bag = Map::new();
    for name in names {
        schemas.insert(name.clone(), json!({ "type": "object", "properties": { "value": string } }));
        bag.insert(name.clone(), string.clone());
    }
    for (name, schema) in [
        ("arvalezTags", json!({ "type": "array", "items": string })),
        ("arvalezCount", json!({ "type": "integer" })),
        ("arvalezRatio", json!({ "type": "number" })),
        ("arvalezFlag", json!({ "type": "boolean" })),
        ("arvalezMap", json!({ "type": "object", "additionalProperties": string })),
        ("arvalezId", json!({ "type": "string", "format": "uuid" })),
        ("arvalezNote", json!({ "type": ["string", "null"] })),
        ("arvalezAny", json!({})),
        ("arvalezKind", reference("ArvalezKind")),
        ("arvalezOther", reference(pick(0))),
    ] {
        bag.insert(name.into(), schema);
    }
    schemas.insert("ArvalezBag".into(), json!({ "type": "object", "properties": bag }));
    schemas.insert("ArvalezKind".into(), json!({ "type": "string", "enum": names }));
    schemas.insert(
        "ArvalezPage".into(),
        json!({ "type": "object", "properties": {
            "items": { "type": "array", "items": reference("ArvalezBag") },
            "pages": { "type": "integer" },
        } }),
    );

    let mut paths = Map::new();
    for index in 0..count {
        let header = pick(index + 2);
        let header = if is_identifier(header) { header.to_owned() } else { format!("x-{index}") };
        let placeholder = pick(index + 3).replace(['{', '}', '/', '?', '#'], "_");
        let query = |name: &str, schema: Value, required: bool| json!({ "name": name, "in": "query", "required": required, "schema": schema });
        let mut parameters = vec![
            json!({ "name": "id", "in": "path", "required": true, "schema": string }),
            query("page", json!({ "type": "integer" }), false),
            query("limit", json!({ "type": "integer" }), false),
        ];
        // Pagination owns `page` and `limit`; every other name is fair game.
        for (name, schema) in [
            (pick(index), string.clone()),
            (pick(index + 1), json!({ "type": "array", "items": string })),
        ] {
            if !["page", "limit", "id"].contains(&name) {
                parameters.push(query(name, schema, false));
            }
        }
        if header != "id" {
            parameters.push(json!({ "name": header, "in": "header", "schema": string }));
        }
        let mut create = vec![json!({ "name": placeholder, "in": "path", "required": true, "schema": string })];
        if pick(index + 4) != placeholder {
            create.push(query(pick(index + 4), string.clone(), true));
        }
        paths.insert(
            format!("/n{index}/{{id}}"),
            json!({ "get": {
                "operationId": pick(index),
                "tags": [pick(index * 7 + 3)],
                "deprecated": index % 5 == 0,
                "parameters": parameters,
                "responses": { "200": { "description": "ok", "content": { "application/json": { "schema": reference("ArvalezPage") } } } },
            } }),
        );
        paths.insert(
            format!("/b{index}/{{{placeholder}}}"),
            json!({ "post": {
                "operationId": format!("create {}", pick(index)),
                "tags": [pick(index * 7 + 3)],
                "parameters": create,
                "requestBody": { "required": index % 2 == 0, "content": { "application/json": { "schema": reference(pick(index + 5)) } } },
                "responses": { "200": { "description": "ok", "content": { "application/json": { "schema": reference(pick(index)) } } } },
            } }),
        );
    }
    json!({
        "openapi": "3.1.0",
        "info": { "title": "collisions", "version": "1.0.0" },
        "paths": paths,
        "components": { "schemas": schemas },
    })
}

fn generate(target: &str, directory: &Path, output: &Path, grouped: bool) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_arvalez-cli"));
    command
        .arg(format!("generate-{target}"))
        .args(["--openapi", "openapi.json", "--output-directory"])
        .arg(output)
        .current_dir(directory);
    if grouped {
        command.arg("--group-by-tag");
    }
    let result = command.output().unwrap();
    assert!(
        result.status.success(),
        "generate-{target} (grouped: {grouped}): {}",
        String::from_utf8_lossy(&result.stderr)
    );
}

fn run(target: &str, grouped: bool, mut command: Command) {
    let result = command.output().unwrap();
    assert!(
        result.status.success(),
        "{target} (grouped: {grouped}):\n{}\n{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
}

fn available(program: &str, arguments: &[&str]) -> bool {
    Command::new(program)
        .args(arguments)
        .output()
        .is_ok_and(|output| output.status.success())
}

/// Checks generated source with the target's toolchain, where installed.
fn check(target: &str, directory: &Path, output: &Path, grouped: bool) {
    let (tool, arguments): (&str, &[&str]) = match target {
        "go" => ("go", &["vet", "./..."]),
        "typescript" => ("tsc", &["--noEmit", "-p", "tsconfig.json"]),
        "nushell" => ("nu", &["--no-config-file", "-c", "use mod.nu *"]),
        _ => ("python3", &["-m", "compileall", "-q", "src"]),
    };
    if Command::new(tool).arg("--version").output().is_err() {
        eprintln!("{tool} unavailable; skipping the {target} source check");
        return;
    }
    let mut command = Command::new(tool);
    command
        .args(arguments)
        .current_dir(output)
        .env("GOCACHE", std::env::temp_dir().join("arvalez-collision-go-cache"))
        .env("PYTHONDONTWRITEBYTECODE", "1");
    run(target, grouped, command);
    if !target.starts_with("python") {
        return;
    }
    let python = std::env::var("ARVALEZ_TEST_PYTHON").unwrap_or_else(|_| "python3".into());
    if !available(&python, &["-c", "import httpx, pydantic; assert pydantic.__version__.startswith('2.')"]) {
        assert!(
            std::env::var_os("ARVALEZ_TEST_PYTHON").is_none(),
            "ARVALEZ_TEST_PYTHON lacks httpx or pydantic 2"
        );
        eprintln!("httpx/pydantic unavailable; skipping the {target} run-time check");
        return;
    }
    let script = directory.join("check_python_collisions.py");
    fs::write(&script, include_str!("check_python_collisions.py")).unwrap();
    let mut command = Command::new(python);
    command
        .arg(script)
        .arg(output.join("src"))
        .arg("sdk")
        .arg(if target == "python-mini" { "mini" } else { "full" })
        .arg(directory.join("openapi.json"))
        .env("PYTHONDONTWRITEBYTECODE", "1");
    run(target, grouped, command);
}

/// Generates and checks `names` for one target, flat and grouped by tag.
fn build(target: &str, names: &[String]) {
    let directory = tempdir().unwrap();
    // Set ARVALEZ_KEEP_TEST_OUTPUT to inspect what a failing case generated.
    let directory = if std::env::var_os("ARVALEZ_KEEP_TEST_OUTPUT").is_some() {
        let kept = directory.keep();
        eprintln!("{target}: keeping {}", kept.display());
        kept
    } else {
        directory.path().to_owned()
    };
    fs::write(directory.join("openapi.json"), specification(names).to_string()).unwrap();
    fs::write(directory.join("arvalez.toml"), PAGINATION).unwrap();
    for grouped in [false, true] {
        if grouped && target == "python-mini" {
            continue;
        }
        let output = directory.join(format!("{target}-{grouped}"));
        generate(target, &directory, &output, grouped);
        check(target, &directory, &output, grouped);
    }
}

#[test]
fn hostile_names_build_in_every_language() {
    let names: Vec<String> = HOSTILE.iter().map(|name| (*name).to_owned()).collect();
    for target in TARGETS {
        build(target, &names);
    }
}

/// Words the language itself gives a meaning, which the generated code may
/// not mention and which therefore cannot be found by reading it.
fn language_words(target: &str) -> &'static [&'static str] {
    match target {
        "go" => &[
            "break", "case", "chan", "const", "continue", "default", "defer", "else", "fallthrough",
            "for", "func", "go", "goto", "if", "import", "interface", "map", "package", "range",
            "return", "select", "struct", "switch", "type", "var", "any", "bool", "byte",
            "comparable", "error", "float64", "int", "int64", "rune", "string", "uint", "true",
            "false", "iota", "nil", "append", "cap", "clear", "close", "copy", "delete", "len",
            "make", "max", "min", "new", "panic", "print", "println", "recover", "init", "main",
        ],
        "typescript" => &[
            "break", "case", "catch", "class", "const", "continue", "debugger", "default", "delete",
            "do", "else", "enum", "export", "extends", "false", "finally", "for", "function", "if",
            "import", "in", "instanceof", "new", "null", "return", "super", "switch", "this", "throw",
            "true", "try", "typeof", "var", "void", "while", "with", "yield", "let", "static",
            "implements", "interface", "package", "private", "protected", "public", "await", "async",
            "arguments", "eval", "undefined", "globalThis", "any", "unknown", "never", "object",
            "string", "number", "boolean", "symbol", "bigint", "type", "namespace", "declare", "as",
            "of", "get", "set", "constructor", "prototype", "toString", "Object", "Array", "Date",
            "Map", "Set", "Symbol", "Function", "Number", "Boolean", "Request", "Headers", "Blob",
        ],
        "nushell" => &[
            "let", "mut", "const", "if", "else", "for", "in", "while", "loop", "match", "def",
            "export", "use", "module", "return", "true", "false", "null", "do", "try", "catch",
            "not", "and", "or", "xor", "env", "nu", "it", "nothing", "alias", "extern", "source",
            "overlay", "hide", "break", "continue", "where", "main", "client", "models", "mod",
        ],
        _ => &[
            "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class",
            "continue", "def", "del", "elif", "else", "except", "finally", "for", "from", "global",
            "if", "import", "in", "is", "lambda", "nonlocal", "not", "or", "pass", "raise", "return",
            "try", "while", "with", "yield", "match", "case", "type", "self", "cls", "str", "int",
            "float", "bool", "bytes", "list", "dict", "tuple", "set", "object", "len", "print", "id",
            "input", "isinstance", "super", "property", "range", "map", "filter", "any", "all",
            "min", "max", "sum", "open", "format", "hash", "iter", "next", "repr", "vars", "getattr",
            "model_config", "model_dump", "model_fields", "model_validate", "copy", "json", "schema",
            "validate", "construct", "fields",
        ],
    }
}

/// Derived names are built by adding these to a specification name, so a name
/// without the affix is what makes the derived name collide.
const AFFIXES: &[&str] = &[
    "Params", "Service", "Raw", "Paginator", "Collect", "Api", "Values", "Response", "Model",
    "_raw", "_paginator", "_collect", "-paginator", "-collect", "execute", "With", "Without",
    "New", "make-", "Async", "Sync", "_",
];

/// Every identifier-like word in the generated source files under `output`.
fn vocabulary(output: &Path, words: &mut BTreeSet<String>) {
    for entry in fs::read_dir(output).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            vocabulary(&path, words);
            continue;
        }
        let source = ["go", "py", "ts", "nu"]
            .iter()
            .any(|extension| path.extension().is_some_and(|found| found == *extension));
        if !source {
            continue;
        }
        let text = fs::read_to_string(&path).unwrap();
        // Kebab-case words matter to Nushell; plain identifiers to the rest.
        for allow_dash in [false, true] {
            for word in text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || (allow_dash && c == '-'))) {
                let word = word.trim_matches('-');
                if word.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') {
                    words.insert(word.to_owned());
                }
            }
        }
    }
}

/// The generated code is its own list of names to stay away from. Feeding all
/// of them back as specification names fails as soon as a template gains a
/// name that nothing reserves.
#[test]
fn generated_vocabulary_is_safe_as_specification_names() {
    let seed: Vec<String> = HOSTILE.iter().take(12).map(|name| (*name).to_owned()).collect();
    for target in TARGETS {
        let directory = tempdir().unwrap();
        fs::write(directory.path().join("openapi.json"), specification(&seed).to_string()).unwrap();
        fs::write(directory.path().join("arvalez.toml"), PAGINATION).unwrap();
        let mut words = BTreeSet::new();
        for grouped in [false, true] {
            if grouped && target == "python-mini" {
                continue;
            }
            let output = directory.path().join(format!("seed-{grouped}"));
            generate(target, directory.path(), &output, grouped);
            vocabulary(&output, &mut words);
        }
        words.extend(language_words(target).iter().map(|word| (*word).to_owned()));
        let stems: Vec<String> = words
            .iter()
            .flat_map(|word| {
                AFFIXES.iter().filter_map(|affix| {
                    word.strip_suffix(affix)
                        .or_else(|| word.strip_prefix(affix))
                        .filter(|stem| !stem.is_empty())
                        .map(str::to_owned)
                })
            })
            .collect();
        words.extend(stems);
        // The fixture's own schemas keep their definitions.
        words.retain(|word| !["ArvalezBag", "ArvalezKind", "ArvalezPage"].contains(&word.as_str()));
        assert!(words.len() > 100, "{target}: implausibly small vocabulary");
        let names: Vec<String> = words.into_iter().collect();
        build(target, &names);
    }
}
