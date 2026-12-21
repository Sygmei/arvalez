use std::fs;

use arvalez_ir::{Attributes, CoreIr, Field, HttpMethod, Operation, Parameter, ParameterLocation, RequestBody, Response, TupleRest, TypeRef};
use arvalez_target_core::{CommonConfig, PackageConfig};
use serde_json::{Value, json};
use tempfile::tempdir;

use crate::{TargetConfig, generate};

fn common(package_name: &str) -> CommonConfig {
    CommonConfig {
        package: PackageConfig {
            name: package_name.to_owned(),
            version: "0.1.0".into(),
            description: None,
        },
        ..Default::default()
    }
}

#[test]
fn renders_tuple_types_with_typed_rest() {
    let mut ir = sample_ir();
    let widget = ir
        .models
        .iter_mut()
        .find(|model| model.name == "Widget")
        .expect("Widget model");
    widget.fields.push(Field::new(
        "tuple_value",
        TypeRef::tuple(
            vec![TypeRef::primitive("string"), TypeRef::primitive("integer")],
            TupleRest::Typed {
                item: Box::new(TypeRef::primitive("boolean")),
            },
        ),
    ));

    let files = generate(&ir, None, &common("@demo/client"), &TargetConfig::default())
        .expect("package should render");
    let models = files
        .iter()
        .find(|file| file.path.ends_with("models.ts"))
        .expect("models.ts");
    assert!(models
        .contents
        .contains("tuple_value: [string, number, ...boolean[]];"));
}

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
            request_body: Some(RequestBody {
                required: false,
                media_type: "application/json".into(),
                type_ref: Some(TypeRef::named("Widget")),
                attributes: Attributes::default(),
            }),
            responses: vec![Response {
                status: "200".into(),
                media_type: Some("application/json".into()),
                type_ref: Some(TypeRef::named("Widget")),
                attributes: Attributes::default(),
            }],
            attributes: Attributes::from([
                ("tags".into(), json!(["widgets"])),
                ("deprecated".into(), json!(true)),
            ]),
            source: None,
        }],
        ..Default::default()
    }
}

#[test]
fn renders_basic_typescript_package() {
    let files = generate(&sample_ir(), None, &common("@demo/client"), &TargetConfig::default())
        .expect("package should render");

    let package_json = files
        .iter()
        .find(|file| file.path.ends_with("package.json"))
        .expect("package.json");
    let models = files
        .iter()
        .find(|file| file.path.ends_with("models.ts"))
        .expect("models.ts");
    let client = files
        .iter()
        .find(|file| file.path.ends_with("client.ts"))
        .expect("client.ts");
    let utils = files
        .iter()
        .find(|file| file.path.ends_with("utils.ts"))
        .expect("utils.ts");
    let index = files
        .iter()
        .find(|file| file.path.ends_with("index.ts"))
        .expect("index.ts");

    assert!(package_json.contents.contains("\"name\": \"@demo/client\""));
    assert!(
        package_json
            .contents
            .contains("\"types\": \"./src/index.ts\"")
    );
    assert!(
        package_json
            .contents
            .contains("\"import\": \"./src/index.ts\"")
    );
    assert!(package_json.contents.contains("\"files\": [\n    \"src\"\n  ]"));
    assert!(!package_json.contents.contains("\"main\":"));
    assert!(!package_json.contents.contains("\"module\":"));
    assert!(!package_json.contents.contains("\"dist/index"));
    assert!(!package_json.contents.contains("\"prepack\":"));
    assert!(
        !package_json
            .contents
            .contains("\"typescript\": \"^5.0.0\"")
    );
    assert!(models.contents.contains("export interface Widget"));
    assert!(models.contents.contains("count?: number;"));
    assert!(client.contents.contains("export class ApiClient"));
    assert!(client.contents.contains("export type { ErrorHandler, RequestOptions } from \"./utils\";"));
    assert!(client.contents.contains("import type { ErrorHandler, RequestOptions } from \"./utils\";"));
    assert!(utils.contents.contains("export interface RequestOptions"));
    assert!(
        utils.contents.contains(
            "export type ErrorHandler = (response: globalThis.Response) => void | Promise<void>;"
        )
    );
    assert!(client.contents.contains("async _getWidgetRaw("));
    assert!(client.contents.contains("async getWidget("));
    assert!(client.contents.contains("async _getWidgetRaw(params: GetWidgetParams, requestOptions?: RequestOptions)"));
    assert!(
        client
            .contents
            .contains("@param params.widgetId Unique widget identifier.")
    );
    assert!(client.contents.contains("@deprecated This operation is deprecated."));
    assert!(client.contents.contains("requestOptions?: RequestOptions"));
    assert!(utils.contents.contains("onError?: ErrorHandler;"));
    assert!(
        client
            .contents
            .contains("const baseQuery = new URLSearchParams();")
    );
    assert!(
        client
            .contents
            .contains("const query = mergeQuery(baseQuery, requestOptions);")
    );
    assert!(files.iter().find(|f| f.path.ends_with("params.ts")).unwrap().contents.contains("body?: models.Widget"));
    assert!(
        client
            .contents
            .contains("const response = await this._getWidgetRaw(")
    );
    assert!(
        client
            .contents
            .contains("await handleError(response, this.onError, requestOptions);")
    );
    assert!(
        index
            .contents
            .contains("export type { ApiClientOptions, ErrorHandler, RequestOptions }")
    );
}

