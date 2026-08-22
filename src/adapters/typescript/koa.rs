use std::collections::{BTreeMap, BTreeSet};

use tree_sitter::Node;

use crate::{
    adapters::{AdapterContext, FactIdAllocator, FrameworkAdapter},
    diagnostics::Diagnostic,
    facts::{
        Confidence, DescriptionFact, ExtractionFact, MiddlewareFact, ParameterFact,
        ParameterLocation, RequestBodyFact, ResponseFact, ResponseHeaderFact, RouteConstraintFact,
        RouteConstraintKind, RouteFact, SchemaFact, SchemaFactShape, SchemaPropertyFact,
        SchemaRefFact, SecurityFact, SecuritySchemeFact, SourceSpan, node_text,
    },
    parser::ParsedFile,
    workspace::Language,
};

const ADAPTER_ID: &str = "typescript/koa";
use super::{
    anonymous_handler_name, has_template_substitution, join_paths, schema_from_js_value,
    string_content, template_literal,
};
const ALL_METHODS: &[&str] = &[
    "get", "post", "put", "patch", "delete", "options", "head", "all",
];

pub struct KoaAdapter;

impl FrameworkAdapter for KoaAdapter {
    fn id(&self) -> &'static str {
        ADAPTER_ID
    }
    fn language(&self) -> Language {
        Language::TypeScript
    }
    fn framework(&self) -> &'static str {
        "koa"
    }

    fn matches(&self, context: &AdapterContext<'_>) -> bool {
        context
            .parsed_files
            .iter()
            .any(|f| f.source_file.language == Language::TypeScript && uses_koa(&f.source))
    }

    fn extract(
        &self,
        context: &AdapterContext<'_>,
        facts: &mut Vec<ExtractionFact>,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        let ts_files: Vec<&ParsedFile> = context
            .parsed_files
            .iter()
            .filter(|f| f.source_file.language == Language::TypeScript)
            .collect();

        let modules = build_module_index(&ts_files);
        let schema_names = collect_schema_names(&ts_files);
        let prefixes = build_router_prefixes(&ts_files, &modules);
        let router_middlewares = build_router_middlewares(&ts_files, &prefixes);
        let mut allocator = FactIdAllocator::new(facts.len());

        // Named TypeScript schemas come from every parsed file, including
        // model modules that never import koa.
        for file in &ts_files {
            emit_named_schemas(file, &schema_names, &mut allocator, facts);
        }
        for file in &ts_files {
            if !uses_koa(&file.source) {
                continue;
            }
            extract_file(
                file,
                &prefixes,
                &router_middlewares,
                &schema_names,
                &mut allocator,
                facts,
                diagnostics,
            );
        }
    }
}

fn uses_koa(source: &str) -> bool {
    source.contains("@koa/router")
        || source.contains("from 'koa'")
        || source.contains("from \"koa\"")
        || source.contains("require('koa')")
        || source.contains("require(\"koa\")")
}

// ---------------------------------------------------------------------------
// Router prefix tracking (mounted routers)
// ---------------------------------------------------------------------------

