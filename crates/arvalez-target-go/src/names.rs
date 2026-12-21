//! Identifier allocation for the Go SDK.
//!
//! Go has one flat namespace per package, so models share it with the runtime
//! types. Operation inputs are struct fields and never become locals, which is
//! why parameters need no reserved names here.

use anyhow::Result;
use arvalez_ir::CoreIr;
use arvalez_target_core::{
    FieldRules, Helper, MemberRules, Rename, RenameKind, Scope, Suffix, TargetNames, TypeRules,
    claim_operation_helpers, claim_operations, name_fields, operations_by_tag, rename_models,
    set_group,
};
use serde_json::json;

use crate::TargetConfig;
use crate::sanitize::sanitize_exported_identifier;

/// Exported package-level names declared by the runtime templates.
pub(crate) const RESERVED_TYPES: &[&str] = &[
    "APIError",
    "Client",
    "ClientOptions",
    "ErrorHandler",
    "NewClient",
    "NewNullable",
    "Null",
    "Nullable",
    "Paginator",
    "RequestOption",
    "RequestOptions",
    "SDKVersion",
    "WithRequestOptions",
];

/// Fields and methods of `Client` declared by the runtime templates.
const CLIENT_MEMBERS: &[&str] = &[
    "baseURL",
    "buildURL",
    "decodeJSONResponse",
    "encodeJSONBody",
    "encodeMultipartBody",
    "handleError",
    "headers",
    "httpClient",
    "mergeCookies",
    "mergeHeaders",
    "mergeQuery",
    "onError",
    "shouldValidateContentEncodings",
    "validateContentEncodings",
    "validateStringEncoding",
];

/// Fields of a tag service struct declared by the runtime templates.
const SERVICE_MEMBERS: &[&str] = &["client"];

/// Method names `go vet` only accepts with their standard library signature.
/// An operation method never has that signature, whatever type it is on.
const STANDARD_METHODS: &[&str] = &[
    "Format",
    "GobDecode",
    "GobEncode",
    "MarshalJSON",
    "MarshalXML",
    "Peek",
    "ReadByte",
    "ReadFrom",
    "ReadRune",
    "Scan",
    "Seek",
    "UnmarshalJSON",
    "UnmarshalXML",
    "UnreadByte",
    "UnreadRune",
    "WriteByte",
    "WriteTo",
];

const TYPES: TypeRules = TypeRules {
    identifier: sanitize_exported_identifier,
    on_reserved: Suffix::Word("Model"),
    on_duplicate: Suffix::Number,
};

const OPERATIONS: MemberRules = MemberRules {
    identifier: sanitize_exported_identifier,
    helpers: &[
        Helper { key: "raw", derive: |name| format!("{name}Raw"), paginated_only: false },
        Helper { key: "execute", derive: |name| format!("execute{name}"), paginated_only: false },
        Helper { key: "paginator", derive: |name| format!("{name}Paginator"), paginated_only: true },
        Helper { key: "collect", derive: |name| format!("{name}Collect"), paginated_only: true },
    ],
    on_reserved: Suffix::Word("Operation"),
    on_duplicate: Suffix::Number,
};

const FIELDS: FieldRules = FieldRules {
    identifier: sanitize_exported_identifier,
    on_reserved: Suffix::Number,
    on_duplicate: Suffix::Number,
};

/// Gives every model its own exported type name and every field its own
/// struct field name. Returns the package scope so callers can claim further
/// type names. Targets that build on the SDK use this to refer to its types.
pub fn resolve_model_names(ir: &mut CoreIr, report: &mut Vec<Rename>) -> Result<Scope> {
    let mut types = Scope::new(RESERVED_TYPES.iter().copied());
    rename_models(ir, &TYPES, &mut types, report)?;
    for model in &mut ir.models {
        name_fields(model, &FIELDS, &mut Scope::default(), report);
    }
    Ok(types)
}

pub struct Names {
    group_by_tag: bool,
}

pub fn names(config: &TargetConfig) -> Names {
    Names { group_by_tag: config.group_by_tag }
}

impl TargetNames for Names {
    fn resolve(&self, ir: &mut CoreIr, report: &mut Vec<Rename>) -> Result<()> {
        let mut types = resolve_model_names(ir, report)?;
        let operations = &mut ir.operations;
        let scope = |own: &'static [&'static str]| {
            Scope::new(own.iter().chain(STANDARD_METHODS).copied())
        };
        let mut client = scope(CLIENT_MEMBERS);
        if !self.group_by_tag {
            let all: Vec<usize> = (0..operations.len()).collect();
            claim_operations(operations, &all, &mut client, &OPERATIONS, report);
            claim_operation_helpers(operations, &all, &mut client, &OPERATIONS, report);
            return Ok(());
        }
        let (tagged, untagged) = operations_by_tag(operations);
        claim_operations(operations, &untagged, &mut client, &OPERATIONS, report);
        for (tag, members) in &tagged {
            // The accessor shares `Client` with the untagged methods, and the
            // service struct shares the package with the models.
            let natural = sanitize_exported_identifier(tag);
            let field_name = client.claim(&natural, Suffix::Number);
            if field_name != natural {
                report.push(Rename {
                    kind: RenameKind::Tag,
                    subject: tag.clone(),
                    natural,
                    identifier: field_name.clone(),
                    reserved: false,
                });
            }
            let struct_name = types.claim(&format!("{field_name}Service"), Suffix::Number);
            let group = json!({ "tag": tag, "field_name": field_name, "struct_name": struct_name });
            set_group(operations, members, &group);
            let mut service = scope(SERVICE_MEMBERS);
            claim_operations(operations, members, &mut service, &OPERATIONS, report);
            claim_operation_helpers(operations, members, &mut service, &OPERATIONS, report);
        }
        claim_operation_helpers(operations, &untagged, &mut client, &OPERATIONS, report);
        Ok(())
    }
}
