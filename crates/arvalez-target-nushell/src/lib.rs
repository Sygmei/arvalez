//! Minimal Nushell SDK generator.
//!
//! The only Rust logic here is Nushell-specific string sanitisation and
//! TypeRef → Nushell type conversion.  All code-structure decisions live in
//! the Tera templates.  [`declare_target!`] wires the static parts together.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tera::Tera;
use arvalez_target_core::{Scope, Suffix};

mod names;
pub use names::{Names, names};

// ── Config ────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TargetConfig {
    /// Default base URL embedded in generated command stubs.
    pub default_base_url: String,
    /// When `true`, commands are emitted as `"tag-name command-name"` subcommands.
    #[serde(default)]
    pub group_by_tag: bool,
}

impl Default for TargetConfig {
    fn default() -> Self {
        Self { default_base_url: String::new(), group_by_tag: false }
    }
}

// ── Templates ─────────────────────────────────────────────────────────────────

/// Template name encodes the output path: strip the `root/` prefix, strip `.tera`,
/// then expand `{var}` placeholders.  Templates under `partials/` are included by
/// others and are never rendered directly to a file.
pub const TEMPLATES: &[(&str, &str)] = &[
    ("partials/request.nu.tera", include_str!("../templates/partials/request.nu.tera")),
    ("partials/paginator.nu.tera", include_str!("../templates/partials/paginator.nu.tera")),
    ("partials/pagination_runtime.nu.tera", include_str!("../templates/partials/pagination_runtime.nu.tera")),
    ("root/README.md.tera", include_str!("../templates/root/README.md.tera")),
    ("root/mod.nu.tera", include_str!("../templates/root/mod.nu.tera")),
    ("root/client.nu.tera", include_str!("../templates/root/client.nu.tera")),
    ("root/models.nu.tera", include_str!("../templates/root/models.nu.tera")),
    (
        "partials/command.nu.tera",
        include_str!("../templates/partials/command.nu.tera"),
    ),
    (
        "partials/model_record.nu.tera",
        include_str!("../templates/partials/model_record.nu.tera"),
    ),
];

// ── Tera filters ──────────────────────────────────────────────────────────────