fn build_router_prefixes(files: &[&ParsedFile], modules: &ModuleIndex) -> BTreeMap<String, String> {
    let mut prefix_parts: BTreeMap<String, Vec<(usize, String)>> = BTreeMap::new();
    let mut router_vars: BTreeSet<String> = BTreeSet::new();

    // First pass: register every koa app/router variable so imported mount
    // targets can be resolved against the full set.
    for file in files {
        let source = &file.source;
        for_each_node(file, |node| {
            if node.kind() != "variable_declarator" {
                return;
            }
            if let (Some(name), Some(value)) = (
                node.child_by_field_name("name"),
                node.child_by_field_name("value"),
            ) && name.kind() == "identifier"
                && is_koa_app_or_router(value, source)
            {
                let name = node_text(source, name).to_string();
                prefix_parts.entry(name.clone()).or_default();
                router_vars.insert(name);
            }
        });
    }

    // Second pass: collect `router.prefix('/p')` calls and mounts. Prefixes
    // accumulate per router in source order; mounts resolve their target
    // through the module import/export table when not a local variable.
    let mut mounts: Vec<(String, String, String)> = Vec::new();
    for file in files {
        let source = &file.source;
        let rel = file.source_file.relative_path.clone();
        for_each_node(file, |node| {
            if node.kind() != "call_expression" {
                return;
            }
            if let Some((router, prefix_node)) = as_prefix_call(node, source) {
                if router_vars.contains(&router)
                    && let Some(prefix) = string_content(prefix_node, source)
                {
                    prefix_parts
                        .entry(router)
                        .or_default()
                        .push((prefix_node.start_byte(), prefix));
                }
                return;
            }
            if let Some((source_var, prefix, target_ident)) = as_mount(node, source) {
                let target = resolve_router_variable(&rel, &target_ident, &router_vars, modules)
                    .unwrap_or(target_ident);
                mounts.push((source_var, prefix, target));
            }
        });
    }
    // A router's own `prefix()` calls and the prefix it inherits through
    // mounts compose independently: a child mounted under a parent keeps its
    // own prefix on top of the inherited one.
    let mut own_prefixes: BTreeMap<String, String> = BTreeMap::new();
    for (router, mut parts) in prefix_parts {
        parts.sort_by_key(|(byte, _)| *byte);
        let mut path = String::new();
        for (_, part) in parts {
            path = join_paths(&path, &part);
        }
        own_prefixes.insert(router, path);
    }

    // Inherited prefixes propagate through mount chains until stable.
    let mut inherited: BTreeMap<String, String> = BTreeMap::new();
    for _ in 0..16 {
        let mut changed = false;
        for (source_var, prefix, target) in mounts.iter() {
            // The parent's effective prefix (own + inherited) scopes the
            // mount prefix; a self-mount cannot converge and is skipped.
            if source_var == target {
                continue;
            }
            let source_full = join_paths(
                inherited.get(source_var).map(String::as_str).unwrap_or(""),
                own_prefixes
                    .get(source_var)
                    .map(String::as_str)
                    .unwrap_or(""),
            );
            let composed = join_paths(&source_full, prefix);
            if inherited.get(target) != Some(&composed) && !composed.is_empty() {
                inherited.insert(target.clone(), composed);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    // Every registered app/router yields an entry, own + inherited.
    let mut prefixes: BTreeMap<String, String> = BTreeMap::new();
    for name in &router_vars {
        let combined = join_paths(
            inherited.get(name).map(String::as_str).unwrap_or(""),
            own_prefixes.get(name).map(String::as_str).unwrap_or(""),
        );
        prefixes.insert(name.clone(), combined);
    }
    prefixes
}

/// A router-level middleware registration: its display name and source span.
struct MiddlewareEvidence {
    name: String,
    span: SourceSpan,
}

/// Collects `router.use(middleware)` registrations for every known Koa
/// app/router variable. Router mounts (`use('/p', router.routes())`) and the
/// paired `allowedMethods()` calls are excluded; string arguments scope the
/// registration and carry no middleware name, so they are skipped. Each list
/// is sorted by source position for deterministic ordering.
fn build_router_middlewares(
    files: &[&ParsedFile],
    routers: &BTreeMap<String, String>,
) -> BTreeMap<String, Vec<MiddlewareEvidence>> {
    let mut collected: BTreeMap<String, Vec<(usize, MiddlewareEvidence)>> = BTreeMap::new();

    for file in files {
        let source = &file.source;
        let rel = file.source_file.relative_path.clone();
        for_each_node(file, |node| {
            if node.kind() != "call_expression" {
                return;
            }
            let Some(fn_node) = node.child_by_field_name("function") else {
                return;
            };
            if fn_node.kind() != "member_expression" {
                return;
            }
            let Some(property) = fn_node.child_by_field_name("property") else {
                return;
            };
            if property.kind() != "property_identifier" || node_text(source, property) != "use" {
                return;
            }
            let Some(object) = fn_node.child_by_field_name("object") else {
                return;
            };
            if object.kind() != "identifier" {
                return;
            }
            let router = node_text(source, object).to_string();
            if !routers.contains_key(&router) {
                return;
            }
            let Some(args_node) = node.child_by_field_name("arguments") else {
                return;
            };
            for arg in real_arguments(args_node) {
                if is_routes_method_call(arg, source) {
                    continue;
                }
                let name = match arg.kind() {
                    "identifier" => node_text(source, arg).to_string(),
                    "call_expression" => node_text(source, arg).to_string(),
                    _ => continue,
                };
                let span = SourceSpan::from_node(rel.clone(), arg, "koa_router_middleware");
                collected
                    .entry(router.clone())
                    .or_default()
                    .push((arg.start_byte(), MiddlewareEvidence { name, span }));
            }
        });
    }

    collected
        .into_iter()
        .map(|(router, mut list)| {
            list.sort_by_key(|(byte, _)| *byte);
            (
                router,
                list.into_iter().map(|(_, evidence)| evidence).collect(),
            )
        })
        .collect()
}

/// True when the expression is a `x.routes()` / `x.allowedMethods()` call —
/// the wiring of a router into an app or parent router, not middleware.
fn is_routes_method_call(node: Node, source: &str) -> bool {
    if node.kind() != "call_expression" {
        return false;
    }
    let fn_node = match node.child_by_field_name("function") {
        Some(f) => f,
        None => return false,
    };
    if fn_node.kind() != "member_expression" {
        return false;
    }
    let property = fn_node
        .child_by_field_name("property")
        .map(|p| node_text(source, p).to_string());
    matches!(property.as_deref(), Some("routes") | Some("allowedMethods"))
}

fn is_koa_app_or_router(value: Node, source: &str) -> bool {
    if value.kind() != "new_expression" {
        return false;
    }
    let Some(constructor) = value.child_by_field_name("constructor") else {
        return false;
    };
    let name = match constructor.kind() {
        "identifier" => node_text(source, constructor).to_string(),
        "member_expression" => constructor
            .child_by_field_name("property")
            .map(|p| node_text(source, p).to_string())
            .unwrap_or_default(),
        _ => String::new(),
    };
    matches!(name.as_str(), "Router" | "Koa" | "Application")
}

/// `router.prefix('/p')` on a plain router variable.
fn as_prefix_call<'a>(node: Node<'a>, source: &str) -> Option<(String, Node<'a>)> {
    let fn_node = node.child_by_field_name("function")?;
    if fn_node.kind() != "member_expression" {
        return None;
    }
    let property = fn_node.child_by_field_name("property")?;
    if property.kind() != "property_identifier" || node_text(source, property) != "prefix" {
        return None;
    }
    let object = fn_node.child_by_field_name("object")?;
    if object.kind() != "identifier" {
        return None;
    }
    let args = node.child_by_field_name("arguments")?;
    let first = first_argument(args)?;
    Some((node_text(source, object).to_string(), first))
}

/// A router mount: `app.use(router.routes())` (no prefix) or
/// `parent.use('/p', child.routes())` (path-prefixed nested mount).
fn as_mount(node: Node, source: &str) -> Option<(String, String, String)> {
    let fn_node = node.child_by_field_name("function")?;
    if fn_node.kind() != "member_expression" {
        return None;
    }
    let property = fn_node.child_by_field_name("property")?;
    if property.kind() != "property_identifier" || node_text(source, property) != "use" {
        return None;
    }
    let object = fn_node.child_by_field_name("object")?;
    if object.kind() != "identifier" {
        return None;
    }
    let source_var = node_text(source, object).to_string();

    let args = node.child_by_field_name("arguments")?;
    let mut prefix = String::new();
    let mut target = None;
    for arg in real_arguments(args) {
        if is_routes_method_call(arg, source) {
            let call = arg.child_by_field_name("function")?;
            let inner = call.child_by_field_name("object")?;
            if inner.kind() != "identifier" {
                return None;
            }
            target = Some(node_text(source, inner).to_string());
        } else if arg.kind() == "string" && target.is_none() {
            prefix = string_content(arg, source).unwrap_or_default();
        }
    }
    let target = target?;
    Some((source_var, prefix, target))
}

// ---------------------------------------------------------------------------
// Cross-file import/export index
// ---------------------------------------------------------------------------

/// A single binding introduced by an `import` or `require`.
struct ModuleImport {
    local: String,
    module: String,
    imported: ImportedSymbol,
}

enum ImportedSymbol {
    Default,
    Named(String),
}

#[derive(Default)]
struct ModuleIndex {
    /// relative path -> (exported name -> local variable name)
    exports: BTreeMap<String, BTreeMap<String, String>>,
    /// relative path -> local variable name bound by `export default`
    defaults: BTreeMap<String, String>,
    /// relative path -> import bindings in source order
    imports: BTreeMap<String, Vec<ModuleImport>>,
}

/// Builds the import/export table across all parsed TypeScript files.
fn build_module_index(files: &[&ParsedFile]) -> ModuleIndex {
    let mut index = ModuleIndex::default();
    for file in files {
        let source = &file.source;
        let rel = file.source_file.relative_path.clone();
        for_each_node(file, |node| match node.kind() {
            "import_statement" => collect_import_statement(node, source, &rel, &mut index),
            "variable_declarator" => {
                collect_require_declarator(node, source, &rel, &mut index);
            }
            "export_statement" => collect_export_statement(node, source, &rel, &mut index),
            _ => {}
        });
    }
    index
}

fn collect_import_statement(node: Node, source: &str, rel: &str, index: &mut ModuleIndex) {
    let module = node
        .children(&mut node.walk())
        .find(|c| c.kind() == "string")
        .and_then(|c| string_content(c, source));
    let Some(module) = module else {
        return;
    };
    let clause = node
        .children(&mut node.walk())
        .find(|c| c.kind() == "import_clause");
    let Some(clause) = clause else {
        return;
    };
    for child in clause.children(&mut clause.walk()) {
        match child.kind() {
            // default import: `import x from './y'`
            "identifier" => index
                .imports
                .entry(rel.to_string())
                .or_default()
                .push(ModuleImport {
                    local: node_text(source, child).to_string(),
                    module: module.clone(),
                    imported: ImportedSymbol::Default,
                }),
            "named_imports" => {
                for specifier in child.children(&mut child.walk()) {
                    if specifier.kind() != "import_specifier" {
                        continue;
                    }
                    let names: Vec<Node> = specifier
                        .children(&mut specifier.walk())
                        .filter(|c| c.is_named())
                        .collect();
                    // [name] or [name, alias]
                    let Some(imported) = names.first() else {
                        continue;
                    };
                    let imported_name = strip_type_prefix(node_text(source, *imported));
                    let local = names
                        .get(1)
                        .map(|a| strip_type_prefix(node_text(source, *a)))
                        .unwrap_or_else(|| imported_name.clone());
                    index
                        .imports
                        .entry(rel.to_string())
                        .or_default()
                        .push(ModuleImport {
                            local,
                            module: module.clone(),
                            imported: ImportedSymbol::Named(imported_name),
                        });
                }
            }
            _ => {}
        }
    }
}

/// CommonJS form: `const x = require('./y')` and destructured variants.
fn collect_require_declarator(node: Node, source: &str, rel: &str, index: &mut ModuleIndex) {
    let Some(value) = node.child_by_field_name("value") else {
        return;
    };
    if value.kind() != "call_expression" {
        return;
    }
    let callee = value.child_by_field_name("function");
    let is_require =
        callee.is_some_and(|c| c.kind() == "identifier" && node_text(source, c) == "require");
    if !is_require {
        return;
    }
    let module = value
        .child_by_field_name("arguments")
        .and_then(|args| first_argument(args))
        .and_then(|arg| string_content(arg, source));
    let Some(module) = module else {
        return;
    };
    let Some(name) = node.child_by_field_name("name") else {
        return;
    };
    let entry = |local: String, imported| ModuleImport {
        local,
        module: module.clone(),
        imported,
    };
    match name.kind() {
        "identifier" => index
            .imports
            .entry(rel.to_string())
            .or_default()
            .push(entry(
                node_text(source, name).to_string(),
                ImportedSymbol::Default,
            )),
        "object_pattern" => {
            for child in name.children(&mut name.walk()) {
                match child.kind() {
                    "shorthand_property_identifier_pattern" => {
                        let key = node_text(source, child).to_string();
                        index
                            .imports
                            .entry(rel.to_string())
                            .or_default()
                            .push(entry(key.clone(), ImportedSymbol::Named(key)));
                    }
                    "pair_pattern" => {
                        let parts: Vec<Node> = child
                            .children(&mut child.walk())
                            .filter(|c| c.is_named())
                            .collect();
                        if let (Some(key), Some(value)) = (parts.first(), parts.get(1)) {
                            index
                                .imports
                                .entry(rel.to_string())
                                .or_default()
                                .push(entry(
                                    strip_type_prefix(node_text(source, *value)),
                                    ImportedSymbol::Named(strip_type_prefix(node_text(
                                        source, *key,
                                    ))),
                                ));
                        }
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
}

fn collect_export_statement(node: Node, source: &str, rel: &str, index: &mut ModuleIndex) {
    let mut cursor = node.walk();
    let mut children = node.children(&mut cursor);
    let mut has_default = false;
    let mut inner: Option<Node> = None;
    for child in children.by_ref() {
        if child.kind() == "default" {
            has_default = true;
        } else if child.is_named() && child.kind() != "export_clause" {
            inner = Some(child);
        }
        if child.kind() == "export_clause" {
            // `export { a }` / `export { a as b }`
            for specifier in child.children(&mut child.walk()) {
                if specifier.kind() != "export_specifier" {
                    continue;
                }
                let parts: Vec<Node> = specifier
                    .children(&mut specifier.walk())
                    .filter(|c| c.is_named())
                    .collect();
                if let Some(local) = parts.first() {
                    let exported = parts
                        .get(1)
                        .map(|e| node_text(source, *e).to_string())
                        .unwrap_or_else(|| node_text(source, *local).to_string());
                    index
                        .exports
                        .entry(rel.to_string())
                        .or_default()
                        .insert(exported, node_text(source, *local).to_string());
                }
            }
        }
    }
    if !has_default {
        // `export const X = ...` / `export function f(...)`: the declared
        // name is both the export name and the local name.
        if let Some(decl) = inner {
            if matches!(decl.kind(), "lexical_declaration" | "variable_declaration") {
                for declarator in decl.children(&mut decl.walk()) {
                    if declarator.kind() == "variable_declarator"
                        && let Some(name) = declarator.child_by_field_name("name")
                        && name.kind() == "identifier"
                    {
                        let name = node_text(source, name).to_string();
                        index
                            .exports
                            .entry(rel.to_string())
                            .or_default()
                            .insert(name.clone(), name);
                    }
                }
            } else if matches!(decl.kind(), "class_declaration" | "function_declaration")
                && let Some(name) = decl.child_by_field_name("name")
            {
                let name = node_text(source, name).to_string();
                index
                    .exports
                    .entry(rel.to_string())
                    .or_default()
                    .insert(name.clone(), name);
            }
        }
        return;
    }
    // `export default <expr>`: only identifier expressions resolve to a
    // local router variable.
    if let Some(expr) = inner
        && expr.kind() == "identifier"
    {
        index
            .defaults
            .insert(rel.to_string(), node_text(source, expr).to_string());
    }
}

/// Resolves a mount target identifier to the variable name of the koa
/// app/router it refers to, following `import` / `require` bindings through
/// the export tables of other modules. Local variables win unchanged.
fn resolve_router_variable(
    file_rel: &str,
    ident: &str,
    router_vars: &BTreeSet<String>,
    index: &ModuleIndex,
) -> Option<String> {
    if router_vars.contains(ident) {
        return Some(ident.to_string());
    }
    let imports = index.imports.get(file_rel)?;
    let binding = imports.iter().find(|i| i.local == ident)?;
    let module_path = resolve_specifier(file_rel, &binding.module, index)?;
    let local = match &binding.imported {
        ImportedSymbol::Default => index.defaults.get(&module_path)?.clone(),
        ImportedSymbol::Named(name) => index.exports.get(&module_path)?.get(name)?.clone(),
    };
    router_vars.contains(&local).then_some(local)
}

/// Resolves a relative import specifier against the importing file's
/// directory, trying the bare path, `.ts`, and `/index.ts` variants.
fn resolve_specifier(from_rel: &str, specifier: &str, index: &ModuleIndex) -> Option<String> {
    if !specifier.starts_with('.') {
        return None;
    }
    let mut dir_parts: Vec<&str> = from_rel.split('/').collect();
    dir_parts.pop();
    let joined = format!("{}/{specifier}", dir_parts.join("/"));
    let normalized = normalize_relative_path(&joined)?;
    #[allow(clippy::manual_find)]
    for candidate in [
        normalized.clone(),
        format!("{normalized}.ts"),
        format!("{normalized}/index.ts"),
    ] {
        if index.exports.contains_key(&candidate)
            || index.defaults.contains_key(&candidate)
            || index.imports.contains_key(&candidate)
        {
            return Some(candidate);
        }
    }
    None
}

/// Collapses `.` and `..` segments in a '/'-separated path lexically.
fn normalize_relative_path(path: &str) -> Option<String> {
    let mut stack: Vec<&str> = Vec::new();
    for segment in path.split('/') {
        match segment {
            "." => {}
            ".." => {
                stack.pop()?;
            }
            "" => {}
            other => stack.push(other),
        }
    }
    Some(stack.join("/"))
}

/// Drops a leading `type` keyword recorded inside import/export specifiers
/// (`import { type User } from ...`). The grammar keeps it as a sibling
/// token; named-children extraction can surface it as part of a name.
fn strip_type_prefix(name: &str) -> String {
    name.strip_prefix("type ").unwrap_or(name).to_string()
}

// ---------------------------------------------------------------------------
// Named component schemas from TypeScript declarations
// ---------------------------------------------------------------------------

/// Collects every declared interface / object type-alias name across all
/// parsed files; these become `components.schemas` entries and the set of
/// names that resolve to `$ref`s in handler annotations.
fn collect_schema_names(files: &[&ParsedFile]) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for file in files {
        let source = &file.source;
        for_each_node(file, |node| {
            let name_node = match node.kind() {
                "interface_declaration" => node.child_by_field_name("name"),
                "type_alias_declaration" => node.child_by_field_name("name"),
                _ => None,
            };
            if let Some(name_node) = name_node
                && is_named_object_shape(node)
            {
                names.insert(node_text(source, name_node).to_string());
            }
        });
    }
    names
}

/// True when the declaration's shape is an object type (directly for
/// interfaces, via the alias value for `type X = { ... }`).
fn is_named_object_shape(decl: Node) -> bool {
    match decl.kind() {
        "interface_declaration" => decl.child_by_field_name("body").is_some(),
        "type_alias_declaration" => decl
            .child_by_field_name("value")
            .is_some_and(|v| v.kind() == "object_type"),
        _ => false,
    }
}

fn object_type_of<'a>(decl: Node<'a>) -> Option<Node<'a>> {
    match decl.kind() {
        "interface_declaration" => decl.child_by_field_name("body"),
        "type_alias_declaration" => {
            Some(decl.child_by_field_name("value")?).filter(|v| v.kind() == "object_type")
        }
        _ => None,
    }
}

/// Emits one SchemaFact per interface / object type alias in the file.
fn emit_named_schemas(
    file: &ParsedFile,
    schema_names: &BTreeSet<String>,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
) {
    let source = &file.source;
    let rel = file.source_file.relative_path.clone();
    for_each_node(file, |node| {
        let reason = match node.kind() {
            "interface_declaration" => "typescript_interface_declaration",
            "type_alias_declaration" => "typescript_type_alias",
            _ => return,
        };
        if !is_named_object_shape(node) {
            return;
        }
        let Some(name) = node.child_by_field_name("name") else {
            return;
        };
        let Some(body) = object_type_of(node) else {
            return;
        };
        let mut properties = BTreeMap::new();
        let mut required: Vec<String> = Vec::new();
        for member in body.children(&mut body.walk()) {
            if member.kind() != "property_signature" {
                continue;
            }
            let Some(prop) = member.child_by_field_name("name") else {
                continue;
            };
            if prop.kind() != "property_identifier" {
                continue;
            }
            let prop_name = node_text(source, prop).to_string();
            let optional = has_optional_marker(member);
            let schema = annotation_type_of(member)
                .map(|ty| ts_type_schema(ty, source, schema_names))
                .unwrap_or(SchemaRefFact::Unknown);
            if !optional {
                required.push(prop_name.clone());
            }
            properties.insert(
                prop_name,
                SchemaPropertyFact {
                    schema,
                    required: !optional,
                    source_span: SourceSpan::from_node(rel.clone(), member, "koa_ts_property"),
                },
            );
        }
        facts.push(ExtractionFact::Schema(SchemaFact {
            schema_version: 1,
            id: allocator.next_id("schema"),
            adapter_id: ADAPTER_ID.to_string(),
            name: node_text(source, name).to_string(),
            schema: SchemaFactShape::Object {
                properties,
                required,
            },
            confidence: Confidence::Inferred,
            source_span: SourceSpan::from_node(rel.clone(), node, reason),
            extraction_reason: reason.to_string(),
        }));
    });
}

/// Maps a TypeScript type annotation onto an OpenAPI schema reference.
/// Type identifiers only resolve to refs when they name a collected schema.
fn ts_type_schema(node: Node, source: &str, schema_names: &BTreeSet<String>) -> SchemaRefFact {
    match node.kind() {
        "predefined_type" => match node_text(source, node) {
            "string" => primitive_schema("string"),
            "number" => primitive_schema("number"),
            "boolean" => primitive_schema("boolean"),
            _ => SchemaRefFact::Unknown,
        },
        "type_identifier" => {
            let name = node_text(source, node).to_string();
            if schema_names.contains(&name) {
                SchemaRefFact::Ref { name }
            } else {
                SchemaRefFact::Unknown
            }
        }
        "array_type" => {
            let items = named_children(node)
                .first()
                .map(|item| ts_type_schema(*item, source, schema_names))
                .unwrap_or(SchemaRefFact::Unknown);
            SchemaRefFact::Inline {
                schema: SchemaFactShape::Array {
                    items: Box::new(items),
                },
            }
        }
        "union_type" => {
            let nullable = named_children(node).iter().any(|c| {
                c.kind() == "predefined_type"
                    && matches!(node_text(source, *c), "null" | "undefined")
            });
            let members: Vec<Node> = named_children(node)
                .into_iter()
                .filter(|c| {
                    !(c.kind() == "predefined_type"
                        && matches!(node_text(source, *c), "null" | "undefined"))
                })
                .collect();
            if members.len() == 1 {
                let base = ts_type_schema(members[0], source, schema_names);
                if nullable {
                    SchemaRefFact::Inline {
                        schema: SchemaFactShape::Nullable {
                            schema: Box::new(base),
                        },
                    }
                } else {
                    base
                }
            } else {
                SchemaRefFact::Unknown
            }
        }
        _ => SchemaRefFact::Unknown,
    }
}

fn primitive_schema(name: &str) -> SchemaRefFact {
    SchemaRefFact::Inline {
        schema: SchemaFactShape::Primitive {
            name: name.to_string(),
            format: None,
        },
    }
}

fn named_children<'a>(node: Node<'a>) -> Vec<Node<'a>> {
    let mut cursor = node.walk();
    node.children(&mut cursor)
        .filter(|c| c.is_named())
        .collect()
}

/// True when a property signature carries the optional marker (`?`).
fn has_optional_marker(node: Node) -> bool {
    let mut cursor = node.walk();
    node.children(&mut cursor).any(|c| c.kind() == "?")
}

/// The declared type of a `: T` annotation: the single type node inside the
/// `type_annotation` wrapper.
fn annotation_type_of(node: Node) -> Option<Node> {
    let annotation = if node.kind() == "type_annotation" {
        node
    } else {
        named_children(node)
            .into_iter()
            .find(|c| c.kind() == "type_annotation")?
    };
    named_children(annotation).into_iter().next()
}

// ---------------------------------------------------------------------------
// Per-file route + sub-fact extraction
// ---------------------------------------------------------------------------

fn extract_file(
    file: &ParsedFile,
    prefixes: &BTreeMap<String, String>,
    router_middlewares: &BTreeMap<String, Vec<MiddlewareEvidence>>,
    schema_names: &BTreeSet<String>,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let source = &file.source;
    let rel = file.source_file.relative_path.clone();

    let mut routes: Vec<DetectedRoute> = Vec::new();
    for_each_node(file, |node| {
        if node.kind() != "call_expression" {
            return;
        }
        match classify_route(node, source, prefixes) {
            RouteClass::Route(route) => routes.push(route),
            RouteClass::Regex(path_node) => {
                diagnostics.push(Diagnostic::warning(
                    "CHARTE_RS_KOA_UNSUPPORTED_REGEX_ROUTE",
                    "Koa regex route path is not supported; the route was skipped.",
                    Some(ADAPTER_ID.to_string()),
                    Some(SourceSpan::from_node(
                        rel.clone(),
                        path_node,
                        "koa_regex_route",
                    )),
                ));
            }
            RouteClass::Dynamic(path_node) => {
                diagnostics.push(Diagnostic::warning(
                    "CHARTE_RS_KOA_UNSUPPORTED_DYNAMIC_ROUTE",
                    "Koa dynamic (non-literal) route path is not supported; the route was skipped.",
                    Some(ADAPTER_ID.to_string()),
                    Some(SourceSpan::from_node(
                        rel.clone(),
                        path_node,
                        "koa_dynamic_route",
                    )),
                ));
            }
            RouteClass::All(node) => {
                diagnostics.push(Diagnostic::warning(
                    "CHARTE_RS_KOA_ALL_METHOD_UNSUPPORTED",
                    "Koa `router.all` maps to several HTTP methods and is not expanded; the route was skipped.",
                    Some(ADAPTER_ID.to_string()),
                    Some(SourceSpan::from_node(rel.clone(), node, "koa_all_method")),
                ));
            }
            RouteClass::None => {}
        }
    });
    routes.sort_by_key(|r| r.decl_node.start_byte());
    let local_handlers = collect_local_handler_decls(file);

    for route in routes {
        let id = allocator.next_id("route");
        facts.push(ExtractionFact::Route(RouteFact {
            schema_version: 1,
            id: id.clone(),
            adapter_id: ADAPTER_ID.to_string(),
            method: route.method.clone(),
            path: route.path.clone(),
            handler: route.handler.clone(),
            confidence: Confidence::Exact,
            source_span: SourceSpan::from_node(rel.clone(), route.decl_node, "koa_route"),
            extraction_reason: "koa_route".to_string(),
        }));
        extract_sub_facts(file, &route, &id, &rel, schema_names, allocator, facts);
        if let Some((comment, text)) = handler_description(&route, source, &local_handlers) {
            facts.push(ExtractionFact::Description(DescriptionFact {
                schema_version: 1,
                id: allocator.next_id("description"),
                adapter_id: ADAPTER_ID.to_string(),
                route_id: id.clone(),
                text,
                source_span: SourceSpan::from_node(rel.clone(), comment, "koa_doc_comment"),
                extraction_reason: "koa_doc_comment".to_string(),
            }));
        }
        let mut order =
            emit_router_middlewares(&route.router, &id, router_middlewares, allocator, facts);
        #[allow(clippy::explicit_counter_loop)]
        for (name, node) in &route.middlewares {
            facts.push(ExtractionFact::Middleware(MiddlewareFact {
                schema_version: 1,
                id: allocator.next_id("middleware"),
                adapter_id: ADAPTER_ID.to_string(),
                route_id: id.clone(),
                router: route.router.clone(),
                middleware: name.clone(),
                order,
                confidence: Confidence::Exact,
                source_span: SourceSpan::from_node(rel.clone(), *node, "koa_handler_middleware"),
                extraction_reason: "koa_handler_middleware".to_string(),
            }));
            order += 1;
        }
        // Security promotion: middleware whose name hints at auth promotes
        // the route to an OpenAPI security requirement (mirrors express).
        let mut auth_middleware: Vec<(String, SourceSpan)> = Vec::new();
        for evidence in router_middlewares.get(&route.router).into_iter().flatten() {
            if middleware_has_auth_hint(&evidence.name) {
                auth_middleware.push((evidence.name.clone(), evidence.span.clone()));
            }
        }
        for (name, node) in &route.middlewares {
            if middleware_has_auth_hint(name) {
                auth_middleware.push((
                    name.clone(),
                    SourceSpan::from_node(rel.clone(), *node, "koa_handler_middleware"),
                ));
            }
        }
        for (name, span) in auth_middleware {
            push_middleware_security(&name, &span, &id, allocator, facts);
        }
    }
}

// ---------------------------------------------------------------------------
// Handler doc-comment lifting
// ---------------------------------------------------------------------------

/// Collects named, locally-defined handler declarations: `function`
/// declarations and `const x = (...) => ...` bindings. Used to attach doc
/// comments to handlers referenced by name at route call sites.
fn collect_local_handler_decls<'a>(file: &'a ParsedFile) -> BTreeMap<String, Node<'a>> {
    let source = &file.source;
    let mut decls: BTreeMap<String, Node<'a>> = BTreeMap::new();
    for_each_node(file, |node| match node.kind() {
        "function_declaration" | "generator_function_declaration" => {
            if let Some(name) = node.child_by_field_name("name") {
                decls.insert(node_text(source, name).to_string(), node);
            }
        }
        "lexical_declaration" | "variable_declaration" => {
            for child in named_children(node) {
                if child.kind() != "variable_declarator" {
                    continue;
                }
                let (Some(name), Some(value)) = (
                    child.child_by_field_name("name"),
                    child.child_by_field_name("value"),
                ) else {
                    continue;
                };
                if matches!(
                    value.kind(),
                    "arrow_function" | "function" | "function_expression"
                ) {
                    decls.insert(node_text(source, name).to_string(), child);
                }
            }
        }
        _ => {}
    });
    decls
}

