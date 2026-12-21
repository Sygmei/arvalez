//! Identifier allocation for the TypeScript SDK.
//!
//! `client.ts` and `params.ts` refer to models through a namespace import and
//! read operation inputs as properties of the input object, so neither models
//! nor parameters become bindings next to the runtime's own names there.
//! What is left to keep apart: type names in `models.ts` and in the package's
//! exports, members of `ApiClient`, and the input types imported by name.

use anyhow::Result;
use arvalez_ir::CoreIr;
use arvalez_target_core::{
    Helper, MemberRules, Rename, RenameKind, Scope, Suffix, TargetNames, TypeRules,
    claim_operation_helpers, claim_operations, operations_by_tag, rename_inline_enums,
    rename_models, set_group,
};
use serde_json::json;

use crate::{TargetConfig, sanitize_identifier, sanitize_type_name, tag_property_name};

/// Types declared in `models.ts`, the globals it refers to, and the names the
/// package exports next to the models.
const RESERVED_TYPES: &[&str] = &[
    "ApiClient",
    "ApiClientOptions",
    "Blob",
    "ErrorHandler",
    "JsonPrimitive",
    "JsonValue",
    "Record",
    "RequestOptions",
];

/// Type names `client.ts` declares, imports or reads from the global scope.
/// Operation input types are imported there by name.
pub(crate) const RESERVED_INPUT_TYPES: &[&str] = &[
    "ApiClient",
    "ApiClientOptions",
    "AsyncGenerator",
    "BodyInit",
    "Error",
    "ErrorHandler",
    "FormData",
    "JSON",
    "JsonValue",
    "Omit",
    "Promise",
    "Record",
    "RequestOptions",
    "Response",
    "String",
    "URLSearchParams",
];

/// Members of `ApiClient` declared by the runtime template.
const CLIENT_MEMBERS: &[&str] = &[
    "baseUrl",
    "constructor",
    "defaultHeaders",
    "fetchFn",
    "onError",
    "validateContentEncodings",
];

const TYPES: TypeRules = TypeRules {
    identifier: sanitize_type_name,
    on_reserved: Suffix::Word("Model"),
    on_duplicate: Suffix::Number,
};

const OPERATIONS: MemberRules = MemberRules {
    identifier: sanitize_identifier,
    helpers: &[
        Helper { key: "raw", derive: |name| format!("_{name}Raw"), paginated_only: false },
        Helper { key: "paginator", derive: |name| format!("{name}Paginator"), paginated_only: true },
        Helper { key: "collect", derive: |name| format!("{name}Collect"), paginated_only: true },
    ],
    on_reserved: Suffix::Underscore,
    on_duplicate: Suffix::Number,
};

pub struct Names {
    group_by_tag: bool,
}

pub fn names(config: &TargetConfig) -> Names {
    Names { group_by_tag: config.group_by_tag }
}

impl TargetNames for Names {
    fn resolve(&self, ir: &mut CoreIr, report: &mut Vec<Rename>) -> Result<()> {
        // Named inline enums are declared in `models.ts` next to the models.
        let mut types = Scope::new(RESERVED_TYPES.iter().copied());
        rename_models(ir, &TYPES, &mut types, report)?;
        rename_inline_enums(ir, &TYPES, &mut types, report)?;

        // Every operation is a method of `ApiClient`, grouped or not; tag
        // groups add one property each to the same class.
        let operations = &mut ir.operations;
        let all: Vec<usize> = (0..operations.len()).collect();
        let mut client = Scope::new(CLIENT_MEMBERS.iter().copied());
        claim_operations(operations, &all, &mut client, &OPERATIONS, report);
        if self.group_by_tag {
            for (tag, members) in &operations_by_tag(operations).0 {
                let natural = tag_property_name(tag);
                let (property_name, reserved) =
                    client.claim_for(&natural, Suffix::Underscore, Suffix::Number);
                if property_name != natural {
                    report.push(Rename {
                        kind: RenameKind::Tag,
                        subject: tag.clone(),
                        natural,
                        identifier: property_name.clone(),
                        reserved,
                    });
                }
                set_group(operations, members, &json!({ "tag": tag, "property_name": property_name }));
            }
        }
        claim_operation_helpers(operations, &all, &mut client, &OPERATIONS, report);
        Ok(())
    }
}
