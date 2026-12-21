//! TypeScript SDK generator.
//!
//! All code-structure decisions live in the Tera templates.  Each Tera filter
//! here performs one TypeScript-specific transformation (type conversion,
//! identifier sanitisation, etc.).  [`declare_target!`] wires everything
//! together.

use std::collections::HashMap;

use arvalez_target_core::{operation_with_locals, split_words, to_pascal_case};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tera::Tera;

mod names;
pub use names::{Names, names};

// ── Config ─────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TargetConfig {
    pub group_by_tag: bool,
}

impl Default for TargetConfig {
    fn default() -> Self {
        Self { group_by_tag: false }
    }
}

// ── Templates ──────────────────────────────────────────────────────────────────

/// Template name encodes the output path: strip the `root/` prefix, strip
/// `.tera`, then expand `{var}` placeholders.  Templates under `partials/` are
/// included by others and are never rendered directly to a file.
pub const TEMPLATES: &[(&str, &str)] = &[
    ("root/src/pagination.ts.tera", include_str!("../templates/root/src/pagination.ts.tera")),
    ("partials/paginator.ts.tera", include_str!("../templates/partials/paginator.ts.tera")),
    ("root/package.json.tera",       include_str!("../templates/root/package.json.tera")),
    ("root/tsconfig.json.tera",      include_str!("../templates/root/tsconfig.json.tera")),
    ("root/README.md.tera",          include_str!("../templates/root/README.md.tera")),
    ("root/src/models.ts.tera",      include_str!("../templates/root/src/models.ts.tera")),
    ("root/src/params.ts.tera",       include_str!("../templates/root/src/params.ts.tera")),
    ("root/src/client.ts.tera",      include_str!("../templates/root/src/client.ts.tera")),
    ("root/src/utils.ts.tera",       include_str!("../templates/root/src/utils.ts.tera")),
    ("root/src/index.ts.tera",       include_str!("../templates/root/src/index.ts.tera")),
    ("partials/model_interface.ts.tera", include_str!("../templates/partials/model_interface.ts.tera")),
    ("partials/client_method.ts.tera",   include_str!("../templates/partials/client_method.ts.tera")),
    ("partials/tag_group.ts.tera",       include_str!("../templates/partials/tag_group.ts.tera")),
];

// ── Tera filters ───────────────────────────────────────────────────────────────