#[test]
fn avoids_collisions_between_parameters_and_generated_locals() {
    let mut ir = sample_ir();
    ir.operations[0].params[1].name = "query".into();

    let files = generate(&ir, None, &common("@demo/client"), &TargetConfig::default())
        .expect("package should render");
    let client = files
        .iter()
        .find(|file| file.path.ends_with("client.ts"))
        .expect("client.ts");

    assert!(files.iter().find(|f| f.path.ends_with("params.ts")).unwrap().contents.contains("query?: boolean"));
    // Inputs are read from the input object and never become locals.
    assert!(client.contents.contains("baseQuery.set(\"query\", String(params.query));"));
    assert!(!client.contents.contains("const query = params.query;"));
    assert!(client.contents.contains("const query_ = mergeQuery(baseQuery, requestOptions);"));
}

#[test]
fn renders_aliases_and_enums_as_typescript_types() {
    let ir = CoreIr {
        models: vec![
            arvalez_ir::Model {
                id: "model.widget_path".into(),
                name: "WidgetPath".into(),
                kind: arvalez_ir::ModelKind::Object,
                fields: vec![],
                attributes: Attributes::from([(
                    "alias_type_ref".into(),
                    json!(TypeRef::primitive("string")),
                )]),
                source: None,
            },
            arvalez_ir::Model {
                id: "model.widget_status".into(),
                name: "WidgetStatus".into(),
                kind: arvalez_ir::ModelKind::Enum {
                    base: TypeRef::primitive("string"),
                    values: vec![json!("READY"), json!("PAUSED")],
                },
                fields: vec![],
                attributes: Attributes::default(),
                source: None,
            },
        ],
        ..Default::default()
    };

    let files = generate(&ir, None, &common("@demo/client"), &TargetConfig::default())
        .expect("package should render");
    let models = files
        .iter()
        .find(|file| file.path.ends_with("models.ts"))
        .expect("models.ts");

    assert!(models.contents.contains("export type WidgetPath = string;"));
    assert!(
        models
            .contents
            .contains("export const WidgetStatusValues = [\"READY\",\"PAUSED\"] as const;")
    );
    assert!(
        models
            .contents
            .contains("export type WidgetStatus = (typeof WidgetStatusValues)[number];")
    );
}

