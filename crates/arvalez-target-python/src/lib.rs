//! Full-featured Python SDK generator.
//!
//! All code-structure decisions live in the Tera templates.  This file only
//! provides Python-specific string helpers, Tera filters, and a
//! backward-compatible public API.  [`declare_target!`] wires the static
//! parts together.

use std::collections::HashMap;

use arvalez_target_core::{operation_with_identifiers, to_pascal_case};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tera::Tera;

mod names;
mod sanitize;
#[cfg(test)]
mod tests;

pub use arvalez_target_core::{CommonConfig, GeneratedFile};
pub use names::{Names, names};
use sanitize::is_python_keyword;
use sanitize::sanitize_subsection_name;
pub use sanitize::{sanitize_class_name, sanitize_identifier};

// ── Config ────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TargetConfig {
    #[serde(default)]
    pub group_by_tag: bool,
    #[serde(default)]
    pub keyword_only: bool,
}

// ── Templates ─────────────────────────────────────────────────────────────────

pub const TEMPLATES: &[(&str, &str)] = &[
    ("root/src/{package_name}/_pagination.py.tera", arvalez_target_core::PYTHON_PAGINATION_TEMPLATE),
    ("partials/paginator.py.tera", arvalez_target_core::PYTHON_PAGINATOR_TEMPLATE),
    ("partials/pagination_class.py.tera", arvalez_target_core::PYTHON_PAGINATION_CLASS_TEMPLATE),
    (
        "root/pyproject.toml.tera",
        include_str!("../templates/root/pyproject.toml.tera"),
    ),
    (
        "root/README.md.tera",
        include_str!("../templates/root/README.md.tera"),
    ),
    (
        "root/src/{package_name}/__init__.py.tera",
        include_str!("../templates/root/src/{package_name}/__init__.py.tera"),
    ),
    (
        "root/src/{package_name}/models.py.tera",
        include_str!("../templates/root/src/{package_name}/models.py.tera"),
    ),
    (
        "root/src/{package_name}/client.py.tera",
        include_str!("../templates/root/src/{package_name}/client.py.tera"),
    ),
    (
        "root/src/{package_name}/utils.py.tera",
        include_str!("../templates/root/src/{package_name}/utils.py.tera"),
    ),
    (
        "root/src/{package_name}/py.typed.tera",
        include_str!("../templates/root/src/{package_name}/py.typed.tera"),
    ),
    (
        "partials/model.py.tera",
        include_str!("../templates/partials/model.py.tera"),
    ),
    (
        "partials/client_method.py.tera",
        include_str!("../templates/partials/client_method.py.tera"),
    ),
    (
        "partials/client_class.py.tera",
        include_str!("../templates/partials/client_class.py.tera"),
    ),
    (
        "partials/tag_client_class.py.tera",
        include_str!("../templates/partials/tag_client_class.py.tera"),
    ),
];

// ── Tera filters ──────────────────────────────────────────────────────────────