pub fn register_filters(tera: &mut Tera) {
    tera.register_filter("validate_pagination_helpers", |v: &Value, _: &HashMap<String, Value>| {
        arvalez_target_core::validate_pagination_helper_names(v, sanitize_identifier, &["Paginator", "Collect"], &[]).map(Value::Bool)
    });
    tera.register_filter("ts_input_types", |v: &Value, _: &HashMap<String, Value>| {
        Ok(arvalez_target_core::operation_input_type_names(v, sanitize_type_name, names::RESERVED_INPUT_TYPES))
    });
    tera.register_filter("ts_operation", |v: &Value, args: &HashMap<String, Value>| {
        let mut operation = operation_with_locals(v, &[
            ("params_identifier", "params"),
            ("path_identifier", "path"),
            ("base_query_identifier", "baseQuery"),
            ("query_identifier", "query"),
            ("headers_identifier", "headers"),
            ("merged_headers_identifier", "mergedHeaders"),
            ("request_init_identifier", "requestInit"),
            ("response_identifier", "response"),
            ("body_identifier", "body"),
            ("request_options_identifier", "requestOptions"),
        ], sanitize_identifier);
        let names = args.get("types").ok_or_else(|| tera::Error::msg("ts_operation requires types=ir | ts_input_types"))?;
        operation["params_type"] = names[v["id"].as_str().unwrap_or("")].clone();
        operation["names"] = operation_names(v);
        // Inputs are read as properties of the input object. They never become
        // locals, so no parameter name can shadow anything a method uses.
        let models = models_prefix(args);
        let inputs = operation["params_identifier"].as_str().unwrap_or("params").to_owned();
        let accessor = |identifier: &Value| format!("{inputs}.{}", identifier.as_str().unwrap_or(""));
        if let Some(params) = operation["params"].as_array_mut() {
            for param in params {
                param["accessor"] = Value::String(accessor(&param["identifier"]));
            }
        }
        operation["body_accessor"] = Value::String(accessor(&operation["body_identifier"]));
        operation["accessor_path"] = Value::String(
            operation["path"].as_str().unwrap_or("").replace('{', &format!("{{{inputs}.")),
        );
        let mut fields = op_params(&operation).to_vec();
        for field in &mut fields { field["type"] = Value::String(type_ref_to_ts_in(&field["type_ref"], models)); }
        if let Some(body) = operation.get("request_body").filter(|body| !body.is_null()) {
            fields.push(json!({
                "identifier": operation["body_identifier"], "accessor": operation["body_accessor"],
                "required": body["required"],
                "type": body.get("type_ref").map(|ty| type_ref_to_ts_in(ty, models)).unwrap_or_else(|| "unknown".into()),
                "attributes": body["attributes"],
            }));
        }
        operation["has_required_inputs"] = Value::Bool(fields.iter().any(|field| field["required"] == true));
        operation["input_fields"] = Value::Array(fields);
        Ok(operation)
    });
    // {{ type_ref | ts_type }} — TypeRef JSON → TypeScript type annotation
    // {{ type_ref | ts_type(models="models.") }} — the same outside `models.ts`
    tera.register_filter("ts_type", |v: &Value, args: &HashMap<String, Value>| {
        Ok(Value::String(type_ref_to_ts_in(v, models_prefix(args))))
    });
    // {{ "someIdentifier" | ts_id }} — string → camelCase TS identifier
    tera.register_filter("ts_id", |v: &Value, _: &HashMap<String, Value>| {
        Ok(Value::String(sanitize_identifier(v.as_str().unwrap_or(""))))
    });
    // {{ "someType" | ts_type_name }} — string → PascalCase TS type name
    tera.register_filter("ts_type_name", |v: &Value, _: &HashMap<String, Value>| {
        Ok(Value::String(sanitize_type_name(v.as_str().unwrap_or(""))))
    });
    // {{ "getWidget" | ts_raw_method }} → "_getWidgetRaw"
    tera.register_filter("ts_raw_method", |v: &Value, _: &HashMap<String, Value>| {
        Ok(Value::String(format!("_{}Raw", sanitize_identifier(v.as_str().unwrap_or("")))))
    });
    // {{ "field-name" | ts_property }} — safe property key (quoted if needed)
    tera.register_filter("ts_property", |v: &Value, _: &HashMap<String, Value>| {
        let name = v.as_str().unwrap_or("");
        let result = if is_valid_ts_identifier(name) && !is_ts_keyword(name) {
            name.to_owned()
        } else {
            format!("{name:?}")
        };
        Ok(Value::String(result))
    });
    // {{ "/users/{userId}" | ts_path }} → "`/users/${userId}`"
    tera.register_filter("ts_path", |v: &Value, _: &HashMap<String, Value>| {
        Ok(Value::String(render_path_template(v.as_str().unwrap_or(""))))
    });
    // {{ "doc text" | ts_doc_text }} — escape */ in doc comments
    tera.register_filter("ts_doc_text", |v: &Value, _: &HashMap<String, Value>| {
        Ok(Value::String(v.as_str().unwrap_or("").replace("*/", "*\\/")))
    });
    // {{ "some tag" | ts_tag_prop }} — tag name → JS property identifier
    tera.register_filter("ts_tag_prop", |v: &Value, _: &HashMap<String, Value>| {
        let property = split_words(v.as_str().unwrap_or("")).join("_");
        let result = if property.is_empty() {
            "default".to_owned()
        } else if is_ts_keyword(&property) {
            format!("{property}_")
        } else {
            property
        };
        Ok(Value::String(result))
    });
    // {{ enum_values | ts_enum_expression }} — array of values → `"A" | "B"`
    tera.register_filter("ts_enum_expression", |v: &Value, _: &HashMap<String, Value>| {
        let expr = v
            .as_array()
            .map(|arr| arr.iter().map(render_enum_variant).collect::<Vec<_>>().join(" | "))
            .unwrap_or_default();
        Ok(Value::String(expr))
    });
    // {{ ir | ts_inline_enums }} — IR → sorted inline enum declarations
    tera.register_filter("ts_inline_enums", |v: &Value, _: &HashMap<String, Value>| {
        Ok(Value::Array(collect_inline_enums(v)))
    });
    // {{ ir | ts_client_imports }} — IR → sorted client type import name list
    tera.register_filter("ts_client_imports", |v: &Value, _: &HashMap<String, Value>| {
        let mut names: Vec<String> = v
            .get("models")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .map(|m| sanitize_type_name(m.get("name").and_then(Value::as_str).unwrap_or("")))
                    .collect()
            })
            .unwrap_or_default();
        names.extend(
            collect_operation_inline_enums(v)
                .iter()
                .filter_map(|enumeration| enumeration.get("name").and_then(Value::as_str))
                .map(sanitize_type_name),
        );
        names.push("JsonValue".to_owned());
        names.sort();
        names.dedup();
        Ok(Value::String(names.join(", ")))
    });
    // {{ operations | ts_tag_groups }} — operations → [{property_name, bindings}]
    tera.register_filter("ts_tag_groups", |v: &Value, _: &HashMap<String, Value>| {
        let mut groups: std::collections::BTreeMap<String, (String, Vec<Value>)> = std::collections::BTreeMap::new();
        if let Some(ops) = v.as_array() {
            for op in ops {
                let primary_tag = op
                    .get("attributes")
                    .and_then(|a| a.get("tags"))
                    .and_then(Value::as_array)
                    .and_then(|tags| tags.first())
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                    .map(ToOwned::to_owned);
                if let Some(tag) = primary_tag {
                    let names = operation_names(op);
                    let (_, bindings) = groups.entry(tag.clone()).or_insert_with(|| {
                        let property = op["attributes"][arvalez_target_core::GROUP]["property_name"]
                            .as_str()
                            .map(str::to_owned)
                            .unwrap_or_else(|| tag_property_name(&tag));
                        (property, Vec::new())
                    });
                    bindings.push(json!({
                        "method_name": names["method"],
                        "raw_method_name": names["raw"],
                        "paginator_name": names["paginator"],
                        "collect_name": names["collect"],
                        "paginated": !op["attributes"][arvalez_target_core::PAGINATION].is_null(),
                    }));
                }
            }
        }
        let result: Vec<Value> = groups
            .into_iter()
            .map(|(_, (property_name, bindings))| {
                json!({ "property_name": property_name, "bindings": bindings })
            })
            .collect();
        Ok(Value::Array(result))
    });
    // {{ operation | ts_args_sig }} — operation → method args signature string
    tera.register_filter("ts_args_sig", |v: &Value, _: &HashMap<String, Value>| {
        Ok(Value::String(build_args_sig(v)))
    });
    // {{ operation | ts_fwd_args }} — operation → wrapper forward-args string
    tera.register_filter("ts_fwd_args", |v: &Value, _: &HashMap<String, Value>| {
        Ok(Value::String(build_fwd_args(v)))
    });
    // {{ operation | ts_return_type }} — operation → TypeScript return type
    tera.register_filter("ts_return_type", |v: &Value, args: &HashMap<String, Value>| {
        Ok(Value::String(build_return_type(v, models_prefix(args))))
    });
    // {{ operation.request_body.media_type | ts_body_kind }} → "json"|"form"|"binary"
    tera.register_filter("ts_body_kind", |v: &Value, _: &HashMap<String, Value>| {
        let kind = match v.as_str().unwrap_or("") {
            mt if mt == "application/json" => "json",
            mt if mt.starts_with("multipart/form-data") => "form",
            _ => "binary",
        };
        Ok(Value::String(kind.to_owned()))
    });
    // {{ operation | ts_response_encoding }} → content_encoding string or null
    tera.register_filter("ts_response_encoding", |v: &Value, _: &HashMap<String, Value>| {
        let encoding = v
            .get("responses")
            .and_then(Value::as_array)
            .and_then(|rs| {
                rs.iter()
                    .find(|r| r.get("status").and_then(Value::as_str).is_some_and(|s| s.starts_with('2')))
            })
            .and_then(|r| r.get("attributes"))
            .and_then(|a| a.get("content_encoding"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        Ok(encoding.map(Value::String).unwrap_or(Value::Null))
    });
    // {{ operation.params | ts_doc_params }} — filter params that have a description
    tera.register_filter("ts_doc_params", |v: &Value, _: &HashMap<String, Value>| {
        let doc_params: Vec<Value> = v
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|p| {
                        let desc = p
                            .get("attributes")
                            .and_then(|a| a.get("description"))
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|d| !d.is_empty())?;
                        let name = p
                            .get("identifier")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                            .or_else(|| p.get("name").and_then(Value::as_str).map(sanitize_identifier))
                            .unwrap_or_default();
                        Some(json!({ "name": name, "description": desc.replace("*/", "*\\/") }))
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(Value::Array(doc_params))
    });
}

// ── TypeRef → TypeScript type ──────────────────────────────────────────────────

/// The `models` argument of a filter: the prefix under which the calling
/// template sees the types of `models.ts` (empty inside `models.ts` itself).
fn models_prefix(args: &HashMap<String, Value>) -> &str {
    args.get("models").and_then(Value::as_str).unwrap_or("")
}

/// The method names of an operation view: the allocated ones, or the names
/// derived from the operation alone when the IR was not prepared for TypeScript.
fn operation_names(op: &Value) -> Value {
    let stored = |key: &str| arvalez_target_core::operation_name(op, key).map(str::to_owned);
    let method =
        stored("method").unwrap_or_else(|| sanitize_identifier(op["name"].as_str().unwrap_or("")));
    json!({
        "raw": stored("raw").unwrap_or_else(|| format!("_{method}Raw")),
        "paginator": stored("paginator").unwrap_or_else(|| format!("{method}Paginator")),
        "collect": stored("collect").unwrap_or_else(|| format!("{method}Collect")),
        "method": method,
    })
}

fn type_ref_to_ts_in(v: &Value, models: &str) -> String {
    match v.get("kind").and_then(Value::as_str) {
        Some("primitive") => match v["name"].as_str().unwrap_or("unknown") {
            "string" => "string",
            "integer" | "number" => "number",
            "boolean" => "boolean",
            "binary" => "Blob",
            "null" => "null",
            "never" => "never",
            "any" | "object" => return format!("{models}JsonValue"),
            _ => "unknown",
        }
        .into(),
        Some("named") => format!("{models}{}", sanitize_type_name(v["name"].as_str().unwrap_or(""))),
        Some("enum") => v["name"]
            .as_str()
            .filter(|name| !name.is_empty())
            .map(|name| format!("{models}{}", sanitize_type_name(name)))
            .unwrap_or_else(|| {
                v["values"]
                    .as_array()
                    .map(|values| {
                        values
                            .iter()
                            .map(render_enum_variant)
                            .collect::<Vec<_>>()
                            .join(" | ")
                    })
                    .unwrap_or_else(|| "unknown".into())
            }),
        Some("array") => format!("{}[]", type_ref_to_ts_in(&v["item"], models)),
        Some("tuple") => {
            let items = v
                .get("items")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .map(|ty| type_ref_to_ts_in(ty, models))
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            let rest = match v
                .get("rest")
                .and_then(|rest| rest.get("kind"))
                .and_then(Value::as_str)
            {
                Some("typed") if items.is_empty() => {
                    format!("...{}[]", ts_rest_item_type(&v["rest"]["item"], models))
                }
                Some("typed") => format!(
                    ", ...{}[]",
                    ts_rest_item_type(&v["rest"]["item"], models)
                ),
                Some("any") if items.is_empty() => "...unknown[]".into(),
                Some("any") => ", ...unknown[]".into(),
                _ => String::new(),
            };
            format!("[{items}{rest}]")
        }
        Some("map") => format!("Record<string, {}>", type_ref_to_ts_in(&v["value"], models)),
        Some("union") => v["variants"]
            .as_array()
            .map(|vs| vs.iter().map(|ty| type_ref_to_ts_in(ty, models)).collect::<Vec<_>>().join(" | "))
            .unwrap_or_else(|| "unknown".into()),
        _ => "unknown".into(),
    }
}

fn ts_rest_item_type(v: &Value, models: &str) -> String {
    let rendered = type_ref_to_ts_in(v, models);
    if v.get("kind").and_then(Value::as_str) == Some("union") {
        format!("({rendered})")
    } else {
        rendered
    }
}

fn collect_inline_enums(ir: &Value) -> Vec<Value> {
    let mut enumerations = std::collections::BTreeMap::<String, Value>::new();

    if let Some(models) = ir.get("models").and_then(Value::as_array) {
        for model in models {
            if let Some(fields) = model.get("fields").and_then(Value::as_array) {
                for field in fields {
                    if let Some(type_ref) = field.get("type_ref") {
                        collect_type_ref_enums(type_ref, &mut enumerations);
                    }
                }
            }
        }
    }

    collect_operation_type_ref_enums(ir, &mut enumerations);
    enumerations.into_values().collect()
}

fn collect_operation_inline_enums(ir: &Value) -> Vec<Value> {
    let mut enumerations = std::collections::BTreeMap::<String, Value>::new();
    collect_operation_type_ref_enums(ir, &mut enumerations);
    enumerations.into_values().collect()
}

fn collect_operation_type_ref_enums(
    ir: &Value,
    enumerations: &mut std::collections::BTreeMap<String, Value>,
) {
    if let Some(operations) = ir.get("operations").and_then(Value::as_array) {
        for operation in operations {
            if let Some(params) = operation.get("params").and_then(Value::as_array) {
                for param in params {
                    if let Some(type_ref) = param.get("type_ref") {
                        collect_type_ref_enums(type_ref, enumerations);
                    }
                }
            }
            if let Some(type_ref) = operation
                .get("request_body")
                .and_then(|body| body.get("type_ref"))
                .filter(|type_ref| !type_ref.is_null())
            {
                collect_type_ref_enums(type_ref, enumerations);
            }
            if let Some(responses) = operation.get("responses").and_then(Value::as_array) {
                for response in responses {
                    if let Some(type_ref) = response
                        .get("type_ref")
                        .filter(|type_ref| !type_ref.is_null())
                    {
                        collect_type_ref_enums(type_ref, enumerations);
                    }
                }
            }
        }
    }
}

fn collect_type_ref_enums(
    type_ref: &Value,
    enumerations: &mut std::collections::BTreeMap<String, Value>,
) {
    match type_ref.get("kind").and_then(Value::as_str) {
        Some("enum") => {
            let name = type_ref
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("");
            if !name.is_empty() {
                enumerations
                    .entry(name.to_owned())
                    .or_insert_with(|| type_ref.clone());
            }
        }
        Some("array") => {
            if let Some(item) = type_ref.get("item") {
                collect_type_ref_enums(item, enumerations);
            }
        }
        Some("tuple") => {
            if let Some(items) = type_ref.get("items").and_then(Value::as_array) {
                for item in items {
                    collect_type_ref_enums(item, enumerations);
                }
            }
            if let Some(item) = type_ref
                .get("rest")
                .filter(|rest| rest.get("kind").and_then(Value::as_str) == Some("typed"))
                .and_then(|rest| rest.get("item"))
            {
                collect_type_ref_enums(item, enumerations);
            }
        }
        Some("map") => {
            if let Some(value) = type_ref.get("value") {
                collect_type_ref_enums(value, enumerations);
            }
        }
        Some("union") => {
            if let Some(variants) = type_ref.get("variants").and_then(Value::as_array) {
                for variant in variants {
                    collect_type_ref_enums(variant, enumerations);
                }
            }
        }
        _ => {}
    }
}

// ── String / identifier helpers ────────────────────────────────────────────────

fn sanitize_type_name(name: &str) -> String {
    let out = to_pascal_case(name);
    if out.is_empty() { "GeneratedModel".into() } else { out }
}

fn sanitize_identifier(name: &str) -> String {
    let words = split_words(name);
    let mut candidate = if words.is_empty() {
        "value".into()
    } else {
        let mut iter = words.into_iter();
        let mut result = iter.next().unwrap_or_else(|| "value".into());
        for part in iter {
            let mut chars = part.chars();
            if let Some(first) = chars.next() {
                result.extend(first.to_uppercase());
                result.push_str(chars.as_str());
            }
        }
        result
    };
    // TypeScript identifiers cannot start with a digit.
    if candidate.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        candidate.insert(0, '_');
    }
    if is_ts_keyword(&candidate) {
        candidate.push('_');
    }
    candidate
}

