//! Minimal single-file Go SDK generator.
//!
//! The only Rust logic here is Go-specific type conversion, identifier
//! sanitisation, and operation helpers exposed as Tera filters.  All
//! code-structure decisions live in the Tera templates.
//! [`declare_target!`] wires the static parts together.

mod names;
mod sanitize;
mod pagination;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashMap, HashSet};

use arvalez_target_core::{operation_with_locals, CommonConfig};
pub use arvalez_target_core::GeneratedFile;
use arvalez_ir::CoreIr;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tera::Tera;

pub use names::{Names, names, resolve_model_names};
use sanitize::{sanitize_exported_identifier, sanitize_identifier, sanitize_package_name};

// ── Config ────────────────────────────────────────────────────────────────────

/// Configuration for the Go SDK generator.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TargetConfig {
    /// Go module path, e.g. `"github.com/acme/client"`.
    #[serde(default = "default_module_path")]
    pub module_path: String,
    /// When `true`, operations are grouped by their primary tag into service structs.
    #[serde(default)]
    pub group_by_tag: bool,
}

impl Default for TargetConfig {
    fn default() -> Self {
        Self { module_path: default_module_path(), group_by_tag: false }
    }
}

fn default_module_path() -> String {
    "github.com/arvalez/client".into()
}

// ── Templates ─────────────────────────────────────────────────────────────────

pub const TEMPLATES: &[(&str, &str)] = &[
    ("root/pagination.go.tera", include_str!("../templates/root/pagination.go.tera")),
    ("partials/paginator.go.tera", include_str!("../templates/partials/paginator.go.tera")),
    ("root/go.mod.tera",                         include_str!("../templates/root/go.mod.tera")),
    ("root/README.md.tera",                      include_str!("../templates/root/README.md.tera")),
    ("root/params.go.tera",                      include_str!("../templates/root/params.go.tera")),
    ("root/models.go.tera",                      include_str!("../templates/root/models.go.tera")),
    ("root/client.go.tera",                      include_str!("../templates/root/client.go.tera")),
    ("root/utils.go.tera",                       include_str!("../templates/root/utils.go.tera")),
    ("partials/input_setters.go.tera",           include_str!("../templates/partials/input_setters.go.tera")),
    ("partials/model_struct.go.tera",            include_str!("../templates/partials/model_struct.go.tera")),
    ("partials/service.go.tera",                 include_str!("../templates/partials/service.go.tera")),
    ("partials/client_method.go.tera",           include_str!("../templates/partials/client_method.go.tera")),
    ("partials/array_parameter.go.tera",         include_str!("../templates/partials/array_parameter.go.tera")),
];

// ── Tera filters ──────────────────────────────────────────────────────────────

