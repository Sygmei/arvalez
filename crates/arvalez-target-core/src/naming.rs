//! Collision-free identifiers for everything a target emits.
//!
//! A sanitizer turns one name into one identifier and cannot see what else
//! lives in the same scope. This module allocates identifiers per scope, so a
//! schema, operation, field or tag is never emitted under a name that the
//! generated runtime, the language, or another part of the same specification
//! already uses.
//!
//! Two mechanisms carry the result to the templates:
//!
//! - Models are renamed in the target's prepared IR, so every template and
//!   filter (including user overrides) sees the final name.
//! - Names that are visible on the wire (fields) or that have helper names
//!   derived from them (operations) keep their specification name and receive
//!   the emitted identifiers as attributes.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use anyhow::Result;
use arvalez_ir::{CoreIr, Model, ModelKind, Operation, TupleRest, TypeRef};
use serde::Serialize;
use serde_json::{Map, Value};

/// Field attribute holding the identifier emitted for a renamed field.
pub const IDENTIFIER: &str = "arvalez_identifier";
/// Operation attribute holding the emitted method name and its helper names.
pub const NAMES: &str = "arvalez_names";
/// Operation attribute describing the tag group the operation is emitted in.
pub const GROUP: &str = "arvalez_group";
/// Model attribute holding the specification name of a renamed model.
pub const ORIGINAL_NAME: &str = "arvalez_original_name";

/// How a name is changed when its natural form is unavailable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Suffix {
    /// `name_`, `name_2`, `name_3`
    Underscore,
    /// `name2`, `name3`
    Number,
    /// `name_2`, `name_3`
    SnakeNumber,
    /// `name-2`, `name-3`
    KebabNumber,
    /// `NameWord`, `NameWord2`, `NameWord3`
    Word(&'static str),
}

impl Suffix {
    /// The `attempt`-th alternative to `base`, counting from one.
    fn apply(self, base: &str, attempt: usize) -> String {
        match self {
            Self::Underscore if attempt == 1 => format!("{base}_"),
            Self::Underscore => format!("{base}_{attempt}"),
            Self::Number => format!("{base}{}", attempt + 1),
            Self::SnakeNumber => format!("{base}_{}", attempt + 1),
            Self::KebabNumber => format!("{base}-{}", attempt + 1),
            Self::Word(word) if attempt == 1 => format!("{base}{word}"),
            Self::Word(word) => format!("{base}{word}{attempt}"),
        }
    }
}

/// The identifiers bound in one scope of the generated code.
///
/// Reserved names belong to the generated runtime or the language and are
/// never given away. Claimed names belong to the specification.
#[derive(Clone, Debug, Default)]
pub struct Scope {
    reserved: BTreeSet<String>,
    claimed: BTreeSet<String>,
}

impl Scope {
    pub fn new<I, S>(reserved: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            reserved: reserved.into_iter().map(Into::into).collect(),
            claimed: BTreeSet::new(),
        }
    }

    pub fn reserve(&mut self, name: impl Into<String>) {
        self.reserved.insert(name.into());
    }

    pub fn is_reserved(&self, name: &str) -> bool {
        self.reserved.contains(name)
    }

    pub fn is_free(&self, name: &str) -> bool {
        !self.reserved.contains(name) && !self.claimed.contains(name)
    }

    /// Every name bound in the scope, reserved or claimed.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.reserved.iter().chain(&self.claimed).map(String::as_str)
    }

    /// Claims exactly `name`. Returns `false`, changing nothing, when taken.
    pub fn take(&mut self, name: &str) -> bool {
        self.is_free(name) && self.claimed.insert(name.to_owned())
    }

    /// Claims `base`, or the first free alternative produced by `suffix`.
    pub fn claim(&mut self, base: &str, suffix: Suffix) -> String {
        self.claim_normalized(base, suffix, |name| name.to_owned())
    }

    /// Claims `base` or an alternative, choosing the suffix by why `base` is
    /// unavailable. Returns the name and whether `base` is reserved.
    pub fn claim_for(&mut self, base: &str, on_reserved: Suffix, on_duplicate: Suffix) -> (String, bool) {
        let reserved = self.is_reserved(base);
        let suffix = if reserved { on_reserved } else { on_duplicate };
        (self.claim(base, suffix), reserved)
    }

    /// Like [`Scope::claim`] for names a target passes through a sanitizer
    /// again. Only names the sanitizer leaves unchanged are handed out, so the
    /// emitted identifier is the claimed one.
    pub fn claim_normalized(
        &mut self,
        base: &str,
        suffix: Suffix,
        normalize: impl Fn(&str) -> String,
    ) -> String {
        let mut attempt = 0;
        loop {
            let candidate = if attempt == 0 {
                base.to_owned()
            } else {
                suffix.apply(base, attempt)
            };
            let name = normalize(&candidate);
            if normalize(&name) == name && self.take(&name) {
                return name;
            }
            attempt += 1;
        }
    }
}