pub fn register_filters(tera: &mut Tera) {
    tera.register_filter("validate_pagination_helpers", |v: &Value, _: &HashMap<String, Value>| {
        arvalez_target_core::validate_pagination_helper_names(v, sanitize_command, &["-paginator", "-collect"], &["arvalez-pagination-pages", "arvalez-pagination-value"]).map(Value::Bool)
    });
    // {{ op | nu_operation(group_by_tag=group_by_tag) }} — operation view with
    // variable names, flag names, local names and command names
    tera.register_filter("nu_operation", |v: &Value, args: &HashMap<String, Value>| {
        let mut view = operation_view(v);
        let grouped = args.get("group_by_tag").and_then(Value::as_bool) == Some(true);
        view["names"] = command_names(v, grouped);
        Ok(view)
    });
    // {{ field | nu_field_var }} — the variable of a record constructor argument
    tera.register_filter("nu_field_var", |v: &Value, _: &HashMap<String, Value>| {
        Ok(Value::String(field_variable(v)))
    });
    // {{ type_ref | nu_type }} — TypeRef JSON → Nushell type annotation
    tera.register_filter("nu_type", |v: &Value, _: &HashMap<String, Value>| {
        Ok(Value::String(type_ref_to_nu(v)))
    });
    // Boolean-valued flags must remain value options, including explicit false.
    tera.register_filter("nu_flag_type", |v: &Value, _: &HashMap<String, Value>| {
        let t = type_ref_to_nu(v);
        Ok(Value::String(if t == "bool" { "oneof<bool, nothing>".into() } else { t }))
    });
    // {{ "someIdentifier" | nu_var }} — string → snake_case Nushell variable name (keyword-escaped)
    tera.register_filter("nu_var", |v: &Value, _: &HashMap<String, Value>| {
        Ok(Value::String(sanitize_variable(v.as_str().unwrap_or(""))))
    });
    // {{ "someIdentifier" | nu_cmd }} — string → kebab-case Nushell command / flag name
    tera.register_filter("nu_cmd", |v: &Value, _: &HashMap<String, Value>| {
        Ok(Value::String(sanitize_command(v.as_str().unwrap_or(""))))
    });
    // {{ "/users/{userId}" | nu_path }} → "/users/($user_id)"
    // With `identifiers=true` the placeholders already are variable names
    // (the path of an operation view) and are used as they are.
    tera.register_filter("nu_path", |v: &Value, args: &HashMap<String, Value>| {
        let identifiers = args.get("identifiers").and_then(Value::as_bool) == Some(true);
        let path = v.as_str().unwrap_or("");
        let mut out = String::with_capacity(path.len());
        let mut chars = path.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '{' {
                let mut name = String::new();
                for nc in chars.by_ref() {
                    if nc == '}' {
                        break;
                    }
                    name.push(nc);
                }
                out.push('(');
                out.push('$');
                if identifiers {
                    out.push_str(&name);
                } else {
                    out.push_str(&sanitize_variable(&name));
                }
                out.push(')');
            } else {
                out.push(ch);
            }
        }
        Ok(Value::String(out))
    });
    // {{ model.fields | nu_typed_record }} → "record<id: string, count: int>"
    tera.register_filter("nu_typed_record", |v: &Value, _: &HashMap<String, Value>| {
        let fields = match v.as_array() {
            Some(f) => f,
            None => return Ok(Value::String("record".into())),
        };
        if fields.is_empty() {
            return Ok(Value::String("record".into()));
        }
        let parts: Vec<String> = fields
            .iter()
            .map(|f| {
                let type_val = f.get("type_ref").unwrap_or(&Value::Null);
                format!("{}: {}", field_variable(f), if f["nullable"] == true && f["attributes"][arvalez_target_core::ALWAYS_PRESENT] == true { "any".into() } else { type_ref_to_nu(type_val) })
            })
            .collect();
        Ok(Value::String(format!("record<{}>", parts.join(", "))))
    });
}

// ── TypeRef → Nushell type ────────────────────────────────────────────────────

fn type_ref_to_nu(v: &Value) -> String {
    match v.get("kind").and_then(Value::as_str) {
        Some("primitive") => match v["name"].as_str().unwrap_or("") {
            "string" => "string",
            "integer" => "int",
            "number" => "float",
            "boolean" => "bool",
            "binary" => "binary",
            _ => "any",
        }
        .into(),
        Some("named") => "record".into(),
        Some("enum") => type_ref_to_nu(&v["base"]),
        Some("array") => format!("list<{}>", type_ref_to_nu(&v["item"])),
        // Nushell has homogeneous list types but no heterogeneous tuple type.
        Some("tuple") => "list<any>".into(),
        Some("map") => "record".into(),
        Some("union") => "any".into(),
        _ => "any".into(),
    }
}

// ── Identifier helpers ────────────────────────────────────────────────────────

fn split_words(name: &str) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    let mut current = String::new();
    for ch in name.chars() {
        if !ch.is_alphanumeric() {
            if !current.is_empty() {
                words.push(current.to_lowercase());
                current.clear();
            }
        } else if ch.is_uppercase() && !current.is_empty() {
            words.push(current.to_lowercase());
            current.clear();
            current.push(ch);
        } else {
            current.push(ch);
        }
    }
    if !current.is_empty() {
        words.push(current.to_lowercase());
    }
    words
}

pub(crate) fn sanitize_variable(name: &str) -> String {
    let words = split_words(name);
    let candidate = if words.is_empty() { "value".into() } else { words.join("_") };
    if candidate.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        format!("_{candidate}")
    } else if is_nushell_keyword(&candidate) {
        format!("{candidate}_")
    } else {
        candidate
    }
}