pub fn register_filters(tera: &mut Tera) {
    pagination::register_filters(tera);
    tera.register_filter("go_input_types", |v: &Value, _: &HashMap<String, Value>| {
        Ok(arvalez_target_core::operation_input_type_names(v, sanitize_exported_identifier, names::RESERVED_TYPES))
    });
    tera.register_filter("go_operation", |v: &Value, args: &HashMap<String, Value>| {
        let mut operation = operation_with_locals(v, &[
            ("params_identifier", "params"),
            ("options_identifier", "opts"),
            ("ctx_identifier", "ctx"),
            ("client_identifier", "client"),
            ("path_identifier", "path"),
            ("query_identifier", "query"),
            ("headers_identifier", "headers"),
            ("cookies_identifier", "cookies"),
            ("body_reader_identifier", "bodyReader"),
            ("content_type_identifier", "contentType"),
            ("request_identifier", "request"),
            ("cookie_identifier", "cookie"),
            ("err_identifier", "err"),
            ("response_identifier", "response"),
            ("result_identifier", "result"),
            ("zero_identifier", "zero"),
            ("body_identifier", "body"),
            ("request_options_identifier", "requestOptions"),
            ("array_item_identifier", "item"),
            ("array_values_identifier", "values"),
        ], sanitize_identifier);
        // Go uses Sprintf slots; retain wire names to validate and order them.
        operation["path"] = v["path"].clone();
        let names = args.get("types").ok_or_else(|| tera::Error::msg("go_operation requires types=ir | go_input_types"))?;
        operation["params_type"] = names[v["id"].as_str().unwrap_or("")].clone();
        operation["names"] = operation_names(v);
        add_operation_inputs(&mut operation);
        Ok(operation)
    });
    tera.register_filter("go_path_params", |v: &Value, _: &HashMap<String, Value>| {
        arvalez_target_core::path_parameters(v)
    });
    tera.register_filter("go_array_encoding", |v: &Value, _: &HashMap<String, Value>| {
        let mut encoding = arvalez_target_core::array_parameter_encoding(v)?;
        encoding["string_items"] = Value::Bool(go_type_from_value(&v["type_ref"]["item"]) == "string");
        Ok(encoding)
    });
    tera.register_filter("go_model_inputs", |v: &Value, _: &HashMap<String, Value>| {
        let mut fields = v["fields"].as_array().cloned().unwrap_or_default();
        for field in &mut fields {
            field["field_name"] = Value::String(field_name(field));
            let ty = go_type_from_value(&field["type_ref"]);
            let field_ty = go_field_type(field);
            field["native_nullable"] = Value::Bool(field["nullable"] == true && field["attributes"][arvalez_target_core::ALWAYS_PRESENT] == true);
            field["set_type"] = Value::String(ty.clone());
            field["type"] = Value::String(field_ty.clone());
            field["pointer"] = Value::Bool(field_ty == format!("*{ty}"));
        }
        allocate_setter_names(&mut fields);
        Ok(Value::Array(fields))
    });
    // {{ field | go_field_name }} → the struct field name, unique within its model
    tera.register_filter("go_field_name", |v: &Value, _: &HashMap<String, Value>| {
        Ok(Value::String(field_name(v)))
    });
    // {{ "get_widget" | go_exported }} → "GetWidget"
    tera.register_filter("go_exported", |v: &Value, _: &HashMap<String, Value>| {
        Ok(Value::String(sanitize_exported_identifier(v.as_str().unwrap_or(""))))
    });
    // {{ "widget_id" | go_id }} → "widgetId"
    tera.register_filter("go_id", |v: &Value, _: &HashMap<String, Value>| {
        Ok(Value::String(sanitize_identifier(v.as_str().unwrap_or(""))))
    });
    // {{ "github.com/acme/client" | go_pkg }} → "client"
    tera.register_filter("go_pkg", |v: &Value, _: &HashMap<String, Value>| {
        let module = v.as_str().unwrap_or("");
        let segment = module.rsplit('/').next().unwrap_or(module);
        Ok(Value::String(sanitize_package_name(segment)))
    });
    // {{ type_ref | go_type }} → Go type string
    tera.register_filter("go_type", |v: &Value, _: &HashMap<String, Value>| {
        Ok(Value::String(go_type_from_value(v)))
    });
    // {{ field | go_field_type }} → Go field type handling optional/nullable → pointer
    tera.register_filter("go_field_type", |v: &Value, _: &HashMap<String, Value>| {
        Ok(Value::String(go_field_type(v)))
    });
    // {{ field | go_json_tag }} → `json:"name"` or `json:"name,omitempty"`
    tera.register_filter("go_json_tag", |v: &Value, _: &HashMap<String, Value>| {
        let name = v.get("name").and_then(Value::as_str).unwrap_or("");
        let optional = v.get("optional").and_then(Value::as_bool).unwrap_or(false);
        let tag = if optional { format!("`json:\"{name},omitempty\"`") } else { format!("`json:\"{name}\"`") };
        Ok(Value::String(tag))
    });
    // {{ param | go_param_type }} → Go arg type for a parameter (pointer if optional)
    tera.register_filter("go_param_type", |v: &Value, _: &HashMap<String, Value>| {
        let required = v.get("required").and_then(Value::as_bool).unwrap_or(false);
        let type_ref = v.get("type_ref").cloned().unwrap_or(Value::Null);
        let t = if required { go_required_type_from_value(&type_ref) } else { go_optional_type_from_value(&type_ref) };
        Ok(Value::String(t))
    });
    // {{ request_body | go_body_type }} → Go body arg type
    tera.register_filter("go_body_type", |v: &Value, _: &HashMap<String, Value>| {
        let required = v.get("required").and_then(Value::as_bool).unwrap_or(false);
        Ok(Value::String(go_body_type_from_value(v, required)))
    });
    // {{ operation | go_return_shape }} → {has_result, signature, result_go_type, decode_go_type, returns_nil_on_error, returns_pointer, content_encoding}
    tera.register_filter("go_return_shape", |v: &Value, _: &HashMap<String, Value>| {
        Ok(build_return_shape(v))
    });
    // {{ operation | go_args_sig }} → Go function argument list string
    tera.register_filter("go_args_sig", |v: &Value, _: &HashMap<String, Value>| {
        Ok(Value::String(build_args_sig(v)))
    });
    // {{ operation | go_forward_args }} → Go forwarding argument list string
    tera.register_filter("go_forward_args", |v: &Value, _: &HashMap<String, Value>| {
        Ok(Value::String(build_forward_args(v)))
    });
    // {{ operation | go_body_view }} → {required, kind, content_encoding} or null
    tera.register_filter("go_body_view", |v: &Value, _: &HashMap<String, Value>| {
        Ok(build_body_view(v))
    });
    // {{ "get" | go_method }} → "http.MethodGet"
    tera.register_filter("go_method", |v: &Value, _: &HashMap<String, Value>| {
        let raw = v.as_str().unwrap_or("");
        let constant = match raw.to_uppercase().as_str() {
            "GET"    => "http.MethodGet".into(),
            "POST"   => "http.MethodPost".into(),
            "PUT"    => "http.MethodPut".into(),
            "PATCH"  => "http.MethodPatch".into(),
            "DELETE" => "http.MethodDelete".into(),
            other    => format!("http.Method{}", capitalize(other)),
        };
        Ok(Value::String(constant))
    });
    // {{ "/users/{userId}" | go_path_format }} → "/users/%s"
    tera.register_filter("go_path_format", |v: &Value, _: &HashMap<String, Value>| {
        Ok(Value::String(build_path_format(v.as_str().unwrap_or(""))))
    });
    // {{ operations | go_tag_groups }} → [{tag, field_name, struct_name, operations}]
    tera.register_filter("go_tag_groups", |v: &Value, _: &HashMap<String, Value>| {
        Ok(build_tag_groups(v))
    });
    // {{ operation | go_primary_tag }} → primary tag string or ""
    tera.register_filter("go_primary_tag", |v: &Value, _: &HashMap<String, Value>| {
        let tag = v.get("attributes")
            .and_then(|a| a.get("tags"))
            .and_then(Value::as_array)
            .and_then(|tags| tags.first())
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("");
        Ok(Value::String(tag.into()))
    });
    // {{ "text\nwith newlines" | go_comment }} → "text  with newlines"
    tera.register_filter("go_comment", |v: &Value, _: &HashMap<String, Value>| {
        Ok(Value::String(v.as_str().unwrap_or("").replace('\n', " ").replace('\r', " ")))
    });
}