/// What kind of specification name was changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RenameKind {
    Model,
    Enum,
    Operation,
    OperationHelper,
    Field,
    Parameter,
    EnumValue,
    Tag,
}

impl fmt::Display for RenameKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Model => "model",
            Self::Enum => "enum",
            Self::Operation => "operation",
            Self::OperationHelper => "operation helper",
            Self::Field => "field",
            Self::Parameter => "parameter",
            Self::EnumValue => "enum value",
            Self::Tag => "tag",
        })
    }
}

/// One specification name emitted under a different identifier than usual.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Rename {
    pub kind: RenameKind,
    /// The specification name, qualified by its owner where it has one.
    pub subject: String,
    /// The identifier the name would have without the collision.
    pub natural: String,
    /// The identifier that is emitted.
    pub identifier: String,
    /// `true` when the natural identifier belongs to the generated runtime or
    /// the language, `false` when another specification name already uses it.
    pub reserved: bool,
}

impl fmt::Display for Rename {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} {} is emitted as {}: {} is {}",
            self.kind,
            self.subject,
            self.identifier,
            self.natural,
            if self.reserved {
                "used by the generated code"
            } else {
                "already taken by another name"
            }
        )
    }
}

/// A target's identifier rules, applied once to its prepared IR.
pub trait TargetNames {
    /// Renames models and attaches emitted identifiers. Runs after response
    /// projections and pagination metadata exist and before deprecated
    /// operations are dropped, so names do not depend on that filter.
    fn resolve(&self, ir: &mut CoreIr, report: &mut Vec<Rename>) -> Result<()>;
}

/// Leaves every name as the templates derive it.
pub struct KeepNames;

/// [`KeepNames`] for any target configuration.
pub fn keep_names<C>(_: &C) -> KeepNames {
    KeepNames
}

impl TargetNames for KeepNames {
    fn resolve(&self, _: &mut CoreIr, _: &mut Vec<Rename>) -> Result<()> {
        Ok(())
    }
}

// ── Type references ───────────────────────────────────────────────────────────

fn rewrite_names(ty: &mut TypeRef, models: &BTreeMap<String, String>, enums: &BTreeMap<String, String>) {
    match ty {
        TypeRef::Named { name } => {
            if let Some(new) = models.get(name) {
                *name = new.clone();
            }
        }
        TypeRef::Enum { name, base, .. } => {
            if let Some(new) = enums.get(name) {
                *name = new.clone();
            }
            rewrite_names(base, models, enums);
        }
        TypeRef::Array { item } => rewrite_names(item, models, enums),
        TypeRef::Map { value } => rewrite_names(value, models, enums),
        TypeRef::Union { variants } => {
            for variant in variants {
                rewrite_names(variant, models, enums);
            }
        }
        TypeRef::Tuple { items, rest } => {
            for item in items {
                rewrite_names(item, models, enums);
            }
            if let TupleRest::Typed { item } = rest {
                rewrite_names(item, models, enums);
            }
        }
        TypeRef::Primitive { .. } => {}
    }
}

fn visit_attribute(
    attributes: &mut arvalez_ir::Attributes,
    key: &str,
    visit: &mut dyn FnMut(&mut TypeRef),
) -> Result<()> {
    if let Some(value) = attributes.get_mut(key) {
        let mut ty: TypeRef = serde_json::from_value(value.clone())?;
        visit(&mut ty);
        *value = serde_json::to_value(ty)?;
    }
    Ok(())
}