/// The variable of a parameter, before deduplication. Keywords are valid
/// parameter names in Nushell; only its own variables are not.
pub(crate) fn variable_name(name: &str) -> String {
    let words = split_words(name);
    let candidate = if words.is_empty() { "value".into() } else { words.join("_") };
    if candidate.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        format!("_{candidate}")
    } else {
        candidate
    }
}

/// Locals of a generated command body. They are named after the parameters
/// are, so that every flag keeps the name its variable needs.
const LOCALS: &[&str] = &[
    "path",
    "full_url",
    "query_parts",
    "headers",
    "pagination_state",
    "pagination_spec",
];

/// An operation with a variable and a flag name per parameter, the names of
/// the body's locals, and its path rewritten to use the variables.
pub(crate) fn operation_view(operation: &Value) -> Value {
    let mut view = operation.clone();
    let mut scope = Scope::new(names::RESERVED_VARIABLES.iter().copied());
    let mut in_path = HashMap::new();
    let mut anywhere = HashMap::new();
    if let Some(params) = view["params"].as_array_mut() {
        for param in params {
            let name = param["name"].as_str().unwrap_or("").to_owned();
            let identifier = scope.claim(&variable_name(&name), Suffix::SnakeNumber);
            if param["location"] == "path" {
                in_path.entry(name.clone()).or_insert_with(|| identifier.clone());
            }
            anywhere.entry(name).or_insert_with(|| identifier.clone());
            // `--some-flag` binds `$some_flag`; a leading underscore stays.
            let start = identifier.len() - identifier.trim_start_matches('_').len();
            let flag = format!("{}{}", &identifier[..start], identifier[start..].replace('_', "-"));
            param["flag"] = Value::String(flag);
            param["identifier"] = Value::String(identifier);
        }
    }
    for local in LOCALS {
        view[format!("{local}_identifier")] = Value::String(scope.claim(local, Suffix::Underscore));
    }
    let mut path = String::new();
    let mut rest = operation["path"].as_str().unwrap_or("");
    while let Some(open) = rest.find('{') {
        let Some(close) = rest[open..].find('}') else { break };
        let name = &rest[open + 1..open + close];
        path.push_str(&rest[..=open]);
        path.push_str(in_path.get(name).or_else(|| anywhere.get(name)).map_or(name, String::as_str));
        path.push('}');
        rest = &rest[open + close + 1..];
    }
    path.push_str(rest);
    view["path"] = Value::String(path);
    view
}

/// The command of an operation, before deduplication. Nushell reads a bare
/// number or file size (`1`, `1.5`, `10kb`) as a literal, not as a command
/// name, so such a name gets a word in front.
pub(crate) fn operation_command(name: &str) -> String {
    let command = sanitize_command(name);
    let unit = command.trim_start_matches(|c: char| c.is_ascii_digit());
    let exponent = unit.strip_prefix('e').is_some_and(|digits| {
        !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit())
    });
    let literal = unit.len() < command.len()
        && (exponent
            || matches!(
                unit,
                "" | "b" | "kb" | "mb" | "gb" | "tb" | "pb" | "eb" | "kib" | "mib" | "gib" | "tib" | "pib" | "eib"
            ));
    if literal { format!("op-{command}") } else { command }
}

/// The command names of an operation: the allocated ones, or the names
/// derived from the operation alone when the IR was not prepared for Nushell.
fn command_names(operation: &Value, grouped: bool) -> Value {
    let stored = |key: &str| arvalez_target_core::operation_name(operation, key).map(str::to_owned);
    let command = stored("method").unwrap_or_else(|| {
        let name = operation_command(operation["name"].as_str().unwrap_or(""));
        match operation["attributes"]["tags"][0].as_str().filter(|_| grouped) {
            Some(tag) => format!("{} {name}", sanitize_command(tag)),
            None => name,
        }
    });
    serde_json::json!({
        "paginator": stored("paginator").unwrap_or_else(|| format!("{command}-paginator")),
        "collect": stored("collect").unwrap_or_else(|| format!("{command}-collect")),
        "command": command,
    })
}