// ── Type helpers ──────────────────────────────────────────────────────────────

/// The exported identifier used by the standard Go SDK templates.
pub fn model_identifier(name: &str) -> String {
    sanitize_exported_identifier(name)
}

/// The standard SDK value type, optionally qualifying references to SDK models.
pub fn model_value_type(type_ref: &arvalez_ir::TypeRef, package: &str) -> String {
    let prefix = if package.is_empty() { String::new() } else { format!("{package}.") };
    go_type_with_prefix(&serde_json::to_value(type_ref).expect("serializable type"), &prefix)
}

/// The struct field name the standard Go SDK templates emit for a model field.
pub fn model_field_identifier(field: &arvalez_ir::Field) -> String {
    field_name(&serde_json::to_value(field).expect("serializable field"))
}

fn field_name(field: &Value) -> String {
    arvalez_target_core::field_identifier(field, sanitize_exported_identifier)
}

/// The method names of an operation view: the allocated ones, or the names
/// derived from the operation alone when the IR was not prepared for Go.
fn operation_names(op: &Value) -> Value {
    let stored = |key: &str| arvalez_target_core::operation_name(op, key).map(str::to_owned);
    let method = stored("method")
        .unwrap_or_else(|| sanitize_exported_identifier(op["name"].as_str().unwrap_or("")));
    json!({
        "raw": stored("raw").unwrap_or_else(|| format!("{method}Raw")),
        "execute": stored("execute").unwrap_or_else(|| format!("execute{method}")),
        "paginator": stored("paginator").unwrap_or_else(|| format!("{method}Paginator")),
        "collect": stored("collect").unwrap_or_else(|| format!("{method}Collect")),
        "method": method,
    })
}

/// Whether the generated SDK field wraps its underlying value in a pointer.
pub fn model_field_is_pointer(field: &arvalez_ir::Field) -> bool {
    let value = serde_json::to_value(field).expect("serializable field");
    go_field_type(&value) == format!("*{}", go_type_from_value(&value["type_ref"]))
}

fn go_type_from_value(v: &Value) -> String {
    go_type_with_prefix(v, "")
}

