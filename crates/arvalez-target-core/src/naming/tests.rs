use arvalez_ir::{CoreIr, Field, Model, ModelKind, Operation, Response, TypeRef};
use serde_json::{Value, json};

use super::*;

fn pascal(name: &str) -> String {
    crate::to_pascal_case(name)
}

fn snake(name: &str) -> String {
    crate::to_snake_identifier(name)
}

const TYPES: TypeRules = TypeRules {
    identifier: pascal,
    on_reserved: Suffix::Word("Model"),
    on_duplicate: Suffix::Number,
};

fn object(name: &str, fields: &[(&str, TypeRef)]) -> Model {
    Model {
        fields: fields
            .iter()
            .map(|(name, ty)| Field::new(*name, ty.clone()))
            .collect(),
        ..Model::new(format!("model.{name}"), name)
    }
}

fn operation(name: &str) -> Operation {
    Operation {
        id: format!("operation.{name}"),
        name: name.into(),
        path: "/".into(),
        ..Default::default()
    }
}

#[test]
fn suffixes_follow_their_sequence() {
    let mut scope = Scope::new(["close"]);
    assert_eq!(scope.claim("close", Suffix::Underscore), "close_");
    assert_eq!(scope.claim("close", Suffix::Underscore), "close_2");
    assert_eq!(scope.claim("open", Suffix::Number), "open");
    assert_eq!(scope.claim("open", Suffix::Number), "open2");
    assert_eq!(scope.claim("open", Suffix::SnakeNumber), "open_2");
    assert_eq!(scope.claim("open", Suffix::KebabNumber), "open-2");
    assert_eq!(scope.claim("close", Suffix::Word("Model")), "closeModel");
    assert_eq!(scope.claim("close", Suffix::Word("Model")), "closeModel2");
    assert!(!scope.take("close") && !scope.take("open") && scope.take("other"));
}

#[test]
fn claimed_names_survive_the_sanitizer() {
    // `Type_2` would be emitted as `Type2`, so that is the name handed out.
    let keyword = |name: &str| {
        let name = pascal(name);
        if name == "Type" { "Type_".into() } else { name }
    };
    let mut scope = Scope::new(["Type_"]);
    assert_eq!(scope.claim_normalized("Type_", Suffix::Number, keyword), "Type2");
    assert_eq!(scope.claim_normalized("Type_", Suffix::Number, keyword), "Type3");
}

#[test]
fn models_yield_to_the_runtime_and_keep_exact_names() {
    let mut ir = CoreIr {
        models: vec![
            object("Client", &[("self", TypeRef::named("Client"))]),
            object("user_profile", &[("client", TypeRef::array(TypeRef::named("Client")))]),
            object("UserProfile", &[("other", TypeRef::named("user_profile"))]),
            object("Widget", &[]),
        ],
        operations: vec![Operation {
            responses: vec![Response {
                status: "200".into(),
                media_type: Some("application/json".into()),
                type_ref: Some(TypeRef::map(TypeRef::named("Client"))),
                attributes: Default::default(),
            }],
            ..operation("get")
        }],
        ..Default::default()
    };
    let mut scope = Scope::new(["Client"]);
    let mut report = Vec::new();
    rename_models(&mut ir, &TYPES, &mut scope, &mut report).unwrap();

    let names: Vec<_> = ir.models.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names, ["ClientModel", "UserProfile2", "UserProfile", "Widget"]);
    assert_eq!(original_model_name(&ir.models[0]), "Client");
    assert_eq!(original_model_name(&ir.models[3]), "Widget");
    assert_eq!(ir.models[0].fields[0].type_ref, TypeRef::named("ClientModel"));
    assert_eq!(
        ir.models[1].fields[0].type_ref,
        TypeRef::array(TypeRef::named("ClientModel"))
    );
    assert_eq!(ir.models[2].fields[0].type_ref, TypeRef::named("UserProfile2"));
    assert_eq!(
        ir.operations[0].responses[0].type_ref,
        Some(TypeRef::map(TypeRef::named("ClientModel")))
    );
    assert_eq!(
        report
            .iter()
            .map(|r| (r.subject.as_str(), r.identifier.as_str(), r.reserved))
            .collect::<Vec<_>>(),
        [("Client", "ClientModel", true), ("user_profile", "UserProfile2", false)]
    );
    assert_eq!(
        report[0].to_string(),
        "model Client is emitted as ClientModel: Client is used by the generated code"
    );
    assert!(scope.names().any(|name| name == "Widget"));
}

#[test]
fn healthy_models_are_left_untouched() {
    let mut ir = CoreIr {
        models: vec![object("user_profile", &[]), object("Widget", &[])],
        ..Default::default()
    };
    let before = ir.clone();
    let mut report = Vec::new();
    rename_models(&mut ir, &TYPES, &mut Scope::new(["Client"]), &mut report).unwrap();
    assert_eq!(ir, before);
    assert!(report.is_empty());
}

#[test]
fn renames_reach_alias_and_pagination_attributes() {
    let mut alias = object("Alias", &[]);
    alias
        .attributes
        .insert("alias_type_ref".into(), json!({"kind": "named", "name": "Client"}));
    let mut paged = operation("list");
    paged.attributes.insert(
        crate::PAGINATION.into(),
        json!({"item_type": {"kind": "named", "name": "Client"}, "start": 1}),
    );
    let mut ir = CoreIr {
        models: vec![object("Client", &[]), alias],
        operations: vec![paged],
        ..Default::default()
    };
    rename_models(&mut ir, &TYPES, &mut Scope::new(["Client"]), &mut Vec::new()).unwrap();
    assert_eq!(ir.models[1].attributes["alias_type_ref"]["name"], "ClientModel");
    let pagination = &ir.operations[0].attributes[crate::PAGINATION];
    assert_eq!(pagination["item_type"]["name"], "ClientModel");
    assert_eq!(pagination["start"], 1);
}