/// The comment node ending directly above a declaration, if any.
fn doc_comment_above<'a>(decl: Node<'a>) -> Option<Node<'a>> {
    let comment = decl.prev_sibling()?;
    if comment.kind() != "comment" {
        return None;
    }
    if decl.start_position().row - comment.end_position().row != 1 {
        return None;
    }
    Some(comment)
}

/// Strips comment markers from a doc comment and collapses its lines into a
/// single-line description. Returns an empty string for marker-only comments.
fn doc_comment_text(comment: Node<'_>, source: &str) -> String {
    let raw = node_text(source, comment).trim();
    let inner = if let Some(rest) = raw.strip_prefix("/**") {
        rest.strip_suffix("*/").unwrap_or(rest)
    } else if let Some(rest) = raw.strip_prefix("/*") {
        rest.strip_suffix("*/").unwrap_or(rest)
    } else {
        raw.strip_prefix("//").unwrap_or(raw)
    };
    inner
        .lines()
        .map(|line| {
            let line = line.trim();
            line.strip_prefix('*').map(str::trim).unwrap_or(line)
        })
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Lifts the doc comment attached to a named, locally-defined handler
/// declaration into description text. Inline handler expressions and
/// cross-file references are skipped, as are empty descriptions.
fn handler_description<'a>(
    route: &DetectedRoute<'a>,
    source: &str,
    local_handlers: &BTreeMap<String, Node<'a>>,
) -> Option<(Node<'a>, String)> {
    if route.handler_node.kind() != "identifier" {
        return None;
    }
    let decl = local_handlers.get(&route.handler)?;
    let comment = doc_comment_above(*decl)?;
    let text = doc_comment_text(comment, source);
    if text.is_empty() {
        return None;
    }
    Some((comment, text))
}