fn go_type_with_prefix(v: &Value, prefix: &str) -> String {
    match v.get("kind").and_then(Value::as_str) {
        Some("primitive") => match v["name"].as_str().unwrap_or("") {
            "string"  => "string",
            "integer" => "int64",
            "number"  => "float64",
            "boolean" => "bool",
            "binary"  => "[]byte",
            _         => "any",
        }.into(),
        Some("named") => format!("{prefix}{}", sanitize_exported_identifier(v["name"].as_str().unwrap_or(""))),
        Some("enum")  => go_type_with_prefix(&v["base"], prefix),
        Some("array") => format!("[]{}", go_type_with_prefix(&v["item"], prefix)),
        // Go has no heterogeneous tuple type; keep the JSON array shape.
        Some("tuple") => {
            if v
                .get("rest")
                .and_then(|rest| rest.get("kind"))
                .and_then(Value::as_str)
                == Some("forbidden")
            {
                format!(
                    "[{}]any",
                    v.get("items")
                        .and_then(Value::as_array)
                        .map_or(0, Vec::len)
                )
            } else {
                "[]any".into()
            }
        }
        Some("map")   => format!("map[string]{}", go_type_with_prefix(&v["value"], prefix)),
        _             => "any".into(),
    }
}

fn go_field_type(field: &Value) -> String {
    let ty = go_type_from_value(&field["type_ref"]);
    if field["attributes"][arvalez_target_core::RECURSIVE_POINTER] == true {
        return format!("*{ty}");
    }
    if field["attributes"][arvalez_target_core::ALWAYS_PRESENT] == true && field["nullable"] == true {
        return if ty.starts_with("[]") || ty.starts_with("map[") || ty == "any" { ty } else { format!("*{ty}") };
    }
    go_field_type_from_value(&field["type_ref"], field["optional"] == true, field["nullable"] == true)
}

fn go_field_type_from_value(type_ref: &Value, optional: bool, nullable: bool) -> String {
    if nullable {
        let nullable_type = format!("Nullable[{}]", go_type_from_value(type_ref));
        return if optional { format!("*{nullable_type}") } else { nullable_type };
    }
    if optional {
        match type_ref.get("kind").and_then(Value::as_str) {
            Some("primitive") => match type_ref["name"].as_str().unwrap_or("") {
                "string"  => return "*string".into(),
                "integer" => return "*int64".into(),
                "number"  => return "*float64".into(),
                "boolean" => return "*bool".into(),
                _ => {}
            },
            Some("named") => return format!("*{}", go_type_from_value(type_ref)),
            Some("enum") => return go_optional_type_from_value(&type_ref["base"]),
            _ => {}
        }
    }
    go_type_from_value(type_ref)
}

fn go_required_type_from_value(type_ref: &Value) -> String {
    go_type_from_value(type_ref)
}

fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        None    => String::new(),
        Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
    }
}

fn go_optional_type_from_value(type_ref: &Value) -> String {
    match type_ref.get("kind").and_then(Value::as_str) {
        Some("primitive") => match type_ref["name"].as_str().unwrap_or("") {
            "string"  => "*string".into(),
            "integer" => "*int64".into(),
            "number"  => "*float64".into(),
            "boolean" => "*bool".into(),
            _         => go_type_from_value(type_ref),
        },
        Some("named") => format!("*{}", go_type_from_value(type_ref)),
        Some("enum") => go_optional_type_from_value(&type_ref["base"]),
        _             => go_type_from_value(type_ref),
    }
}

fn go_body_type_from_value(body: &Value, required: bool) -> String {
    let type_ref = body.get("type_ref").filter(|v| !v.is_null());
    match type_ref {
        Some(v) if v.get("kind").and_then(Value::as_str) == Some("named") => {
            let name = sanitize_exported_identifier(v["name"].as_str().unwrap_or(""));
            if required { name } else { format!("*{name}") }
        }
        Some(v) => {
            if required { go_required_type_from_value(v) } else { go_optional_type_from_value(v) }
        }
        None => "io.Reader".into(),
    }
}

// ── Operation helpers ─────────────────────────────────────────────────────────

fn build_path_format(path: &str) -> String {
    let mut result = String::new();
    let mut chars = path.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '{' => {
                while chars.peek().is_some_and(|&c| c != '}') { chars.next(); }
                chars.next(); // consume '}'
                result.push_str("%s");
            }
            '%' => result.push_str("%%"),
            _   => result.push(ch),
        }
    }
    result
}

