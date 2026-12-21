//! Identifier allocation for the Python SDK.
//!
//! Models live in their own module and the client refers to them as
//! `models.X`, so model names only have to avoid what `models.py` itself binds
//! and what the package re-exports. Parameters are real function parameters.
//! Generated method bodies reach module-level names and builtins through
//! `_private` aliases and look response types up in a class-level table, so a
//! parameter can only collide with the method's own arguments and locals.

use std::collections::BTreeSet;

use anyhow::Result;
use arvalez_ir::{CoreIr, Model};
use arvalez_target_core::{
    FieldRules, Helper, MemberRules, Rename, RenameKind, Scope, Suffix, TargetNames, TypeRules,
    claim_operation_helpers, claim_operations, name_fields, operation_with_identifiers,
    operations_by_tag, rename_models, report_enum_members, report_parameters, set_group,
};
use serde_json::{Value, json};

use crate::TargetConfig;
use crate::sanitize::{sanitize_class_name, sanitize_identifier, sanitize_subsection_name};

/// Names bound at module level in `models.py`, the constants that cannot be
/// class names, and the client names the package exports next to the models.
const RESERVED_TYPES: &[&str] = &[
    "Any",
    "ApiClient",
    "AsyncApiClient",
    "BaseModel",
    "ConfigDict",
    "Enum",
    "ErrorHandler",
    "False",
    "Field",
    "Never",
    "None",
    "RequestOptions",
    "SyncApiClient",
    "True",
    "TypeAlias",
    "UUID",
    "UUID4",
];

/// Members of the client classes, the tag classes and their common base.
const CLIENT_MEMBERS: &[&str] = &[
    "__aenter__",
    "__aexit__",
    "__enter__",
    "__exit__",
    "__init__",
    "_arvalez_pagination",
    "_arvalez_pagination_specs",
    "_arvalez_pagination_types",
    "_client",
    "_on_error",
    "_owner",
    "_owns_client",
    "_validate_content_encodings",
    "aclose",
    "close",
];

/// Names a generated method binds itself: its fixed arguments and its locals.
/// Everything else a method body reads is a `_private` alias, which no
/// parameter identifier can spell.
pub(crate) const RESERVED_PARAMETERS: &[&str] = &[
    "self",
    "body",
    "request_options",
    "_suppress_deprecation_warning",
    "url",
    "params",
    "headers",
    "request_kwargs",
    "response",
];

/// Members of pydantic's `BaseModel` in its protected `model_` namespace.
/// Pydantic refuses a field with one of these names, and the runtime calls
/// `model_dump` on request bodies.
const RESERVED_FIELDS: &[&str] = &[
    "model_computed_fields",
    "model_config",
    "model_construct",
    "model_copy",
    "model_dump",
    "model_dump_json",
    "model_extra",
    "model_fields",
    "model_fields_set",
    "model_json_schema",
    "model_parametrized_name",
    "model_post_init",
    "model_rebuild",
    "model_validate",
    "model_validate_json",
    "model_validate_strings",
];

const TYPES: TypeRules = TypeRules {
    identifier: sanitize_class_name,
    on_reserved: Suffix::Word("Model"),
    on_duplicate: Suffix::Number,
};

const OPERATIONS: MemberRules = MemberRules {
    identifier: sanitize_identifier,
    helpers: &[
        Helper { key: "raw", derive: |name| format!("_{name}_raw"), paginated_only: false },
        Helper { key: "paginator", derive: |name| format!("{name}_paginator"), paginated_only: true },
        Helper { key: "collect", derive: |name| format!("{name}_collect"), paginated_only: true },
    ],
    on_reserved: Suffix::Underscore,
    on_duplicate: Suffix::SnakeNumber,
};

const FIELDS: FieldRules = FieldRules {
    identifier: field_identifier,
    on_reserved: Suffix::Underscore,
    on_duplicate: Suffix::SnakeNumber,
};

/// The attribute name of a model field, before deduplication. Pydantic treats
/// a leading underscore as a private attribute, so a name that starts with a
/// digit gets a word in front instead.
pub(crate) fn field_identifier(name: &str) -> String {
    let identifier = sanitize_identifier(name);
    if identifier.starts_with('_') {
        format!("field{identifier}")
    } else {
        identifier
    }
}