/// True when a middleware identifier hints at authentication. Call forms are
/// reduced to their callee (`withAuth(x)` -> `withAuth`).
fn middleware_has_auth_hint(middleware: &str) -> bool {
    let base = middleware_base_name(middleware).to_ascii_lowercase();
    base.contains("auth")
        || base.contains("bearer")
        || base.contains("apikey")
        || base.contains("api_key")
        || base.contains("api-key")
        || base.contains("token")
        || base.contains("passport")
        || base.contains("jwt")
}

fn middleware_base_name(middleware: &str) -> &str {
    middleware
        .split_once('(')
        .map(|(name, _)| name.trim())
        .unwrap_or_else(|| middleware.trim())
}

/// Emits the route constraint + security fact pair for an auth-hinted
/// middleware. Bearer-style names map to HTTP bearer/JWT, api-key names to
/// an `X-API-Key` header scheme.
fn push_middleware_security(
    middleware: &str,
    span: &SourceSpan,
    route_id: &str,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
) {
    let lower = middleware_base_name(middleware).to_ascii_lowercase();
    let is_api_key =
        lower.contains("apikey") || lower.contains("api_key") || lower.contains("api-key");
    let (scheme_name, scheme) = if is_api_key {
        (
            "apiKeyAuth".to_string(),
            SecuritySchemeFact::ApiKey {
                name: "X-API-Key".to_string(),
                location: ParameterLocation::Header,
            },
        )
    } else {
        (
            "bearerAuth".to_string(),
            SecuritySchemeFact::Http {
                scheme: "bearer".to_string(),
                bearer_format: Some("JWT".to_string()),
            },
        )
    };
    facts.push(ExtractionFact::RouteConstraint(RouteConstraintFact {
        schema_version: 1,
        id: allocator.next_id("route-constraint"),
        adapter_id: ADAPTER_ID.to_string(),
        route_id: route_id.to_string(),
        constraint: RouteConstraintKind::CustomMatcher {
            name: format!("middleware_auth:{middleware}"),
        },
        confidence: Confidence::Partial,
        source_span: span.clone(),
        extraction_reason: "koa_middleware_auth_hint".to_string(),
    }));
    facts.push(ExtractionFact::Security(SecurityFact {
        schema_version: 1,
        id: allocator.next_id("security"),
        adapter_id: ADAPTER_ID.to_string(),
        route_id: route_id.to_string(),
        scheme_name,
        scheme,
        metadata: None,
        confidence: Confidence::Inferred,
        source_span: span.clone(),
        extraction_reason: "koa_middleware_auth_hint".to_string(),
    }));
}