fn build_args_sig(op: &Value) -> String {
    format!("{} context.Context, {} *{}, {} ...RequestOption",
        op["ctx_identifier"].as_str().unwrap_or("ctx"),
        op["params_identifier"].as_str().unwrap_or("params"),
        op["params_type"].as_str().unwrap_or("UnknownParams"),
        op["options_identifier"].as_str().unwrap_or("opts"))
}

fn build_forward_args(op: &Value) -> String {
    format!("{}, {}, {}",
        op["ctx_identifier"].as_str().unwrap_or("ctx"),
        op["params_identifier"].as_str().unwrap_or("params"),
        op["request_options_identifier"].as_str().unwrap_or("requestOptions"))
}

fn allocate_name(base: String, used: &mut HashSet<String>) -> String {
    let mut name = base.clone();
    let mut suffix = 2;
    while !used.insert(name.clone()) {
        name = format!("{base}{suffix}");
        suffix += 1;
    }
    name
}

fn allocate_setter_names(fields: &mut [Value]) {
    let mut used: HashSet<String> = fields.iter().filter_map(|f| f["field_name"].as_str().map(str::to_owned)).collect();
    // Model methods and JSON hooks share the field/method namespace.
    used.extend(["MarshalJSON".into(), "UnmarshalJSON".into()]);
    for field in fields {
        if field["optional"] != true && field["nullable"] != true { continue; }
        let name = field["field_name"].as_str().unwrap_or("");
        let with = allocate_name(format!("With{name}"), &mut used);
        let without = allocate_name(format!("Without{name}"), &mut used);
        let null = allocate_name(format!("With{name}Null"), &mut used);
        field["with_method"] = Value::String(with);
        field["without_method"] = Value::String(without);
        field["null_method"] = Value::String(null);
    }
}

fn add_operation_inputs(op: &mut Value) {
    let params_name = op["params_identifier"].as_str().unwrap_or("params").to_owned();
    let mut used = HashSet::new();
    let mut fields = Vec::new();
    if let Some(params) = op["params"].as_array_mut() {
        for param in params {
            let name = allocate_name(sanitize_exported_identifier(param["name"].as_str().unwrap_or("")), &mut used);
            let ty = go_required_type_from_value(&param["type_ref"]);
            let optional = param["required"] != true;
            // Arrays already distinguish nil from empty; other optional
            // parameter values use a pointer, matching the wire templates.
            let pointer = optional && param["type_ref"]["kind"] != "array";
            fields.push(json!({"field_name": name, "type": if pointer { format!("*{ty}") } else { ty.clone() },
                "set_type": ty, "optional": optional, "nullable": false, "pointer": pointer,
                "attributes": param["attributes"]}));
            param["identifier"] = Value::String(format!("{params_name}.{name}"));
        }
    }
    if let Some(body) = op.get("request_body").filter(|b| !b.is_null()) {
        let name = allocate_name("Body".into(), &mut used);
        let ty = go_body_type_from_value(body, true);
        let optional = body["required"] != true;
        let is_stream = ty == "io.Reader";
        // A pointer to the entire JSON payload also preserves an explicitly
        // supplied nil map/slice/interface (JSON null) versus no body.
        let pointer = optional && !is_stream;
        fields.push(json!({"field_name": name, "type": if pointer { format!("*{ty}") } else { ty.clone() },
            "set_type": ty, "optional": optional, "nullable": false, "pointer": pointer,
            "attributes": body["attributes"]}));
        op["body_identifier"] = Value::String(format!("{params_name}.{name}"));
    }
    allocate_setter_names(&mut fields);
    op["has_required_inputs"] = Value::Bool(fields.iter().any(|f| f["optional"] != true));
    op["input_fields"] = Value::Array(fields);
}

fn build_return_shape(op: &Value) -> Value {
    let success = op.get("responses")
        .and_then(Value::as_array)
        .and_then(|rs| rs.iter().find(|r| r.get("status").and_then(Value::as_str).is_some_and(|s| s.starts_with('2'))));
    let content_encoding = success
        .and_then(|r| r.get("attributes"))
        .and_then(|a| a.get("content_encoding"))
        .cloned()
        .unwrap_or(Value::Null);
    let type_ref = success
        .and_then(|r| r.get("type_ref"))
        .filter(|v| !v.is_null())
        .cloned();
    match type_ref {
        Some(ref tr) => {
            let result_t = go_result_type_from_value(tr);
            let decode_t = go_decode_type_from_value(tr);
            json!({
                "has_result": true,
                "signature": format!("({result_t}, error)"),
                "result_go_type": result_t,
                "decode_go_type": decode_t,
                "returns_nil_on_error": returns_nil_from_value(tr),
                "returns_pointer": returns_pointer_from_value(tr),
                "content_encoding": content_encoding,
            })
        }
        None => json!({
            "has_result": false,
            "signature": "error",
            "result_go_type": "",
            "decode_go_type": "",
            "returns_nil_on_error": false,
            "returns_pointer": false,
            "content_encoding": content_encoding,
        }),
    }
}

