//! Identifier allocation for the Nushell SDK.
//!
//! A flag's name is its variable's name, so generated locals give way to
//! parameters instead of the other way round. Commands share one namespace
//! with the builtins the generated code calls; redefining one of those would
//! silently redirect that code.

use std::collections::BTreeMap;

use anyhow::Result;
use arvalez_ir::CoreIr;
use arvalez_target_core::{
    FieldRules, Helper, MemberRules, NAMES, Rename, Scope, Suffix, TargetNames, TypeRules,
    claim_operation_helpers, claim_operations, name_fields, operations_by_tag, rename_models,
    report_parameters,
};
use serde_json::Value;

use crate::{
    TargetConfig, operation_command, operation_view, sanitize_command, sanitize_variable,
    variable_name,
};

/// Commands the generated code calls, parser keywords, the names of the
/// generated modules, and the pagination helpers. Subcommands are listed in
/// full; an operation grouped under `http` must not become `http get`.
/// `table` and `term size` are what Nushell's own output hook calls: a command
/// with one of those names breaks every result printed after the import.
const RESERVED_COMMANDS: &[&str] = &[
    "alias",
    "and",
    "append",
    "arvalez-pagination-pages",
    "arvalez-pagination-value",
    "break",
    "catch",
    "client",
    "columns",
    "const",
    "continue",
    "def",
    "describe",
    "do",
    "each",
    "else",
    "error",
    "error make",
    "export",
    "extern",
    "for",
    "from",
    "from json",
    "generate",
    "get",
    "hide",
    "http",
    "http delete",
    "http get",
    "http patch",
    "http post",
    "http put",
    "if",
    "in",
    "insert",
    "into",
    "into int",
    "into string",
    "is-empty",
    "is-not-empty",
    "length",
    "let",
    "loop",
    "main",
    "match",
    "models",
    "module",
    "mut",
    "not",
    "or",
    "overlay",
    "reduce",
    "return",
    "source",
    "str",
    "str join",
    "str starts-with",
    "table",
    "term",
    "term size",
    "try",
    "url",
    "url encode",
    "use",
    "while",
];

/// Variables Nushell defines itself, and the flags every command declares.
pub(crate) const RESERVED_VARIABLES: &[&str] = &["in", "env", "nu", "base_url", "body"];

/// Variables Nushell defines itself. Record constructors declare nothing else.
const RESERVED_FIELDS: &[&str] = &["in", "env", "nu"];

const TYPES: TypeRules = TypeRules {
    identifier: sanitize_command,
    on_reserved: Suffix::KebabNumber,
    on_duplicate: Suffix::KebabNumber,
};

const OPERATIONS: MemberRules = MemberRules {
    identifier: operation_command,
    helpers: &[
        Helper { key: "paginator", derive: |name| format!("{name}-paginator"), paginated_only: true },
        Helper { key: "collect", derive: |name| format!("{name}-collect"), paginated_only: true },
    ],
    on_reserved: Suffix::KebabNumber,
    on_duplicate: Suffix::KebabNumber,
};

const FIELDS: FieldRules = FieldRules {
    identifier: sanitize_variable,
    on_reserved: Suffix::Underscore,
    on_duplicate: Suffix::SnakeNumber,
};

pub struct Names {
    group_by_tag: bool,
}

pub fn names(config: &TargetConfig) -> Names {
    Names { group_by_tag: config.group_by_tag }
}