/// Calls `visit` on every type reference in the IR, including the ones stored
/// in attributes (alias targets and pagination item types).
pub fn visit_type_refs(ir: &mut CoreIr, visit: &mut dyn FnMut(&mut TypeRef)) -> Result<()> {
    for model in &mut ir.models {
        for field in &mut model.fields {
            visit(&mut field.type_ref);
        }
        visit_attribute(&mut model.attributes, "alias_type_ref", visit)?;
        if let ModelKind::Enum { base, .. } = &mut model.kind {
            visit(base);
        }
    }
    for operation in &mut ir.operations {
        for parameter in &mut operation.params {
            visit(&mut parameter.type_ref);
        }
        if let Some(ty) = operation
            .request_body
            .as_mut()
            .and_then(|body| body.type_ref.as_mut())
        {
            visit(ty);
        }
        for response in &mut operation.responses {
            if let Some(ty) = &mut response.type_ref {
                visit(ty);
            }
        }
        if let Some(Value::Object(pagination)) = operation.attributes.get_mut(crate::PAGINATION)
            && let Some(value) = pagination.get_mut("item_type")
        {
            let mut ty: TypeRef = serde_json::from_value(value.clone())?;
            visit(&mut ty);
            *value = serde_json::to_value(ty)?;
        }
    }
    Ok(())
}

// ── Types ─────────────────────────────────────────────────────────────────────

/// How a target names the types it emits for models.
pub struct TypeRules {
    /// The sanitizer the templates apply to a model name.
    pub identifier: fn(&str) -> String,
    /// Used when the natural identifier belongs to the runtime or language.
    pub on_reserved: Suffix,
    /// Used when another model already has the natural identifier.
    pub on_duplicate: Suffix,
}

/// The specification name of a model, whatever it was renamed to.
pub fn original_model_name(model: &Model) -> &str {
    model
        .attributes
        .get(ORIGINAL_NAME)
        .and_then(Value::as_str)
        .unwrap_or(&model.name)
}

/// Claims `natural` for the first name in each group of equal identifiers and
/// returns the indices that still need a different one, in the order they
/// should get it. A name that already is its identifier goes first, then
/// specification order decides.
fn claim_natural(scope: &mut Scope, names: &[(&str, String)]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..names.len()).collect();
    order.sort_by_key(|&index| (names[index].0 != names[index].1, index));
    order
        .into_iter()
        .filter(|&index| !scope.take(&names[index].1))
        .collect()
}

/// Renames models until each one maps to its own identifier in `scope`.
///
/// `scope` starts with the names the runtime binds wherever model types are
/// bound and ends with every model identifier added, so the caller can keep
/// allocating other type-level names in it.
pub fn rename_models(
    ir: &mut CoreIr,
    rules: &TypeRules,
    scope: &mut Scope,
    report: &mut Vec<Rename>,
) -> Result<()> {
    let mut order: Vec<usize> = (0..ir.models.len()).collect();
    order.sort_by(|&a, &b| ir.models[a].name.cmp(&ir.models[b].name));
    let names: Vec<(&str, String)> = order
        .iter()
        .map(|&index| {
            let name = ir.models[index].name.as_str();
            (name, (rules.identifier)(name))
        })
        .collect();
    let mut renamed = BTreeMap::new();
    for index in claim_natural(scope, &names) {
        let (name, natural) = &names[index];
        let reserved = scope.is_reserved(natural);
        let suffix = if reserved {
            rules.on_reserved
        } else {
            rules.on_duplicate
        };
        let identifier = scope.claim_normalized(natural, suffix, rules.identifier);
        report.push(Rename {
            kind: RenameKind::Model,
            subject: (*name).to_owned(),
            natural: natural.clone(),
            identifier: identifier.clone(),
            reserved,
        });
        renamed.insert((*name).to_owned(), identifier);
    }
    if renamed.is_empty() {
        return Ok(());
    }
    for model in &mut ir.models {
        if let Some(identifier) = renamed.get(&model.name) {
            let original = std::mem::replace(&mut model.name, identifier.clone());
            model
                .attributes
                .entry(ORIGINAL_NAME.into())
                .or_insert(Value::String(original));
        }
    }
    let enums = BTreeMap::new();
    visit_type_refs(ir, &mut |ty| rewrite_names(ty, &renamed, &enums))
}