/// The parameter identifier used in method signatures, before deduplication.
pub(crate) fn parameter_identifier(name: &str) -> String {
    let mut identifier = arvalez_target_core::to_snake_identifier(name);
    if identifier.is_empty() {
        // A name without a single letter or digit, such as `<`.
        identifier.push_str("value");
    }
    if crate::sanitize::is_python_keyword(&identifier) {
        identifier.push('_');
    }
    identifier
}

/// Every identifier used in a field annotation of `model`. A field assigned in
/// the class body under one of these names would replace the type for the
/// annotations that follow, so such fields get another attribute name.
fn annotation_identifiers(model: &Model) -> Result<BTreeSet<String>> {
    let mut identifiers = BTreeSet::new();
    for field in &model.fields {
        let attribute = |key: &str| field.attributes.get(key).and_then(Value::as_str);
        let annotation = crate::type_ref_to_py(
            &serde_json::to_value(&field.type_ref)?,
            "model",
            attribute("format"),
            attribute("content_media_type"),
        );
        identifiers.extend(
            annotation
                .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .filter(|token| !token.is_empty())
                .map(str::to_owned),
        );
    }
    Ok(identifiers)
}

pub struct Names {
    group_by_tag: bool,
}

pub fn names(config: &TargetConfig) -> Names {
    Names { group_by_tag: config.group_by_tag }
}

impl TargetNames for Names {
    fn resolve(&self, ir: &mut CoreIr, report: &mut Vec<Rename>) -> Result<()> {
        rename_models(ir, &TYPES, &mut Scope::new(RESERVED_TYPES.iter().copied()), report)?;
        for model in &mut ir.models {
            let mut scope = Scope::new(RESERVED_FIELDS.iter().copied());
            for identifier in annotation_identifiers(model)? {
                scope.reserve(identifier);
            }
            name_fields(model, &FIELDS, &mut scope, report);
            report_enum_members(model, report);
        }
        report_parameters(
            ir,
            |operation| operation_with_identifiers(operation, RESERVED_PARAMETERS, parameter_identifier),
            |parameter| parameter["identifier"].as_str().map(str::to_owned),
            parameter_identifier,
            RESERVED_PARAMETERS,
            report,
        )?;

        let operations = &mut ir.operations;
        let mut client = Scope::new(CLIENT_MEMBERS.iter().copied());
        if !self.group_by_tag {
            let all: Vec<usize> = (0..operations.len()).collect();
            claim_operations(operations, &all, &mut client, &OPERATIONS, report);
            claim_operation_helpers(operations, &all, &mut client, &OPERATIONS, report);
            return Ok(());
        }
        let (tagged, untagged) = operations_by_tag(operations);
        claim_operations(operations, &untagged, &mut client, &OPERATIONS, report);
        let mut classes = Scope::default();
        for (tag, members) in &tagged {
            // The accessor is an attribute of the client next to the untagged
            // methods; the tag's own methods live on a class of their own.
            let natural = sanitize_subsection_name(tag);
            let (property_name, reserved) =
                client.claim_for(&natural, Suffix::Underscore, Suffix::SnakeNumber);
            if property_name != natural {
                report.push(Rename {
                    kind: RenameKind::Tag,
                    subject: tag.clone(),
                    natural,
                    identifier: property_name.clone(),
                    reserved,
                });
            }
            let class_base_name = classes.claim(&sanitize_class_name(tag), Suffix::Number);
            let group = json!({
                "tag": tag,
                "property_name": property_name,
                "class_base_name": class_base_name,
            });
            set_group(operations, members, &group);
            let mut class = Scope::new(CLIENT_MEMBERS.iter().copied());
            claim_operations(operations, members, &mut class, &OPERATIONS, report);
            claim_operation_helpers(operations, members, &mut class, &OPERATIONS, report);
        }
        claim_operation_helpers(operations, &untagged, &mut client, &OPERATIONS, report);
        Ok(())
    }
}