fn go_result_type_from_value(tr: &Value) -> String {
    if returns_pointer_from_value(tr) { format!("*{}", go_decode_type_from_value(tr)) } else { go_decode_type_from_value(tr) }
}

fn go_decode_type_from_value(tr: &Value) -> String {
    match tr.get("kind").and_then(Value::as_str) {
        Some("named") => sanitize_exported_identifier(tr["name"].as_str().unwrap_or("")),
        _             => go_type_from_value(tr),
    }
}

fn returns_pointer_from_value(tr: &Value) -> bool {
    tr.get("kind").and_then(Value::as_str) == Some("named")
}

fn returns_nil_from_value(tr: &Value) -> bool {
    match tr.get("kind").and_then(Value::as_str) {
        Some("named") | Some("array") | Some("tuple") | Some("map") => true,
        Some("enum") => returns_nil_from_value(&tr["base"]),
        Some("primitive") => tr["name"].as_str() == Some("binary"),
        _ => false,
    }
}

fn build_body_view(op: &Value) -> Value {
    let body = match op.get("request_body").filter(|v| !v.is_null()) {
        Some(b) => b,
        None    => return Value::Null,
    };
    let required = body.get("required").and_then(Value::as_bool).unwrap_or(false);
    let media_type = body.get("media_type").and_then(Value::as_str).unwrap_or("");
    let kind = if media_type == "application/json" {
        "json"
    } else if media_type.starts_with("multipart/form-data") {
        "multipart"
    } else {
        "binary"
    };
    let content_encoding = body.get("attributes")
        .and_then(|a| a.get("content_encoding"))
        .cloned()
        .unwrap_or(Value::Null);
    json!({ "required": required, "kind": kind, "content_encoding": content_encoding })
}

fn build_tag_groups(ops: &Value) -> Value {
    let operations = match ops.as_array() {
        Some(ops) => ops,
        None      => return Value::Array(vec![]),
    };
    let mut groups: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for op in operations {
        if let Some(tag) = op.get("attributes")
            .and_then(|a| a.get("tags"))
            .and_then(Value::as_array)
            .and_then(|tags| tags.first())
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|t| !t.is_empty())
        {
            groups.entry(tag.to_owned()).or_default().push(op.clone());
        }
    }
    Value::Array(
        groups.into_iter().map(|(tag, ops)| {
            let group = &ops[0]["attributes"][arvalez_target_core::GROUP];
            let field_name = group["field_name"].as_str().map(str::to_owned)
                .unwrap_or_else(|| sanitize_exported_identifier(&tag));
            let struct_name = group["struct_name"].as_str().map(str::to_owned)
                .unwrap_or_else(|| format!("{field_name}Service"));
            json!({ "tag": tag, "field_name": field_name, "struct_name": struct_name, "operations": ops })
        }).collect(),
    )
}

// ── Public API ────────────────────────────────────────────────────────────────

/// Generate a Go client package from an IR snapshot.
///
/// Convenience alias for the [`generate`] function produced by [`declare_target!`].
pub fn generate_go_package(
    ir: &CoreIr,
    template_dir: Option<&std::path::Path>,
    common: &CommonConfig,
    config: &TargetConfig,
) -> Result<Vec<GeneratedFile>> {
    generate(ir, template_dir, common, config)
}

/// [`generate_go_package`] plus the names emitted under another identifier.
pub fn generate_go_package_with_renames(
    ir: &CoreIr,
    template_dir: Option<&std::path::Path>,
    common: &CommonConfig,
    config: &TargetConfig,
) -> Result<(Vec<GeneratedFile>, Vec<arvalez_target_core::Rename>)> {
    generate_with_renames(ir, template_dir, common, config)
}

pub use arvalez_target_core::write_files as write_go_package;

arvalez_target_core::declare_target! {
    config:    TargetConfig,
    templates: TEMPLATES,
    filters:   register_filters,
    model_target: arvalez_target_core::ModelTarget::Go,
    model_identifier: model_identifier,
    names: names,
}