fn collect_enum_names(ty: &TypeRef, names: &mut BTreeSet<String>) {
    match ty {
        TypeRef::Enum { name, base, .. } => {
            if !name.is_empty() {
                names.insert(name.clone());
            }
            collect_enum_names(base, names);
        }
        TypeRef::Array { item } => collect_enum_names(item, names),
        TypeRef::Map { value } => collect_enum_names(value, names),
        TypeRef::Union { variants } => variants.iter().for_each(|ty| collect_enum_names(ty, names)),
        TypeRef::Tuple { items, rest } => {
            items.iter().for_each(|ty| collect_enum_names(ty, names));
            if let TupleRest::Typed { item } = rest {
                collect_enum_names(item, names);
            }
        }
        TypeRef::Primitive { .. } | TypeRef::Named { .. } => {}
    }
}

/// Renames named inline enums so each maps to its own identifier in `scope`.
/// Targets that emit a declaration per inline enum call this after
/// [`rename_models`] with the same scope.
pub fn rename_inline_enums(
    ir: &mut CoreIr,
    rules: &TypeRules,
    scope: &mut Scope,
    report: &mut Vec<Rename>,
) -> Result<()> {
    let mut found = BTreeSet::new();
    visit_type_refs(ir, &mut |ty| collect_enum_names(ty, &mut found))?;
    let names: Vec<(&str, String)> = found
        .iter()
        .map(|name| (name.as_str(), (rules.identifier)(name)))
        .collect();
    let mut renamed = BTreeMap::new();
    for index in claim_natural(scope, &names) {
        let (name, natural) = &names[index];
        let reserved = scope.is_reserved(natural);
        let identifier = scope.claim_normalized(natural, rules.on_duplicate, rules.identifier);
        report.push(Rename {
            kind: RenameKind::Enum,
            subject: (*name).to_owned(),
            natural: natural.clone(),
            identifier: identifier.clone(),
            reserved,
        });
        renamed.insert((*name).to_owned(), identifier);
    }
    if renamed.is_empty() {
        return Ok(());
    }
    let models = BTreeMap::new();
    visit_type_refs(ir, &mut |ty| rewrite_names(ty, &models, &renamed))
}

// ── Operations ────────────────────────────────────────────────────────────────

/// A name emitted next to an operation's own, such as its raw-response method.
pub struct Helper {
    /// Key under which the name is stored in [`NAMES`].
    pub key: &'static str,
    /// Builds the helper name from the operation's method name.
    pub derive: fn(&str) -> String,
    /// Emitted only for operations with automatic pagination.
    pub paginated_only: bool,
}

/// How a target names the members it emits for operations.
pub struct MemberRules {
    /// The sanitizer the templates apply to an operation name.
    pub identifier: fn(&str) -> String,
    pub helpers: &'static [Helper],
    pub on_reserved: Suffix,
    pub on_duplicate: Suffix,
}

fn names_mut(operation: &mut Operation) -> &mut Map<String, Value> {
    let entry = operation
        .attributes
        .entry(NAMES.into())
        .or_insert_with(|| Value::Object(Map::new()));
    if !entry.is_object() {
        *entry = Value::Object(Map::new());
    }
    entry.as_object_mut().expect("names are an object")
}

fn operation_method(operation: &Operation) -> Option<&str> {
    operation.attributes.get(NAMES)?.get("method")?.as_str()
}

/// The name stored for `key` by [`claim_operations`] and its helpers.
pub fn operation_name<'a>(operation: &'a Value, key: &str) -> Option<&'a str> {
    operation["attributes"][NAMES][key].as_str()
}