/// Emits the router-level `use(middleware)` registrations that apply to a
/// route's own router. Returns the next middleware order index.
fn emit_router_middlewares(
    router: &str,
    route_id: &str,
    router_middlewares: &BTreeMap<String, Vec<MiddlewareEvidence>>,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
) -> usize {
    let Some(evidence) = router_middlewares.get(router) else {
        return 0;
    };
    for (order, entry) in evidence.iter().enumerate() {
        facts.push(ExtractionFact::Middleware(MiddlewareFact {
            schema_version: 1,
            id: allocator.next_id("middleware"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            router: router.to_string(),
            middleware: entry.name.clone(),
            order,
            confidence: Confidence::Inferred,
            source_span: entry.span.clone(),
            extraction_reason: "koa_router_middleware".to_string(),
        }));
    }
    evidence.len()
}

enum RouteClass<'a> {
    Route(DetectedRoute<'a>),
    Regex(Node<'a>),
    Dynamic(Node<'a>),
    All(Node<'a>),
    None,
}

struct DetectedRoute<'a> {
    method: String,
    path: String,
    raw_path: String,
    router: String,
    handler: String,
    handler_node: Node<'a>,
    decl_node: Node<'a>,
    middlewares: Vec<(String, Node<'a>)>,
}

struct RouteHead<'a> {
    method: String,
    router: String,
    path_node: Node<'a>,
}

fn parse_route_head<'a>(node: Node<'a>, source: &str) -> Option<RouteHead<'a>> {
    let fn_node = node.child_by_field_name("function")?;
    if fn_node.kind() != "member_expression" {
        return None;
    }
    let property = fn_node.child_by_field_name("property")?;
    if property.kind() != "property_identifier" {
        return None;
    }
    let method = node_text(source, property).to_ascii_lowercase().to_string();
    if !ALL_METHODS.contains(&method.as_str()) {
        return None;
    }
    let object = fn_node.child_by_field_name("object")?;
    // `router.get(...)` or a chained `router.get(...).post(...)`; each verb
    // call carries its own path argument, so the chain is only unwrapped to
    // find the owning router variable.
    let (router, path_node) = if object.kind() == "identifier" {
        let router = node_text(source, object).to_string();
        let args = node.child_by_field_name("arguments")?;
        let path_node = first_argument(args)?;
        (router, path_node)
    } else if object.kind() == "call_expression" {
        let router = chain_router(object, source)?;
        let args = node.child_by_field_name("arguments")?;
        let path_node = first_argument(args)?;
        (router, path_node)
    } else {
        return None;
    };
    Some(RouteHead {
        method,
        router,
        path_node,
    })
}

/// Leftmost router variable of a chained verb-call expression.
fn chain_router<'a>(call: Node<'a>, source: &str) -> Option<String> {
    let inner_fn = call.child_by_field_name("function")?;
    if inner_fn.kind() != "member_expression" {
        return None;
    }
    let inner_obj = inner_fn.child_by_field_name("object")?;
    match inner_obj.kind() {
        "identifier" => Some(node_text(source, inner_obj).to_string()),
        "call_expression" => chain_router(inner_obj, source),
        _ => None,
    }
}