fn field_variable(field: &Value) -> String {
    arvalez_target_core::field_identifier(field, sanitize_variable)
}

pub(crate) fn sanitize_command(name: &str) -> String {
    let words = split_words(name);
    if words.is_empty() { "command".into() } else { words.join("-") }
}

fn is_nushell_keyword(name: &str) -> bool {
    matches!(
        name,
        "let" | "mut" | "if" | "else" | "for" | "in" | "while" | "loop"
            | "match" | "def" | "export" | "use" | "module" | "return"
            | "true" | "false" | "null" | "do" | "try" | "catch" | "from"
            | "into" | "not" | "and" | "or" | "xor" | "bit-and" | "bit-or"
    )
}

arvalez_target_core::declare_target! {
    config:    TargetConfig,
    templates: TEMPLATES,
    filters:   register_filters,
    model_target: arvalez_target_core::ModelTarget::Nushell,
    model_identifier: sanitize_command,
    names: names,
}

#[cfg(test)]
mod tests {
    use arvalez_ir::{
        Attributes, CoreIr, Field, HttpMethod, Operation, Parameter, ParameterLocation,
        RequestBody, Response, TypeRef,
    };
    use arvalez_target_core::{CommonConfig, PackageConfig};
    use serde_json::{Value, json};

    use crate::{TargetConfig, generate};

    fn sample_ir() -> CoreIr {
        CoreIr {
            models: vec![arvalez_ir::Model {
                id: "model.widget".into(),
                name: "Widget".into(),
                kind: arvalez_ir::ModelKind::Object,
                fields: vec![
                    Field::new("id", TypeRef::primitive("string")),
                    Field {
                        name: "count".into(),
                        type_ref: TypeRef::primitive("integer"),
                        optional: true,
                        nullable: false,
                        attributes: Attributes::default(),
                    },
                ],
                attributes: Attributes::default(),
                source: None,
            }],
            operations: vec![Operation {
                id: "operation.get_widget".into(),
                name: "get_widget".into(),
                method: HttpMethod::Get,
                path: "/widgets/{widget_id}".into(),
                params: vec![
                    Parameter {
                        name: "widget_id".into(),
                        location: ParameterLocation::Path,
                        type_ref: TypeRef::primitive("string"),
                        required: true,
                        attributes: Attributes::from([(
                            "description".into(),
                            Value::String("Unique widget identifier.".into()),
                        )]),
                    },
                    Parameter {
                        name: "include_count".into(),
                        location: ParameterLocation::Query,
                        type_ref: TypeRef::primitive("boolean"),
                        required: false,
                        attributes: Attributes::default(),
                    },
                ],
                request_body: None,
                responses: vec![Response {
                    status: "200".into(),
                    media_type: Some("application/json".into()),
                    type_ref: Some(TypeRef::named("Widget")),
                    attributes: Attributes::default(),
                }],
                attributes: Attributes::from([("tags".into(), json!(["widgets"]))]),
                source: None,
            }],
            ..Default::default()
        }
    }

    fn post_ir() -> CoreIr {
        CoreIr {
            models: vec![],
            operations: vec![Operation {
                id: "operation.create_widget".into(),
                name: "create_widget".into(),
                method: HttpMethod::Post,
                path: "/widgets".into(),
                params: vec![],
                request_body: Some(RequestBody {
                    required: true,
                    media_type: "application/json".into(),
                    type_ref: None,
                    attributes: Attributes::default(),
                }),
                responses: vec![Response {
                    status: "201".into(),
                    media_type: Some("application/json".into()),
                    type_ref: None,
                    attributes: Attributes::default(),
                }],
                attributes: Attributes::default(),
                source: None,
            }],
            ..Default::default()
        }
    }

    fn default_common() -> CommonConfig {
        CommonConfig { package: PackageConfig { name: "my-api".into(), version: "0.1.0".into(), description: None },
        ..Default::default()
    }
    }