#[test]
fn renders_inline_enum_values_as_runtime_tuples_and_derived_types() {
    let values = vec![json!("DMZRC"), json!("MZRC"), json!("ONPREM")];
    let mut evaluate_request = arvalez_ir::Model::new("model.evaluate_request", "EvaluateRequest");
    evaluate_request.fields.push(Field {
        name: "account_category".into(),
        type_ref: TypeRef::enumeration(
            "EvaluateRequestAccountCategory",
            TypeRef::primitive("string"),
            values.clone(),
        ),
        optional: true,
        nullable: true,
        attributes: Attributes::default(),
    });
    let mut rule_filter = arvalez_ir::Model::new("model.rule_filter", "RuleFilter");
    rule_filter.fields.push(Field {
        name: "account_category".into(),
        type_ref: TypeRef::array(TypeRef::enumeration(
            "RuleFilterAccountCategory",
            TypeRef::primitive("string"),
            values,
        )),
        optional: true,
        nullable: true,
        attributes: Attributes::default(),
    });
    let ir = CoreIr {
        models: vec![evaluate_request, rule_filter],
        ..Default::default()
    };

    let files = generate(&ir, None, &common("@demo/client"), &TargetConfig::default())
        .expect("package should render");
    let models = files
        .iter()
        .find(|file| file.path.ends_with("models.ts"))
        .expect("models.ts");
    let index = files
        .iter()
        .find(|file| file.path.ends_with("index.ts"))
        .expect("index.ts");

    assert!(models.contents.contains(
        "export const EvaluateRequestAccountCategoryValues = [\"DMZRC\",\"MZRC\",\"ONPREM\"] as const;"
    ));
    assert!(models.contents.contains(
        "export type EvaluateRequestAccountCategory = (typeof EvaluateRequestAccountCategoryValues)[number];"
    ));
    assert!(models.contents.contains(
        "account_category?: EvaluateRequestAccountCategory | null;"
    ));
    assert!(models.contents.contains(
        "account_category?: RuleFilterAccountCategory[] | null;"
    ));
    assert!(index.contents.contains("export * from \"./models\";"));
}

#[test]
fn groups_operations_by_tag_when_enabled() {
    let files = generate(
        &sample_ir(),
        None,
        &common("@demo/client"),
        &TargetConfig { group_by_tag: true },
    )
    .expect("package should render");
    let client = files
        .iter()
        .find(|file| file.path.ends_with("client.ts"))
        .expect("client.ts");

    assert!(client.contents.contains("readonly widgets = {"));
    assert!(
        client
            .contents
            .contains("getWidget: this.getWidget.bind(this),")
    );
    assert!(
        client
            .contents
            .contains("_getWidgetRaw: this._getWidgetRaw.bind(this),")
    );
}

#[test]
fn supports_selective_template_overrides() {
    let tempdir = tempdir().expect("tempdir");
    let partial_dir = tempdir.path().join("partials");
    fs::create_dir_all(&partial_dir).expect("partials dir");
    fs::write(
        partial_dir.join("tag_group.ts.tera"),
        "readonly {{ tag_group.property_name }} = { overridden: true };\n",
    )
    .expect("override template");

    let files = generate(
        &sample_ir(),
        Some(tempdir.path()),
        &common("@demo/client"),
        &TargetConfig { group_by_tag: true },
    )
    .expect("package should render");
    let client = files
        .iter()
        .find(|file| file.path.ends_with("client.ts"))
        .expect("client.ts");

    assert!(
        client
            .contents
            .contains("readonly widgets = { overridden: true };")
    );
}