fn tag_property_name(name: &str) -> String {
    let property = split_words(name).join("_");
    if property.is_empty() {
        "default".into()
    } else if is_ts_keyword(&property) {
        format!("{property}_")
    } else {
        property
    }
}

fn render_path_template(path: &str) -> String {
    let mut result = String::from("`");
    let mut chars = path.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '{' => {
                let mut name = String::new();
                for nc in chars.by_ref() {
                    if nc == '}' { break; }
                    name.push(nc);
                }
                result.push_str("${");
                result.push_str(&name);
                result.push('}');
            }
            '`' => result.push_str("\\`"),
            _ => result.push(ch),
        }
    }
    result.push('`');
    result
}

fn render_enum_variant(value: &Value) -> String {
    match value {
        Value::String(s) => format!("{s:?}"),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::Null => "null".into(),
        _ => "unknown".into(),
    }
}

fn is_valid_ts_identifier(value: &str) -> bool {
    let mut chars = value.chars();
    match chars.next() {
        Some(c) if c == '_' || c == '$' || c.is_ascii_alphabetic() => {}
        _ => return false,
    }
    chars.all(|c| c == '_' || c == '$' || c.is_ascii_alphanumeric())
}

fn is_ts_keyword(value: &str) -> bool {
    matches!(
        value,
        "break" | "case" | "catch" | "class" | "const" | "continue" | "debugger" | "default"
        | "delete" | "do" | "else" | "enum" | "export" | "extends" | "false" | "finally"
        | "for" | "function" | "if" | "import" | "in" | "instanceof" | "new" | "null"
        | "return" | "super" | "switch" | "this" | "throw" | "true" | "try" | "typeof"
        | "var" | "void" | "while" | "with" | "yield"
    )
}