    #[test]
    fn renders_basic_nushell_package() {
        let common = CommonConfig {
            package: PackageConfig { name: "my-api".into(), version: "1.0.0".into(), description: None },
        ..Default::default()
    };
        let config = TargetConfig {
            default_base_url: "https://api.example.com".into(),
            group_by_tag: false,
        };

        let files = generate(&sample_ir(), None, &common, &config).expect("should render");

        let paths: Vec<_> = files.iter().map(|f| f.path.to_str().unwrap()).collect();
        assert!(paths.contains(&"README.md"), "README.md missing");
        assert!(paths.contains(&"mod.nu"), "mod.nu missing");
        assert!(paths.contains(&"client.nu"), "client.nu missing");
        assert!(paths.contains(&"models.nu"), "models.nu missing");
    }

    #[test]
    fn client_contains_command_and_path_param() {
        let config = TargetConfig::default();
        let files =
            generate(&sample_ir(), None, &default_common(), &config).expect("should render");

        let client = files.iter().find(|f| f.path.ends_with("client.nu")).expect("client.nu");

        assert!(client.contents.contains("get-widget"), "command name not found");
        assert!(client.contents.contains("widget_id"), "path param not found");
        assert!(client.contents.contains("http get"), "http verb not found");
    }

    #[test]
    fn models_contains_make_command() {
        let config = TargetConfig::default();
        let files =
            generate(&sample_ir(), None, &default_common(), &config).expect("should render");

        let models = files.iter().find(|f| f.path.ends_with("models.nu")).expect("models.nu");

        assert!(
            models.contents.contains("make-widget"),
            "model constructor not found: {}",
            models.contents
        );
    }

    #[test]
    fn post_command_includes_body() {
        let config = TargetConfig::default();
        let files =
            generate(&post_ir(), None, &default_common(), &config).expect("should render");

        let client = files.iter().find(|f| f.path.ends_with("client.nu")).expect("client.nu");

        assert!(client.contents.contains("create-widget"), "command not found");
        assert!(
            client.contents.contains("--body"),
            "--body flag not found in: {}",
            client.contents
        );
        assert!(client.contents.contains("http post"), "http post not found");
    }

    #[test]
    fn models_use_typed_record_return() {
        let config = TargetConfig::default();
        let files =
            generate(&sample_ir(), None, &default_common(), &config).expect("should render");

        let models = files.iter().find(|f| f.path.ends_with("models.nu")).expect("models.nu");

        // The Widget model has id: string and count: int, so the constructor should
        // return a typed record rather than the bare `record` annotation.
        assert!(
            models.contents.contains("record<"),
            "typed record annotation not found in: {}",
            models.contents
        );
        assert!(
            models.contents.contains("id: string"),
            "typed field id: string not found in: {}",
            models.contents
        );
    }

    #[test]
    fn group_by_tag_prefixes_command_name() {
        let config = TargetConfig { default_base_url: String::new(), group_by_tag: true };
        let files =
            generate(&sample_ir(), None, &default_common(), &config).expect("should render");

        let client = files.iter().find(|f| f.path.ends_with("client.nu")).expect("client.nu");

        // The get_widget operation has tag "widgets", so with group_by_tag the
        // export should be `"widgets get-widget"`.
        assert!(
            client.contents.contains("widgets get-widget"),
            "tagged subcommand not found in: {}",
            client.contents
        );
    }

    #[test]
    fn no_group_by_tag_uses_flat_command_name() {
        let config = TargetConfig::default();
        let files =
            generate(&sample_ir(), None, &default_common(), &config).expect("should render");

        let client = files.iter().find(|f| f.path.ends_with("client.nu")).expect("client.nu");

        // Without group_by_tag the command should just be `"get-widget"`.
        assert!(
            client.contents.contains("\"get-widget\""),
            "flat command name not found in: {}",
            client.contents
        );
        assert!(
            !client.contents.contains("\"widgets get-widget\""),
            "tag prefix should not appear without group_by_tag"
        );
    }
}