#[test]
fn inline_enums_yield_to_models() {
    let status = |name: &str| TypeRef::enumeration(name, TypeRef::primitive("string"), vec![json!("a")]);
    let mut ir = CoreIr {
        models: vec![object(
            "Status",
            &[("one", status("status")), ("two", TypeRef::array(status("Other")))],
        )],
        ..Default::default()
    };
    let mut scope = Scope::default();
    let mut report = Vec::new();
    rename_models(&mut ir, &TYPES, &mut scope, &mut report).unwrap();
    rename_inline_enums(&mut ir, &TYPES, &mut scope, &mut report).unwrap();
    assert_eq!(ir.models[0].fields[0].type_ref, status("Status2"));
    assert_eq!(ir.models[0].fields[1].type_ref, TypeRef::array(status("Other")));
    assert_eq!(report.len(), 1);
    assert_eq!(report[0].kind, RenameKind::Enum);
}

const MEMBERS: MemberRules = MemberRules {
    identifier: snake,
    helpers: &[
        Helper { key: "raw", derive: |name| format!("_{name}_raw"), paginated_only: false },
        Helper { key: "collect", derive: |name| format!("{name}_collect"), paginated_only: true },
    ],
    on_reserved: Suffix::Underscore,
    on_duplicate: Suffix::SnakeNumber,
};

fn names(operation: &Operation) -> Value {
    operation.attributes[NAMES].clone()
}

#[test]
fn operations_keep_public_names_before_helpers() {
    let mut paged = operation("list");
    paged.attributes.insert(crate::PAGINATION.into(), json!({}));
    let mut operations = vec![
        operation("close"),
        operation("getThing"),
        operation("get_thing"),
        paged,
        operation("list_collect"),
    ];
    let members: Vec<usize> = (0..operations.len()).collect();
    let mut scope = Scope::new(["close"]);
    let mut report = Vec::new();
    claim_operations(&mut operations, &members, &mut scope, &MEMBERS, &mut report);
    claim_operation_helpers(&mut operations, &members, &mut scope, &MEMBERS, &mut report);

    // The runtime keeps `close`; the untouched helper name stays natural.
    assert_eq!(names(&operations[0]), json!({"method": "close_", "raw": "_close_raw"}));
    // The exact spelling keeps the name, and helpers follow the renamed method.
    assert_eq!(names(&operations[2]), json!({"method": "get_thing", "raw": "_get_thing_raw"}));
    assert_eq!(names(&operations[1]), json!({"method": "get_thing_2", "raw": "_get_thing_2_raw"}));
    // A public operation name wins over another operation's helper.
    assert_eq!(names(&operations[4])["method"], "list_collect");
    assert_eq!(
        names(&operations[3]),
        json!({"method": "list", "raw": "_list_raw", "collect": "list_collect_2"})
    );
    let kinds: Vec<_> = report.iter().map(|r| (r.kind, r.identifier.as_str())).collect();
    assert_eq!(
        kinds,
        [
            (RenameKind::Operation, "close_"),
            (RenameKind::Operation, "get_thing_2"),
            (RenameKind::OperationHelper, "list_collect_2"),
        ]
    );
}

#[test]
fn fields_keep_exact_names_then_declaration_order() {
    let string = TypeRef::primitive("string");
    let mut model = object(
        "Thing",
        &[
            ("userId", string.clone()),
            ("user_id", string.clone()),
            ("UserId", string.clone()),
            ("list", string.clone()),
            ("name", string),
        ],
    );
    let rules = FieldRules {
        identifier: snake,
        on_reserved: Suffix::Underscore,
        on_duplicate: Suffix::SnakeNumber,
    };
    let mut report = Vec::new();
    name_fields(&mut model, &rules, &mut Scope::new(["list"]), &mut report);
    let identifiers: Vec<String> = model
        .fields
        .iter()
        .map(|field| field_identifier(&serde_json::to_value(field).unwrap(), snake))
        .collect();
    assert_eq!(identifiers, ["user_id_2", "user_id", "user_id_3", "list_", "name"]);
    assert!(!model.fields[4].attributes.contains_key(IDENTIFIER));
    // Exact spellings are settled first, also when they have to change.
    let subjects: Vec<_> = report.iter().map(|r| (r.subject.as_str(), r.reserved)).collect();
    assert_eq!(subjects, [("Thing.list", true), ("Thing.userId", false), ("Thing.UserId", false)]);
}

#[test]
fn enum_members_are_distinct_identifiers() {
    let values = [json!("<"), json!(">"), json!("asc"), json!("ASC"), json!("1"), json!(1), json!(-1), json!(1.5), json!(true)];
    assert_eq!(
        enum_member_names(&values),
        ["VALUE", "VALUE_2", "ASC", "ASC_2", "_1", "VALUE_1", "VALUE_NEG_1", "VALUE_1_5", "TRUE"]
    );
    let model = Model {
        kind: ModelKind::Enum { base: TypeRef::primitive("string"), values: values[..2].to_vec() },
        ..Model::new("model.Comparator", "Comparator")
    };
    let mut report = Vec::new();
    report_enum_members(&model, &mut report);
    assert_eq!(report.len(), 1);
    assert_eq!(report[0].subject, "Comparator.\">\"");
    assert_eq!(report[0].identifier, "VALUE_2");
}