// ── Operation helpers ──────────────────────────────────────────────────────────

fn op_params(op: &Value) -> &[Value] {
    op.get("params").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[])
}

fn build_args_sig(op: &Value) -> String {
    let params = op["params_identifier"].as_str().unwrap_or("params");
    let options = op["request_options_identifier"].as_str().unwrap_or("requestOptions");
    let ty = op["params_type"].as_str().unwrap_or("never");
    let default = if op["has_required_inputs"] == true { "" } else { " = {}" };
    format!("{params}: {ty}{default}, {options}?: RequestOptions")
}

fn build_fwd_args(op: &Value) -> String {
    format!("{}, {}", op["params_identifier"].as_str().unwrap_or("params"),
        op["request_options_identifier"].as_str().unwrap_or("requestOptions"))
}

fn build_return_type(op: &Value, models: &str) -> String {
    op.get("responses")
        .and_then(Value::as_array)
        .and_then(|rs| {
            rs.iter()
                .find(|r| r.get("status").and_then(Value::as_str).is_some_and(|s| s.starts_with('2')))
        })
        .and_then(|r| r.get("type_ref"))
        .map(|tr| type_ref_to_ts_in(tr, models))
        .unwrap_or_else(|| "void".into())
}

// ── Target wiring ──────────────────────────────────────────────────────────────

arvalez_target_core::declare_target! {
    config:    TargetConfig,
    templates: TEMPLATES,
    filters:   register_filters,
    model_target: arvalez_target_core::ModelTarget::TypeScript,
    model_identifier: sanitize_type_name,
    names: names,
}

#[cfg(test)]
mod tests;