/// Claims the method name of each listed operation in `scope` and stores it
/// under `method`. Call [`claim_operation_helpers`] afterwards; anything else
/// that shares the scope and should win over helpers is claimed in between.
pub fn claim_operations(
    operations: &mut [Operation],
    members: &[usize],
    scope: &mut Scope,
    rules: &MemberRules,
    report: &mut Vec<Rename>,
) {
    let mut order = members.to_vec();
    order.sort_by(|&a, &b| {
        (&operations[a].name, &operations[a].id).cmp(&(&operations[b].name, &operations[b].id))
    });
    let names: Vec<(&str, String)> = order
        .iter()
        .map(|&index| {
            let name = operations[index].name.as_str();
            (name, (rules.identifier)(name))
        })
        .collect();
    let pending = claim_natural(scope, &names);
    let mut methods: Vec<String> = names.iter().map(|(_, natural)| natural.clone()).collect();
    for index in pending {
        let (name, natural) = &names[index];
        let reserved = scope.is_reserved(natural);
        let suffix = if reserved {
            rules.on_reserved
        } else {
            rules.on_duplicate
        };
        methods[index] = scope.claim(natural, suffix);
        report.push(Rename {
            kind: RenameKind::Operation,
            subject: (*name).to_owned(),
            natural: natural.clone(),
            identifier: methods[index].clone(),
            reserved,
        });
    }
    for (index, method) in order.into_iter().zip(methods) {
        names_mut(&mut operations[index]).insert("method".into(), Value::String(method));
    }
}

/// Claims the helper names of each listed operation. A helper keeps the name
/// derived from the operation's natural name when that is free; otherwise it
/// follows the operation's emitted name.
pub fn claim_operation_helpers(
    operations: &mut [Operation],
    members: &[usize],
    scope: &mut Scope,
    rules: &MemberRules,
    report: &mut Vec<Rename>,
) {
    let mut order: Vec<(bool, &str, &str, usize)> = members
        .iter()
        .map(|&index| {
            let operation = &operations[index];
            let natural = (rules.identifier)(&operation.name);
            let method = operation_method(operation).unwrap_or(&natural);
            (
                method != natural.as_str(),
                operation.name.as_str(),
                operation.id.as_str(),
                index,
            )
        })
        .collect();
    order.sort();
    let order: Vec<usize> = order.into_iter().map(|entry| entry.3).collect();
    for index in order {
        let natural = (rules.identifier)(&operations[index].name);
        let method = operation_method(&operations[index])
            .unwrap_or(&natural)
            .to_owned();
        let paginated = operations[index].attributes.contains_key(crate::PAGINATION);
        for helper in rules.helpers {
            if helper.paginated_only && !paginated {
                continue;
            }
            let expected = (helper.derive)(&natural);
            let name = if scope.take(&expected) {
                expected.clone()
            } else {
                scope.claim(&(helper.derive)(&method), rules.on_duplicate)
            };
            if name != expected && name != (helper.derive)(&method) {
                report.push(Rename {
                    kind: RenameKind::OperationHelper,
                    subject: format!("{} ({})", operations[index].name, helper.key),
                    natural: expected,
                    identifier: name.clone(),
                    reserved: false,
                });
            }
            names_mut(&mut operations[index]).insert(helper.key.into(), Value::String(name));
        }
    }
}

/// Operation indices per primary tag, in tag order. Untagged operations are
/// returned separately.
pub fn operations_by_tag(operations: &[Operation]) -> (BTreeMap<String, Vec<usize>>, Vec<usize>) {
    let mut tagged: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    let mut untagged = Vec::new();
    for (index, operation) in operations.iter().enumerate() {
        match crate::operation_primary_tag(operation) {
            Some(tag) => tagged.entry(tag).or_default().push(index),
            None => untagged.push(index),
        }
    }
    (tagged, untagged)
}

/// Stores the names a target emits for a tag group on each of its operations.
pub fn set_group(operations: &mut [Operation], members: &[usize], group: &Value) {
    for &index in members {
        operations[index]
            .attributes
            .insert(GROUP.into(), group.clone());
    }
}

// ── Fields ────────────────────────────────────────────────────────────────────

/// How a target names the members it emits for model fields.
pub struct FieldRules {
    /// The sanitizer the templates apply to a field name.
    pub identifier: fn(&str) -> String,
    pub on_reserved: Suffix,
    pub on_duplicate: Suffix,
}