fn colliding_ir() -> CoreIr {
    let string = json!({"kind": "primitive", "name": "string"});
    let model = |name: &str| json!({
        "id": format!("model.{name}"), "name": name, "kind": "object",
        "fields": [{"name": "labels", "type_ref": {"kind": "map", "value": string}, "optional": true}],
    });
    let operation = |name: &str, tag: &str, params: &[&str]| json!({
        "id": format!("operation.{name}"), "name": name, "method": "post", "path": "/things/{id}",
        "params": std::iter::once(json!({"name": "id", "location": "path", "type_ref": string, "required": true}))
            .chain(params.iter().map(|name| json!({"name": name, "location": "query", "type_ref": string})))
            .collect::<Vec<_>>(),
        "request_body": {"required": true, "media_type": "application/json", "type_ref": {"kind": "named", "name": "Record"}},
        "responses": [{"status": "200", "media_type": "application/json", "type_ref": {"kind": "named", "name": "Response"}}],
        "attributes": {"tags": [tag]},
    });
    serde_json::from_value(json!({
        "models": [model("Response"), model("Error"), model("Record"), model("ApiClient"), model("user_profile"), model("UserProfile")],
        "operations": [
            operation("constructor", "things", &["String", "let", "arguments", "JSON"]),
            operation("baseUrl", "things", &[]),
            operation("things", "things", &[]),
            operation("URLSearch", "other", &[]),
        ],
    })).unwrap()
}

#[test]
fn specification_names_never_collide_with_the_runtime_or_each_other() {
    let config = TargetConfig { group_by_tag: true };
    let (files, renames) = crate::generate_with_renames(&colliding_ir(), None, &common("@demo/client"), &config).unwrap();
    let file = |name: &str| &files.iter().find(|file| file.path.ends_with(name)).unwrap().contents;
    let models = file("models.ts");
    for expected in [
        // Models named like a global keep their name: the client reaches them as `models.X`.
        "export interface Response {",
        "export interface Error {",
        // `Record` is used by models.ts itself and `ApiClient` is exported next to the models.
        "export interface RecordModel {",
        "export interface ApiClientModel {",
        "  labels?: Record<string, string>;",
        "export interface UserProfile {",
        "export interface UserProfile2 {",
    ] {
        assert!(models.contains(expected), "missing {expected:?} in:\n{models}");
    }
    let client = file("client.ts");
    for expected in [
        "import type * as models from \"./models\";",
        // The class keeps its constructor and fields; the operations move.
        "  constructor(options: ApiClientOptions) {",
        "  async constructor_(params: ConstructorParams, requestOptions?: RequestOptions): Promise<models.Response> {",
        "  async baseUrl_(params: BaseUrlParams,",
        "  async _constructorRaw(params: ConstructorParams,",
        // Inputs are read as properties, so no parameter name becomes a binding.
        "    const path = `/things/${params.id}`;",
        "      baseQuery.set(\"String\", String(params.String));",
        "      baseQuery.set(\"let\", String(params.let));",
        "      baseQuery.set(\"arguments\", String(params.arguments));",
        "    requestInit.body = JSON.stringify(params.body);",
        // The method keeps `things`; the tag group's property moves.
        "  async things(params: ThingsParams,",
        "  readonly things2 = {",
        "    constructor_: this.constructor_.bind(this),",
        // An input type must not shadow the global the client constructs.
        "URLSearchParams2",
        "new URLSearchParams();",
    ] {
        assert!(client.contains(expected), "missing {expected:?} in:\n{client}");
    }
    let params = file("params.ts");
    assert!(params.contains("  body: models.RecordModel;"), "{params}");
    let renamed: Vec<_> = renames.iter().map(|r| (r.subject.as_str(), r.identifier.as_str(), r.reserved)).collect();
    assert_eq!(renamed, [
        ("ApiClient", "ApiClientModel", true),
        ("Record", "RecordModel", true),
        ("user_profile", "UserProfile2", false),
        ("baseUrl", "baseUrl_", true),
        ("constructor", "constructor_", true),
        ("things", "things2", false),
    ]);

    if std::process::Command::new("tsc").arg("--version").output().is_ok() {
        let dir = tempdir().unwrap();
        for file in &files {
            let path = dir.path().join(&file.path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, &file.contents).unwrap();
        }
        let output = std::process::Command::new("tsc")
            .args(["--noEmit", "-p", "tsconfig.json"])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stdout));
    }
}

#[test]
fn healthy_specifications_are_emitted_without_renames() {
    let (_, renames) = crate::generate_with_renames(&sample_ir(), None, &common("@demo/client"), &TargetConfig::default()).unwrap();
    assert_eq!(renames, []);
}