fn classify_route<'a>(
    node: Node<'a>,
    source: &str,
    prefixes: &BTreeMap<String, String>,
) -> RouteClass<'a> {
    let RouteHead {
        method,
        router,
        path_node,
    } = match parse_route_head(node, source) {
        Some(h) => h,
        None => return RouteClass::None,
    };
    if method == "all" {
        return RouteClass::All(node);
    }
    match path_node.kind() {
        "string" => match string_content(path_node, source) {
            Some(p) if p.starts_with('/') => {
                RouteClass::Route(build_route(method, router, p, node, source, prefixes))
            }
            _ => RouteClass::None,
        },
        "template_string" => {
            if has_template_substitution(path_node) {
                return RouteClass::Dynamic(path_node);
            }
            match template_literal(path_node, source) {
                Some(p) if p.starts_with('/') => {
                    RouteClass::Route(build_route(method, router, p, node, source, prefixes))
                }
                _ => RouteClass::None,
            }
        }
        "regex" => RouteClass::Regex(path_node),
        _ => {
            if prefixes.contains_key(&router) {
                RouteClass::Dynamic(path_node)
            } else {
                RouteClass::None
            }
        }
    }
}

fn build_route<'a>(
    method: String,
    router: String,
    raw_path: String,
    decl_node: Node<'a>,
    source: &str,
    prefixes: &BTreeMap<String, String>,
) -> DetectedRoute<'a> {
    let (middlewares, handler_pair) = handler_and_middleware_args(decl_node, source);
    let (handler_name, handler_node) = handler_pair.unwrap_or((String::new(), decl_node));
    let handler = if handler_name.is_empty() {
        anonymous_handler_name(&method, &raw_path)
    } else {
        handler_name
    };
    let prefix = prefixes.get(&router).cloned().unwrap_or_default();
    let full_raw = join_paths(&prefix, &raw_path);
    let path = normalize_koa_path(&full_raw);
    DetectedRoute {
        method,
        path,
        raw_path,
        handler,
        handler_node,
        decl_node,
        router,
        middlewares,
    }
}

/// Splits route arguments into named middleware identifiers (every named
/// identifier before the final handler entry) and the final handler itself.
#[allow(clippy::type_complexity)]
fn handler_and_middleware_args<'a>(
    node: Node<'a>,
    source: &str,
) -> (Vec<(String, Node<'a>)>, Option<(String, Node<'a>)>) {
    let Some(args_node) = node.child_by_field_name("arguments") else {
        return (Vec::new(), None);
    };
    let mut entries: Vec<(String, Node)> = Vec::new();
    for arg in real_arguments(args_node) {
        match arg.kind() {
            "arrow_function" | "function" | "function_expression" => {
                entries.push((String::new(), arg));
            }
            "identifier" => entries.push((node_text(source, arg).to_string(), arg)),
            _ => {}
        }
    }
    let handler = entries.pop();
    let middlewares = entries
        .into_iter()
        .filter(|(name, _)| !name.is_empty())
        .collect();
    (middlewares, handler)
}

// Sub-fact extraction (params, body, response)
// ---------------------------------------------------------------------------