/// Gives every field of `model` its own identifier in `scope`. A field that
/// cannot keep its natural identifier gets the emitted one as [`IDENTIFIER`].
pub fn name_fields(
    model: &mut Model,
    rules: &FieldRules,
    scope: &mut Scope,
    report: &mut Vec<Rename>,
) {
    let names: Vec<(&str, String)> = model
        .fields
        .iter()
        .map(|field| (field.name.as_str(), (rules.identifier)(&field.name)))
        .collect();
    let mut renamed = Vec::new();
    for index in claim_natural(scope, &names) {
        let (name, natural) = &names[index];
        let reserved = scope.is_reserved(natural);
        let suffix = if reserved {
            rules.on_reserved
        } else {
            rules.on_duplicate
        };
        let identifier = scope.claim(natural, suffix);
        report.push(Rename {
            kind: RenameKind::Field,
            subject: format!("{}.{}", original_model_name(model), name),
            natural: natural.clone(),
            identifier: identifier.clone(),
            reserved,
        });
        renamed.push((index, identifier));
    }
    for (index, identifier) in renamed {
        model.fields[index]
            .attributes
            .insert(IDENTIFIER.into(), Value::String(identifier));
    }
}

/// The identifier of a field view: the allocated one, or its natural form.
pub fn field_identifier(field: &Value, natural: impl Fn(&str) -> String) -> String {
    field["attributes"][IDENTIFIER]
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| natural(field["name"].as_str().unwrap_or("")))
}

// ── Enum members ──────────────────────────────────────────────────────────────

/// The constant name a value has on its own, before members are made unique.
pub fn enum_member_name(value: &Value) -> String {
    match value {
        Value::String(text) => {
            let upper = crate::to_screaming_snake_case(text);
            if upper.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                format!("_{upper}")
            } else {
                upper
            }
        }
        Value::Number(number) => {
            let digits: String = number
                .to_string()
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                .collect();
            match digits.strip_prefix('_') {
                Some(rest) => format!("VALUE_NEG_{rest}"),
                None => format!("VALUE_{digits}"),
            }
        }
        Value::Bool(true) => "TRUE".into(),
        Value::Bool(false) => "FALSE".into(),
        _ => "VALUE".into(),
    }
}

/// One distinct constant name per enum value, in value order.
pub fn enum_member_names(values: &[Value]) -> Vec<String> {
    let mut scope = Scope::default();
    values
        .iter()
        .map(|value| scope.claim(&enum_member_name(value), Suffix::SnakeNumber))
        .collect()
}

/// Reports the enum values of `model` whose constant name had to change.
pub fn report_enum_members(model: &Model, report: &mut Vec<Rename>) {
    let Some(values) = model.enum_values() else {
        return;
    };
    for (value, identifier) in values.iter().zip(enum_member_names(values)) {
        let natural = enum_member_name(value);
        if natural != identifier {
            report.push(Rename {
                kind: RenameKind::EnumValue,
                subject: format!("{}.{}", original_model_name(model), value),
                natural,
                identifier,
                reserved: false,
            });
        }
    }
}

// ── Parameters ────────────────────────────────────────────────────────────────

/// Reports the parameters of every operation whose identifier, as computed by
/// the target's operation view, differs from its natural form.
pub fn report_parameters(
    ir: &CoreIr,
    view: impl Fn(&Value) -> Value,
    identifier: impl Fn(&Value) -> Option<String>,
    natural: impl Fn(&str) -> String,
    reserved: &[&str],
    report: &mut Vec<Rename>,
) -> Result<()> {
    for operation in &ir.operations {
        let view = view(&serde_json::to_value(operation)?);
        for parameter in view["params"].as_array().into_iter().flatten() {
            let name = parameter["name"].as_str().unwrap_or("");
            let natural = natural(name);
            let Some(identifier) = identifier(parameter) else {
                continue;
            };
            if identifier != natural {
                report.push(Rename {
                    kind: RenameKind::Parameter,
                    subject: format!("{}({})", operation.name, name),
                    reserved: reserved.contains(&natural.as_str()),
                    natural,
                    identifier,
                });
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