impl TargetNames for Names {
    fn resolve(&self, ir: &mut CoreIr, report: &mut Vec<Rename>) -> Result<()> {
        let operations = &mut ir.operations;
        let mut commands = Scope::new(RESERVED_COMMANDS.iter().copied());
        let (tagged, untagged) = if self.group_by_tag {
            operations_by_tag(operations)
        } else {
            (BTreeMap::new(), (0..operations.len()).collect())
        };
        claim_operations(operations, &untagged, &mut commands, &OPERATIONS, report);
        claim_operation_helpers(operations, &untagged, &mut commands, &OPERATIONS, report);

        // Grouped operations are subcommands of their tag. Tags that spell the
        // same command prefix share one group, which keeps its members apart.
        let mut groups: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (tag, members) in tagged {
            groups.entry(sanitize_command(&tag)).or_default().extend(members);
        }
        for (prefix, members) in groups {
            let start = format!("{prefix} ");
            let mut subcommands = Scope::new(
                RESERVED_COMMANDS.iter().filter_map(|command| command.strip_prefix(&start)),
            );
            claim_operations(operations, &members, &mut subcommands, &OPERATIONS, report);
            claim_operation_helpers(operations, &members, &mut subcommands, &OPERATIONS, report);
            for index in members {
                if let Some(Value::Object(names)) = operations[index].attributes.get_mut(NAMES) {
                    for name in names.values_mut() {
                        *name = Value::String(format!("{start}{}", name.as_str().unwrap_or("")));
                    }
                }
            }
        }

        // `make-<model>` lives next to the operation commands once both
        // modules are re-exported, so a model gives way to `make-...` commands.
        let constructors: Vec<String> = commands
            .names()
            .filter_map(|command| command.strip_prefix("make-").map(str::to_owned))
            .collect();
        rename_models(ir, &TYPES, &mut Scope::new(constructors), report)?;
        for model in &mut ir.models {
            let mut scope = Scope::new(RESERVED_FIELDS.iter().copied());
            name_fields(model, &FIELDS, &mut scope, report);
        }
        report_parameters(
            ir,
            operation_view,
            |parameter| parameter["identifier"].as_str().map(str::to_owned),
            variable_name,
            RESERVED_VARIABLES,
            report,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::RESERVED_COMMANDS;
    use crate::TEMPLATES;

    /// Removes Tera tags, so only Nushell source is left.
    fn nushell_source(template: &str) -> String {
        let mut source = String::new();
        let mut rest = template;
        while let Some(start) = rest.find('{') {
            let close = match rest.as_bytes().get(start + 1) {
                Some(b'{') => "}}",
                Some(b'%') => "%}",
                Some(b'#') => "#}",
                _ => {
                    // A Nushell block or record.
                    source.push_str(&rest[..=start]);
                    rest = &rest[start + 1..];
                    continue;
                }
            };
            source.push_str(&rest[..start]);
            // A placeholder stands for a value; keep the words apart.
            source.push('_');
            let end = rest[start..].find(close).map_or(rest.len(), |at| start + at + 2);
            rest = &rest[end..];
        }
        source.push_str(rest);
        source
    }

    /// A specification operation named like a command the generated code
    /// pipes into would replace that command inside the generated module, and
    /// Nushell accepts that silently. Every such command must be reserved.
    #[test]
    fn every_command_the_templates_pipe_into_is_reserved() {
        let mut called = std::collections::BTreeSet::new();
        for (name, template) in TEMPLATES.iter().filter(|(name, _)| name.ends_with(".nu.tera")) {
            let source = nushell_source(template);
            let mut rest = source.as_str();
            while let Some(at) = rest.find('|') {
                let before = rest[..at].trim_end();
                rest = &rest[at + 1..];
                // `{|item| ...}` declares closure parameters, not a pipeline.
                if before.ends_with('{') {
                    rest = rest.find('|').map_or("", |end| &rest[end + 1..]);
                    continue;
                }
                let command: Vec<&str> = rest
                    .split(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == ' '))
                    .next()
                    .unwrap_or("")
                    .split_whitespace()
                    .take_while(|word| word.starts_with(|c: char| c.is_ascii_lowercase()))
                    .collect();
                assert!(!command.is_empty(), "{name}: nothing after a pipe near {before:?}");
                called.insert(command[0].to_owned());
                if command.len() > 1 {
                    called.insert(command[..2].join(" "));
                }
            }
        }
        // A second word is a subcommand only after these; elsewhere it is an
        // argument (`get $token`, `append $value`).
        let parents = ["error", "from", "http", "into", "str", "url"];
        for command in &called {
            let subcommand = command.split_once(' ');
            if subcommand.is_some_and(|(parent, _)| !parents.contains(&parent)) {
                continue;
            }
            assert!(
                RESERVED_COMMANDS.contains(&command.as_str()),
                "`{command}` is called by a template but not reserved"
            );
        }
        for command in ["append", "each", "from json", "get", "into string", "is-not-empty", "url encode"] {
            assert!(called.contains(command), "the scan no longer finds `{command}`");
        }
        // Called at the start of a statement rather than after a pipe.
        for command in ["http get", "http delete", "error make", "generate", "do", "table"] {
            assert!(RESERVED_COMMANDS.contains(&command), "`{command}` must stay reserved");
        }
    }

    fn colliding_ir() -> arvalez_ir::CoreIr {
        use serde_json::json;
        let string = json!({"kind": "primitive", "name": "string"});
        let operation = |name: &str, tag: &str, params: &[(&str, &str)]| json!({
            "id": format!("operation.{name}"), "name": name, "method": "get", "path": "/things/{path}",
            "params": params.iter().map(|(name, location)| json!({
                "name": name, "location": location, "type_ref": string, "required": *location == "path",
            })).collect::<Vec<_>>(),
            "responses": [{"status": "200", "media_type": "application/json", "type_ref": string}],
            "attributes": {"tags": [tag]},
        });
        serde_json::from_value(json!({
            "models": [
                {"id": "model.thing", "name": "thing", "kind": "object", "fields": [
                    {"name": "env", "type_ref": string},
                    {"name": "userId", "type_ref": string, "optional": true},
                    {"name": "user_id", "type_ref": string, "optional": true},
                ]},
                {"id": "model.Thing", "name": "Thing", "kind": "object", "fields": []},
            ],
            "operations": [
                operation("append", "http", &[("path", "path"), ("path", "query"), ("env", "query"), ("base_url", "query"), ("let", "query"), ("headers", "header")]),
                operation("get", "http", &[("path", "path")]),
                operation("getThing", "things", &[("path", "path")]),
                operation("get_thing", "things", &[("path", "path")]),
                operation("makeThing", "things", &[("path", "path")]),
                operation("1", "things", &[("path", "path")]),
            ],
        })).unwrap()
    }

    fn generated(group_by_tag: bool) -> (String, Vec<String>) {
        let config = crate::TargetConfig { group_by_tag, ..Default::default() };
        let common = arvalez_target_core::CommonConfig::default();
        let (files, renames) = crate::generate_with_renames(&colliding_ir(), None, &common, &config).unwrap();
        let text = files.iter().map(|file| file.contents.as_str()).collect::<Vec<_>>().join("\n");
        (text, renames.iter().map(|rename| format!("{} -> {}", rename.subject, rename.identifier)).collect())
    }

    #[test]
    fn specification_names_never_collide_with_the_runtime_or_each_other() {
        let (text, renames) = generated(false);
        for expected in [
            // Builtins the generated code calls keep their names.
            "export def \"append-2\" [",
            "export def \"get-2\" [",
            "export def \"get-thing\" [",
            "export def \"get-thing-2\" [",
            // Nushell would read a bare `1` as a number.
            "export def \"op-1\" [",
            // A flag's name is its variable's name, so the body's locals give way.
            "    path: string\n",
            "    --path-2: string\n",
            "    --let: string\n",
            "    --headers: string\n",
            "    let path_ = $\"/things/($path)\"",
            "    mut headers_ = {}",
            "$headers_ | insert \"headers\" $headers",
            "(\"path\" ++ \"=\" ++ ($path_2 | into string | url encode --all))",
            // `$env` is Nushell's own, and `--base-url` is the command's own flag.
            "    --env-2: string\n",
            "    --base-url: string = \"\"\n",
            "    --base-url-2: string\n",
            // A model's constructor gives way to an operation with the same command.
            "export def \"make-thing\" [\n    path: string",
            "export def \"make-thing-2\" [\n    env_: string",
            "export def \"make-thing-3\" [\n]",
            "    --user_id: string\n",
            "    --user_id_2: string\n",
        ] {
            assert!(text.contains(expected), "missing {expected:?} in:\n{text}");
        }
        assert_eq!(renames, [
            "append -> append-2",
            "get -> get-2",
            "get_thing -> get-thing-2",
            "thing -> thing-2",
            "Thing -> thing-3",
            "thing.env -> env_",
            "thing.userId -> user_id_2",
            "append(path) -> path_2",
            "append(env) -> env_2",
            "append(base_url) -> base_url_2",
        ]);

        // Grouped under `http`, an operation must not become `http get`.
        let (text, _) = generated(true);
        for expected in ["export def \"http get-2\" [", "export def \"http append\" [", "export def \"things make-thing\" ["] {
            assert!(text.contains(expected), "missing {expected:?} in:\n{text}");
        }
    }
}