fn extract_sub_facts(
    file: &ParsedFile,
    route: &DetectedRoute,
    route_id: &str,
    rel: &str,
    schema_names: &BTreeSet<String>,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
) {
    let source = &file.source;
    let string_schema = || SchemaRefFact::Inline {
        schema: SchemaFactShape::Primitive {
            name: "string".to_string(),
            format: None,
        },
    };

    // Path parameters come from the :tokens in the route path; `ctx.params.x`
    // reads resolve against the same tokens and add nothing new.
    for name in path_tokens(&route.raw_path) {
        facts.push(ExtractionFact::Parameter(ParameterFact {
            schema_version: 1,
            id: allocator.next_id("parameter"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            handler: route.handler.clone(),
            name,
            location: ParameterLocation::Path,
            required: true,
            schema: string_schema(),
            confidence: Confidence::Exact,
            source_span: SourceSpan::from_node(rel, route.decl_node, "koa_path_param"),
            extraction_reason: "koa_path_token".to_string(),
        }));
    }

    let (ctx_var, _next_var) = handler_param_names(route.handler_node, source);
    let analysis = analyze_handler(route.handler_node, source, ctx_var.as_deref(), schema_names);

    for (name, node) in analysis.query_params {
        facts.push(ExtractionFact::Parameter(ParameterFact {
            schema_version: 1,
            id: allocator.next_id("parameter"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            handler: route.handler.clone(),
            name,
            location: ParameterLocation::Query,
            required: false,
            schema: string_schema(),
            confidence: Confidence::Inferred,
            source_span: SourceSpan::from_node(rel, node, "koa_query_param"),
            extraction_reason: "ctx_query_access".to_string(),
        }));
    }
    for (name, node) in analysis.header_params {
        facts.push(ExtractionFact::Parameter(ParameterFact {
            schema_version: 1,
            id: allocator.next_id("parameter"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            handler: route.handler.clone(),
            name,
            location: ParameterLocation::Header,
            required: false,
            schema: string_schema(),
            confidence: Confidence::Inferred,
            source_span: SourceSpan::from_node(rel, node, "koa_header_param"),
            extraction_reason: "ctx_header_access".to_string(),
        }));
    }
    for (name, node) in analysis.cookie_params {
        facts.push(ExtractionFact::Parameter(ParameterFact {
            schema_version: 1,
            id: allocator.next_id("parameter"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            handler: route.handler.clone(),
            name,
            location: ParameterLocation::Cookie,
            required: false,
            schema: string_schema(),
            confidence: Confidence::Inferred,
            source_span: SourceSpan::from_node(rel, node, "koa_cookie_param"),
            extraction_reason: "ctx_cookie_access".to_string(),
        }));
    }

    if analysis.body_present {
        let schema = if let Some(ty) = analysis.body_type {
            // Typed body: `const x: T = ctx.request.body` resolves to the
            // declared type, including component refs.
            ts_type_schema(ty, source, schema_names)
        } else if analysis.body_fields.is_empty() {
            SchemaRefFact::Unknown
        } else {
            let mut properties = BTreeMap::new();
            let mut required = Vec::new();
            for field in &analysis.body_fields {
                properties.insert(
                    field.clone(),
                    SchemaPropertyFact {
                        schema: SchemaRefFact::Unknown,
                        required: true,
                        source_span: SourceSpan::from_node(rel, route.decl_node, "koa_body_field"),
                    },
                );
                required.push(field.clone());
            }
            SchemaRefFact::Inline {
                schema: SchemaFactShape::Object {
                    properties,
                    required,
                },
            }
        };
        facts.push(ExtractionFact::RequestBody(RequestBodyFact {
            schema_version: 1,
            id: allocator.next_id("request-body"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            handler: route.handler.clone(),
            media_type: "application/json".to_string(),
            schema,
            required: false,
            confidence: Confidence::Inferred,
            source_span: SourceSpan::from_node(
                rel,
                analysis.body_node.unwrap_or(route.decl_node),
                "koa_request_body",
            ),
            extraction_reason: "ctx_request_body_access".to_string(),
        }));
    }

    if analysis.has_response || analysis.status.is_some() {
        // A `ctx.status` assignment without any `ctx.body` write renders a
        // no-content response at the assigned status.
        let no_content = !analysis.has_response;
        let status = analysis.status.clone().unwrap_or_else(|| "200".to_string());
        let (media_type, schema) = if no_content {
            (None, SchemaRefFact::Unknown)
        } else {
            let media_type = analysis
                .content_type
                .clone()
                .unwrap_or_else(|| "application/json".to_string());
            (Some(media_type), analysis.response_schema.clone())
        };
        let headers = analysis
            .response_headers
            .iter()
            .map(|(name, value, node)| ResponseHeaderFact {
                name: name.clone(),
                value: value.clone(),
                source_span: SourceSpan::from_node(rel, *node, "koa_response_header"),
            })
            .collect();
        facts.push(ExtractionFact::Response(ResponseFact {
            schema_version: 1,
            id: allocator.next_id("response"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            handler: route.handler.clone(),
            status,
            description: String::new(),
            media_type,
            schema,
            headers,
            confidence: Confidence::Inferred,
            source_span: SourceSpan::from_node(
                rel,
                analysis.response_node.unwrap_or(route.decl_node),
                if no_content {
                    "koa_status_assignment"
                } else {
                    "koa_body_assignment"
                },
            ),
            extraction_reason: if no_content {
                "ctx_status_assignment".to_string()
            } else {
                "ctx_body_assignment".to_string()
            },
        }));
    }
}

/// Parameter names of a koa handler: `(ctx)` or `(ctx, next)`. Only the
/// context variable drives signal extraction.
fn handler_param_names(node: Node, source: &str) -> (Option<String>, Option<String>) {
    let params = match node.child_by_field_name("parameters") {
        Some(p) => p,
        None => return (None, None),
    };
    let mut names: Vec<String> = Vec::new();
    let mut cursor = params.walk();
    for child in params.children(&mut cursor) {
        if child.kind() == "required_parameter" || child.kind() == "optional_parameter" {
            if let Some(ident) = child.child_by_field_name("pattern")
                && ident.kind() == "identifier"
            {
                names.push(node_text(source, ident).to_string());
            }
        } else if child.kind() == "identifier" {
            names.push(node_text(source, child).to_string());
        }
    }
    (names.first().cloned(), names.get(1).cloned())
}

struct HandlerAnalysis<'a> {
    query_params: Vec<(String, Node<'a>)>,
    header_params: Vec<(String, Node<'a>)>,
    cookie_params: Vec<(String, Node<'a>)>,
    body_present: bool,
    body_fields: BTreeSet<String>,
    /// Type annotation of `const x: T = ctx.request.body` when present.
    body_type: Option<Node<'a>>,
    body_node: Option<Node<'a>>,
    status: Option<String>,
    content_type: Option<String>,
    response_headers: Vec<(String, Option<String>, Node<'a>)>,
    /// True once `ctx.body = ...` is assigned.
    has_response: bool,
    response_schema: SchemaRefFact,
    response_node: Option<Node<'a>>,
}

fn analyze_handler<'a>(
    handler_node: Node<'a>,
    source: &str,
    ctx_var: Option<&str>,
    schema_names: &BTreeSet<String>,
) -> HandlerAnalysis<'a> {
    let mut query_params: Vec<(String, Node)> = Vec::new();
    let mut header_params: Vec<(String, Node)> = Vec::new();
    let mut cookie_params: Vec<(String, Node)> = Vec::new();
    let mut body_present = false;
    let mut body_fields: BTreeSet<String> = BTreeSet::new();
    let mut body_type: Option<Node> = None;
    let mut body_node: Option<Node> = None;
    let mut status: Option<String> = None;
    let mut content_type: Option<String> = None;
    let mut response_headers: Vec<(String, Option<String>, Node)> = Vec::new();
    let mut has_response = false;
    let mut response_schema = SchemaRefFact::Unknown;
    let mut response_node: Option<Node> = None;

    // Locally typed bindings: identifier -> type annotation node.
    let mut locals: BTreeMap<String, Node> = BTreeMap::new();

    for_each_node_from(handler_node, |node| {
        if node.kind() == "variable_declarator"
            && let Some(ty) = annotation_type_of(node)
            && let Some(name) = node.child_by_field_name("name")
            && name.kind() == "identifier"
        {
            locals.insert(node_text(source, name).to_string(), ty);
            if body_type.is_none()
                && let Some(value) = node.child_by_field_name("value")
                && is_request_body_value(value, ctx_var, source)
            {
                body_type = Some(ty);
                body_present = true;
            }
        }

        // Member / subscript reads off the context variable:
        // `ctx.query.search`, `ctx.headers['x-token']`, `ctx.request.body.id`.
        if (node.kind() == "member_expression" || node.kind() == "subscript_expression")
            && let Some(segs) = access_segments(node, source)
            && let Some(ctx) = ctx_var
            && segs.first().map(String::as_str) == Some(ctx)
        {
            // A bare method reference (`ctx.cookies.get`, `ctx.headers.get`)
            // is a callee handled by the call branch below, not a read.
            if node.parent().is_some_and(|parent| {
                parent.kind() == "call_expression"
                    && parent.child_by_field_name("function") == Some(node)
            }) {
                return;
            }
            match segs.get(1).map(String::as_str) {
                Some("query") => {
                    if let Some(name) = segs.get(2) {
                        query_params.push((name.clone(), node));
                    }
                }
                Some("headers") | Some("header") => {
                    if let Some(name) = segs.get(2) {
                        header_params.push((name.clone(), node));
                    }
                }
                Some("cookies") => {
                    if let Some(name) = segs.get(2) {
                        cookie_params.push((name.clone(), node));
                    }
                }
                Some("request")
                    if segs.len() >= 4 && segs.get(2).map(String::as_str) == Some("body") =>
                {
                    body_present = true;
                    body_fields.insert(segs[3].clone());
                    if body_node.is_none() {
                        body_node = Some(node);
                    }
                }
                Some("request")
                    if segs.len() == 3 && segs.get(2).map(String::as_str) == Some("body") =>
                {
                    body_present = true;
                    if body_node.is_none() {
                        body_node = Some(node);
                    }
                }
                // `ctx.params.x` adds nothing: path parameters come from the
                // route's `:tokens`. A bare `ctx.body` read is a response
                // probe, not a request signal.
                _ => {}
            }
        }

        // Response signals are assignments: `ctx.body = ...`, `ctx.status = n`.
        if node.kind() == "assignment_expression"
            && let Some(left) = node.child_by_field_name("left")
            && let Some(right) = node.child_by_field_name("right")
            && let Some(segs) = access_segments(left, source)
            && let Some(ctx) = ctx_var
            && segs.first().map(String::as_str) == Some(ctx)
        {
            match (segs.get(1).map(String::as_str), segs.len()) {
                (Some("status"), 2) => {
                    if right.kind() == "number" {
                        status = Some(node_text(source, right).to_string());
                    }
                }
                (Some("body"), 2) => {
                    has_response = true;
                    if content_type.is_none() {
                        let plain = right.kind() == "string"
                            || (right.kind() == "template_string"
                                && !has_template_substitution(right));
                        content_type = Some(if plain {
                            "text/plain".to_string()
                        } else {
                            "application/json".to_string()
                        });
                    }
                    response_schema = schema_for_response_arg(right, source, &locals, schema_names)
                        .unwrap_or_else(|| schema_from_js_value(right, source));
                    if response_node.is_none() {
                        response_node = Some(node);
                    }
                }
                _ => {}
            }
            return;
        }

        if node.kind() != "call_expression" {
            return;
        }
        let Some(ctx) = ctx_var else {
            return;
        };
        let prop = call_property(node, source);
        // Receiver segments of the called method: `ctx`, `ctx.headers`,
        // `ctx.cookies`, `ctx.response`.
        let Some(receiver) = node
            .child_by_field_name("function")
            .and_then(|f| f.child_by_field_name("object"))
            .and_then(|o| access_segments(o, source))
        else {
            return;
        };
        if receiver.first().map(String::as_str) != Some(ctx) {
            return;
        }
        // A one-segment receiver IS the context object itself.
        let tail: Option<&str> = if receiver.len() == 1 {
            Some("ctx")
        } else {
            receiver.last().map(String::as_str)
        };
        match (prop.as_deref(), tail) {
            // Request headers: `ctx.get('x-token')`, `ctx.headers.get(...)`.
            (Some("get"), Some("ctx"))
            | (Some("get"), Some("headers"))
            | (Some("get"), Some("header")) => {
                if let Some(name) = first_string_arg(node, source) {
                    header_params.push((name, node));
                }
            }
            // Cookies: `ctx.cookies.get('session')`.
            (Some("get"), Some("cookies")) => {
                if let Some(name) = first_string_arg(node, source) {
                    cookie_params.push((name, node));
                }
            }
            // Response headers: `ctx.set('X', 'v')`, `ctx.response.set(...)`.
            (Some("set"), Some("ctx")) | (Some("set"), Some("response")) => {
                if let Some(name) = first_string_arg(node, source) {
                    let value = string_argument_at(node, 1, source);
                    response_headers.push((name, value, node));
                }
            }
            _ => {}
        }
    });

    HandlerAnalysis {
        query_params,
        header_params,
        cookie_params,
        body_present,
        body_fields,
        body_type,
        status,
        content_type,
        response_headers,
        has_response,
        response_schema,
        response_node,
        body_node,
    }
}

/// True when the expression is (or unwraps to) `ctx.request.body`.
fn is_request_body_value(value: Node, ctx_var: Option<&str>, source: &str) -> bool {
    let Some(ctx) = ctx_var else {
        return false;
    };
    access_segments(value, source).is_some_and(|segs| {
        segs.len() == 3 && segs[0] == ctx && segs[1] == "request" && segs[2] == "body"
    })
}

/// Resolves a `ctx.body = x` value to a typed schema when possible: a direct
/// type assertion (`x as T`) or an identifier bound to a locally annotated
/// declaration (`const x: T`).
fn schema_for_response_arg<'a>(
    arg: Node<'a>,
    source: &str,
    locals: &BTreeMap<String, Node<'a>>,
    schema_names: &BTreeSet<String>,
) -> Option<SchemaRefFact> {
    match arg.kind() {
        "as_expression" | "type_cast_expression" => {
            let children = named_children(arg);
            let ty = *children.last()?;
            Some(ts_type_schema(ty, source, schema_names))
        }
        "identifier" => {
            let ty = locals.get(&node_text(source, arg).to_string())?;
            Some(ts_type_schema(*ty, source, schema_names))
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Tree + expression helpers
// ---------------------------------------------------------------------------

fn for_each_node<'a>(file: &'a ParsedFile, mut f: impl FnMut(Node<'a>)) {
    let mut stack = vec![file.tree.root_node()];
    while let Some(node) = stack.pop() {
        f(node);
        let count = node.child_count() as u32;
        for i in (0..count).rev() {
            if let Some(child) = node.child(i) {
                stack.push(child);
            }
        }
    }
}

fn for_each_node_from<'a>(node: Node<'a>, mut f: impl FnMut(Node<'a>)) {
    let mut stack = vec![node];
    while let Some(n) = stack.pop() {
        f(n);
        let count = n.child_count() as u32;
        for i in (0..count).rev() {
            if let Some(child) = n.child(i) {
                stack.push(child);
            }
        }
    }
}

/// Walks a member/subscript access chain down to a base identifier, returning
/// segments left-to-right (e.g. `["ctx", "query", "limit"]`).
fn access_segments(node: Node, source: &str) -> Option<Vec<String>> {
    let mut segs: Vec<String> = Vec::new();
    let mut cur = node;
    loop {
        match cur.kind() {
            "member_expression" => {
                let object = cur.child_by_field_name("object")?;
                let property = cur.child_by_field_name("property")?;
                if property.kind() != "property_identifier" {
                    return None;
                }
                segs.push(node_text(source, property).to_string());
                cur = object;
            }
            "subscript_expression" => {
                let object = cur.child_by_field_name("object")?;
                let index = cur.child_by_field_name("index")?;
                segs.push(index_text(index, source)?);
                cur = object;
            }
            "identifier" => {
                segs.push(node_text(source, cur).to_string());
                break;
            }
            "parenthesized_expression" => cur = real_arguments(cur).into_iter().next()?,
            "as_expression" | "type_cast_expression" => cur = cur.child(0_u32)?,
            _ => return None,
        }
    }
    segs.reverse();
    Some(segs)
}

fn index_text(node: Node, source: &str) -> Option<String> {
    match node.kind() {
        "string" => string_content(node, source),
        "number" => Some(node_text(source, node).to_string()),
        _ => None,
    }
}

fn call_property(call: Node, source: &str) -> Option<String> {
    let fn_node = call.child_by_field_name("function")?;
    if fn_node.kind() == "member_expression" {
        let prop = fn_node.child_by_field_name("property")?;
        if prop.kind() == "property_identifier" {
            return Some(node_text(source, prop).to_string());
        }
    }
    None
}

fn real_arguments(args: Node) -> Vec<Node> {
    let mut out = Vec::new();
    let mut cursor = args.walk();
    for child in args.children(&mut cursor) {
        if child.is_named() {
            out.push(child);
        }
    }
    out
}

fn first_argument(args: Node) -> Option<Node> {
    real_arguments(args).into_iter().next()
}

fn first_string_arg(call: Node, source: &str) -> Option<String> {
    let args = call.child_by_field_name("arguments")?;
    let first = first_argument(args)?;
    string_content(first, source)
}

/// String content of the argument at `index`, if it is a string literal.
fn string_argument_at(call: Node, index: usize, source: &str) -> Option<String> {
    let args = call.child_by_field_name("arguments")?;
    let arg = real_arguments(args).into_iter().nth(index)?;
    string_content(arg, source)
}

/// Koa route paths use Express-style `:param` tokens; normalized to OpenAPI
/// `{param}` segments.
fn normalize_koa_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    let mut chars = path.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == ':' {
            let mut name = String::new();
            while let Some(&c) = chars.peek() {
                if c.is_ascii_alphanumeric() || c == '_' {
                    name.push(c);
                    chars.next();
                } else {
                    break;
                }
            }
            if name.is_empty() {
                out.push(':');
            } else {
                out.push('{');
                out.push_str(&name);
                out.push('}');
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// `:param` tokens of a raw route path, in order.
fn path_tokens(path: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut chars = path.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == ':' {
            let mut name = String::new();
            while let Some(&c) = chars.peek() {
                if c.is_ascii_alphanumeric() || c == '_' {
                    name.push(c);
                    chars.next();
                } else {
                    break;
                }
            }
            if !name.is_empty() {
                tokens.push(name);
            }
        }
    }
    tokens
}
