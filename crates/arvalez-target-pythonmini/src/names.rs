//! Identifier allocation for the minimal Python SDK.

use std::collections::BTreeSet;

use anyhow::Result;
use arvalez_ir::{CoreIr, Model};
use arvalez_target_core::{
    FieldRules, Helper, MemberRules, Rename, Scope, Suffix, TargetNames, TypeRules,
    claim_operation_helpers, claim_operations, name_fields, operation_with_identifiers,
    rename_models, report_enum_members, report_parameters, to_pascal_case, to_snake_case,
    to_snake_identifier,
};

use crate::{TargetConfig, is_python_keyword};

/// Names bound at module level in `models.py` and the constants that cannot
/// be class names.
const RESERVED_TYPES: &[&str] = &[
    "Any",
    "BaseModel",
    "ConfigDict",
    "Enum",
    "False",
    "Field",
    "Never",
    "None",
    "True",
    "TypeAlias",
];

/// Members of `ApiClient` declared by the runtime template.
const CLIENT_MEMBERS: &[&str] = &[
    "__enter__",
    "__exit__",
    "__init__",
    "_arvalez_pagination",
    "_arvalez_pagination_specs",
    "_arvalez_pagination_types",
    "_client",
    "_stringify_header_value",
    "_stringify_headers",
    "close",
];

/// Names a generated method binds itself: its fixed arguments and its locals.
/// Everything else a method body reads is a `_private` alias, which no
/// parameter identifier can spell.
pub(crate) const RESERVED_PARAMETERS: &[&str] = &[
    "self",
    "body",
    "url",
    "params",
    "headers",
    "response",
];

/// Members of pydantic's `BaseModel` in its protected `model_` namespace.
/// Pydantic refuses a field with one of these names.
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
    identifier: to_pascal_case,
    on_reserved: Suffix::Word("Model"),
    on_duplicate: Suffix::Number,
};

const OPERATIONS: MemberRules = MemberRules {
    identifier: parameter_identifier,
    helpers: &[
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

/// The identifier of a method or parameter, before deduplication.
pub(crate) fn parameter_identifier(name: &str) -> String {
    let mut identifier = to_snake_identifier(name);
    if identifier.is_empty() {
        // A name without a single letter or digit, such as `<`.
        identifier.push_str("value");
    }
    if is_python_keyword(&identifier) {
        identifier.push('_');
    }
    identifier
}

/// The attribute name of a model field, before deduplication.
pub(crate) fn field_identifier(name: &str) -> String {
    let mut identifier = to_snake_case(name);
    if identifier.is_empty() {
        identifier.push_str("value");
    }
    if identifier.starts_with(|c: char| c.is_ascii_digit()) {
        // Not an identifier as it is, and pydantic reserves `_` prefixes.
        identifier.insert_str(0, "field_");
    }
    if is_python_keyword(&identifier) {
        identifier.push('_');
    }
    identifier
}

/// Every identifier used in a field annotation of `model`; see the standard
/// Python target for why fields must not share a name with them.
fn annotation_identifiers(model: &Model) -> Result<BTreeSet<String>> {
    let mut identifiers = BTreeSet::new();
    for field in &model.fields {
        let annotation = crate::type_ref_to_py_prefix(&serde_json::to_value(&field.type_ref)?, "");
        identifiers.extend(
            annotation
                .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .filter(|token| !token.is_empty())
                .map(str::to_owned),
        );
    }
    Ok(identifiers)
}

pub struct Names;

pub fn names(_: &TargetConfig) -> Names {
    Names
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
        let all: Vec<usize> = (0..ir.operations.len()).collect();
        let mut client = Scope::new(CLIENT_MEMBERS.iter().copied());
        claim_operations(&mut ir.operations, &all, &mut client, &OPERATIONS, report);
        claim_operation_helpers(&mut ir.operations, &all, &mut client, &OPERATIONS, report);
        Ok(())
    }
}
