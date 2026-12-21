use serde_json::Value;
use std::collections::HashMap;
use tera::Tera;

pub fn register_filters(tera: &mut Tera) {
    tera.register_filter("go_string", |v: &Value, _: &HashMap<String, Value>| {
        serde_json::to_string(v)
            .map(Value::String)
            .map_err(tera::Error::json)
    });
    tera.register_filter(
        "go_validate_pagination",
        |ir: &Value, _: &HashMap<String, Value>| {
            // Helper names are allocated with the operation names, so they
            // cannot collide; this only tells templates whether any exist.
            Ok(Value::Bool(ir["operations"].as_array().into_iter().flatten().any(
                |op| !op["attributes"][arvalez_target_core::PAGINATION].is_null(),
            )))
        },
    );
}