pub fn register_filters(tera: &mut Tera) {
    tera.register_filter("validate_pagination_helpers", |v: &Value, _: &HashMap<String, Value>| {
        arvalez_target_core::validate_pagination_helper_names(v, sanitize_identifier, &["_paginator", "_collect"], &["_arvalez_pagination", "_arvalez_pagination_specs", "_arvalez_pagination_types"]).map(Value::Bool)
    });
    tera.register_filter("py_operation", |v: &Value, _: &HashMap<String, Value>| {
        let mut operation =
            operation_with_identifiers(v, names::RESERVED_PARAMETERS, names::parameter_identifier);
        operation["names"] = operation_names(v);
        Ok(operation)
    });
    // {{ field | py_field_name }} — the attribute name, unique within its model
    tera.register_filter("py_field_name", |v: &Value, _: &HashMap<String, Value>| {
        Ok(Value::String(arvalez_target_core::field_identifier(v, names::field_identifier)))
    });
    // {{ type_ref | py_type }} — TypeRef JSON → Python type annotation (models context)
    // {{ type_ref | py_type(context="client_input") }} — client input annotation
    // {{ type_ref | py_type(context="client_output") }} — client output annotation
    tera.register_filter("py_type", |v: &Value, args: &HashMap<String, Value>| {
        let context = args
            .get("context")
            .and_then(Value::as_str)
            .unwrap_or("model");
        let format = args
            .get("format")
            .and_then(Value::as_str)
            .or_else(|| {
                args.get("attributes")
                    .and_then(|attributes| attributes.get("format"))
                    .and_then(Value::as_str)
            });
        let content_media_type = args
            .get("attributes")
            .and_then(|attributes| attributes.get("content_media_type"))
            .and_then(Value::as_str);
        Ok(Value::String(type_ref_to_py(
            v,
            context,
            format,
            content_media_type,
        )))
    });

    // {{ field | py_field_allows_none }} - whether the generated default can be None
    tera.register_filter(
        "py_field_allows_none",
        |v: &Value, _: &HashMap<String, Value>| {
            let nullable = v.get("nullable").and_then(Value::as_bool).unwrap_or(false);
            let optional = v.get("optional").and_then(Value::as_bool).unwrap_or(false);
            let has_default = v
                .get("attributes")
                .and_then(Value::as_object)
                .is_some_and(|attributes| attributes.contains_key("default"));
            Ok(Value::Bool(nullable || (optional && !has_default)))
        },
    );

    // {{ field | py_field_assignment(py_name=py_name) }} - field to default/alias suffix
    tera.register_filter(
        "py_field_assignment",
        |v: &Value, args: &HashMap<String, Value>| {
            let field_name = v.get("name").and_then(Value::as_str).unwrap_or("");
            let py_name = args
                .get("py_name")
                .and_then(Value::as_str)
                .unwrap_or(field_name);
            let optional = v.get("optional").and_then(Value::as_bool).unwrap_or(false);
            let default = v
                .get("attributes")
                .and_then(Value::as_object)
                .and_then(|attributes| attributes.get("default"))
                .filter(|_| v["attributes"][arvalez_target_core::ALWAYS_PRESENT] != true);

            let default_expr = default
                .map(py_literal)
                .or_else(|| optional.then(|| "None".to_owned()));
            let needs_alias = field_name != py_name;

            if needs_alias {
                let mut field_args = Vec::new();
                if let Some(default_expr) = default_expr {
                    field_args.push(format!("default={default_expr}"));
                }
                field_args.push(format!(
                    "alias={}",
                    py_literal(&Value::String(field_name.to_owned()))
                ));
                return Ok(Value::String(format!(
                    " = Field({})",
                    field_args.join(", ")
                )));
            }

            Ok(Value::String(
                default_expr
                    .map(|expr| format!(" = {expr}"))
                    .unwrap_or_default(),
            ))
        },
    );

    // {{ "someIdentifier" | py_id }} — string → snake_case Python identifier
    tera.register_filter("py_id", |v: &Value, _: &HashMap<String, Value>| {
        Ok(Value::String(sanitize_identifier(v.as_str().unwrap_or(""))))
    });

    // {{ "SomeName" | py_class_name }} — string → PascalCase Python class name
    tera.register_filter("py_class_name", |v: &Value, _: &HashMap<String, Value>| {
        Ok(Value::String(sanitize_class_name(v.as_str().unwrap_or(""))))
    });

    // {{ "/users/{userId}" | py_fstring }} → "/users/{quote(str(user_id), safe='')}"
    // With `identifiers=true` the placeholders already are Python identifiers
    // (the path of an operation view) and are used as they are, through the
    // private aliases a parameter cannot shadow: "/users/{_quote(_str(user_id), safe='')}"
    tera.register_filter("py_fstring", |v: &Value, args: &HashMap<String, Value>| {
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
                out.push('{');
                if identifiers {
                    out.push_str("_quote(_str(");
                    out.push_str(&name);
                } else {
                    out.push_str("quote(str(");
                    out.push_str(&sanitize_identifier(&name));
                }
                out.push_str("), safe='')");
                out.push('}');
            } else if ch == '"' {
                out.push_str("\\\"");
            } else {
                out.push(ch);
            }
        }
        Ok(Value::String(out))
    });

    // {{ "import" | suffix_with_underscore_if_keyword }} → "import_"
    tera.register_filter(
        "suffix_with_underscore_if_keyword",
        |v: &Value, _: &HashMap<String, Value>| {
            let s = v.as_str().unwrap_or("");
            Ok(Value::String(if is_python_keyword(s) {
                format!("{s}_")
            } else {
                s.to_string()
            }))
        },
    );

    // {{ operations | tag_groups }} — operations[] → tag group objects
    tera.register_filter("tag_groups", |v: &Value, _: &HashMap<String, Value>| {
        let ops = v.as_array().map(Vec::as_slice).unwrap_or(&[]);
        Ok(Value::Array(compute_tag_groups(ops)))
    });

    // {{ operations | untagged_operations }} — operations without a primary tag
    tera.register_filter(
        "untagged_operations",
        |v: &Value, _: &HashMap<String, Value>| {
            let ops = v.as_array().map(Vec::as_slice).unwrap_or(&[]);
            let untagged: Vec<Value> = ops
                .iter()
                .filter(|op| operation_primary_tag(op).is_none())
                .cloned()
                .collect();
            Ok(Value::Array(untagged))
        },
    );

    // {{ op | py_doc_params }} — operation → params that carry a non-empty description
    tera.register_filter("py_doc_params", |v: &Value, _: &HashMap<String, Value>| {
        let params = v
            .get("params")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let doc_params: Vec<Value> = params
            .iter()
            .filter(|p| {
                p.get("attributes")
                    .and_then(|a| a.get("description"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .is_some_and(|d| !d.is_empty())
            })
            .cloned()
            .collect();
        Ok(Value::Array(doc_params))
    });

    // {{ op | py_return_type }} → {annotation, has_result, parse_expression, content_encoding}
    tera.register_filter("py_return_type", |v: &Value, _: &HashMap<String, Value>| {
        let responses = v
            .get("responses")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let success = responses.iter().find(|r| {
            r.get("status")
                .and_then(Value::as_str)
                .is_some_and(|s| s.starts_with('2'))
        });

        let result = match success {
            Some(r) => match r.get("type_ref").filter(|v| !v.is_null()) {
                Some(type_ref) => {
                    let format = r
                        .get("attributes")
                        .and_then(|a| a.get("format"))
                        .and_then(Value::as_str);
                    let annotation = type_ref_to_py(type_ref, "client_output", format, None);
                    let content_encoding = r
                        .get("attributes")
                        .and_then(|a| a.get("content_encoding"))
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    serde_json::json!({
                        "annotation": annotation,
                        "has_result": true,
                        "parse_expression": annotation,
                        "content_encoding": content_encoding,
                    })
                }
                None => serde_json::json!({
                    "annotation": "None",
                    "has_result": false,
                    "parse_expression": null,
                    "content_encoding": null,
                }),
            },
            None => serde_json::json!({
                "annotation": "None",
                "has_result": false,
                "parse_expression": null,
                "content_encoding": null,
            }),
        };
        Ok(result)
    });
}

fn py_literal(value: &Value) -> String {
    match value {
        Value::Null => "None".to_owned(),
        Value::Bool(value) => {
            if *value {
                "True".to_owned()
            } else {
                "False".to_owned()
            }
        }
        Value::Number(value) => value.to_string(),
        Value::String(value) => serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_owned()),
        Value::Array(values) => format!(
            "[{}]",
            values
                .iter()
                .map(py_literal)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::Object(values) => format!(
            "{{{}}}",
            values
                .iter()
                .map(|(key, value)| format!(
                    "{}: {}",
                    py_literal(&Value::String(key.clone())),
                    py_literal(value)
                ))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

// ── TypeRef → Python type ─────────────────────────────────────────────────────

pub(crate) fn type_ref_to_py(
    v: &Value,
    context: &str,
    format: Option<&str>,
    content_media_type: Option<&str>,
) -> String {
    let client_context = matches!(context, "client" | "client_input" | "client_output");
    match v.get("kind").and_then(Value::as_str) {
        Some("primitive") => match v["name"].as_str().unwrap_or("any") {
            "string" if content_media_type == Some("application/octet-stream") => "bytes",
            "string" => match format {
                Some("uuid4") => match context {
                    "client" | "client_input" => "UUID | str",
                    _ => "UUID4",
                },
                Some("uuid") => match context {
                    "client" | "client_input" => "UUID | str",
                    _ => "UUID",
                },
                _ => "str",
            },
            "integer" => "int",
            "number" => "float",
            "boolean" => "bool",
            "binary" => "bytes",
            "null" => "None",
            "never" => "Never",
            _ => "Any",
        }
        .into(),
        Some("named") => {
            let name = to_pascal_case(v["name"].as_str().unwrap_or("Any"));
            if client_context {
                format!("models.{name}")
            } else {
                name
            }
        }
        Some("enum") => type_ref_to_py(&v["base"], context, format, content_media_type),
        Some("array") => format!(
            "list[{}]",
            type_ref_to_py(&v["item"], context, None, None)
        ),
        Some("tuple") => {
            let items = v
                .get("items")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .map(|item| type_ref_to_py(item, context, None, None))
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            match v
                .get("rest")
                .and_then(|rest| rest.get("kind"))
                .and_then(Value::as_str)
            {
                Some("typed") if items.is_empty() => format!(
                    "tuple[{}, ...]",
                    type_ref_to_py(&v["rest"]["item"], context, None, None)
                ),
                Some("typed") => format!(
                    "tuple[{items}, *tuple[{}, ...]]",
                    type_ref_to_py(&v["rest"]["item"], context, None, None)
                ),
                Some("any") if items.is_empty() => "tuple[Any, ...]".into(),
                Some("any") => format!("tuple[{items}, *tuple[Any, ...]]"),
                _ if items.is_empty() => "tuple[()]".into(),
                _ => format!("tuple[{items}]"),
            }
        }
        Some("map") => format!(
            "dict[str, {}]",
            type_ref_to_py(&v["value"], context, None, None)
        ),
        Some("union") => v["variants"]
            .as_array()
            .map(|vs| {
                vs.iter()
                    .map(|v| type_ref_to_py(v, context, None, None))
                    .collect::<Vec<_>>()
                    .join(" | ")
            })
            .unwrap_or_else(|| "Any".into()),
        _ => "Any".into(),
    }
}

/// The method names of an operation view: the allocated ones, or the names
/// derived from the operation alone when the IR was not prepared for Python.
fn operation_names(op: &Value) -> Value {
    let stored = |key: &str| arvalez_target_core::operation_name(op, key).map(str::to_owned);
    let method =
        stored("method").unwrap_or_else(|| sanitize_identifier(op["name"].as_str().unwrap_or("")));
    serde_json::json!({
        "raw": stored("raw").unwrap_or_else(|| format!("_{method}_raw")),
        "paginator": stored("paginator").unwrap_or_else(|| format!("{method}_paginator")),
        "collect": stored("collect").unwrap_or_else(|| format!("{method}_collect")),
        "method": method,
    })
}

// ── Tag groups ────────────────────────────────────────────────────────────────

fn operation_primary_tag(op: &Value) -> Option<String> {
    op.get("attributes")
        .and_then(|a| a.get("tags"))
        .and_then(Value::as_array)
        .and_then(|tags| tags.first())
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
}

fn compute_tag_groups(ops: &[Value]) -> Vec<Value> {
    use std::collections::BTreeMap;
    let mut groups: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for op in ops {
        if let Some(tag) = operation_primary_tag(op) {
            groups.entry(tag).or_default().push(op.clone());
        }
    }
    groups
        .into_iter()
        .map(|(tag, group_ops)| {
            let group = &group_ops[0]["attributes"][arvalez_target_core::GROUP];
            let class_base_name = group["class_base_name"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| sanitize_class_name(&tag));
            let property_name = group["property_name"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| sanitize_subsection_name(&tag));
            serde_json::json!({
                "tag": tag,
                "property_name": property_name,
                "class_base_name": class_base_name,
                "async_class_name": format!("Async{class_base_name}Api"),
                "sync_class_name": format!("Sync{class_base_name}Api"),
                "operations": group_ops,
            })
        })
        .collect()
}

// ── Declare target ─────────────────────────────────────────────────────────────

arvalez_target_core::declare_target! {
    config:    TargetConfig,
    templates: TEMPLATES,
    filters:   register_filters,
    model_target: arvalez_target_core::ModelTarget::Python,
    model_identifier: sanitize_class_name,
    names: names,
}
