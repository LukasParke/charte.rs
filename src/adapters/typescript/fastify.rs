use std::collections::{BTreeMap, BTreeSet};

use tree_sitter::Node;

use crate::{
    adapters::{AdapterContext, FactIdAllocator, FrameworkAdapter},
    diagnostics::Diagnostic,
    facts::{
        Confidence, DescriptionFact, ExtractionFact, MiddlewareFact, ParameterFact,
        ParameterLocation, RequestBodyFact, ResponseFact, ResponseHeaderFact, RouteFact,
        SchemaFact, SchemaFactShape, SchemaPropertyFact, SchemaRefFact, SecurityFact,
        SecuritySchemeFact, SourceSpan, node_text,
    },
    parser::ParsedFile,
    workspace::Language,
};

const ADAPTER_ID: &str = "typescript/fastify";
const SHORTHAND_METHODS: &[&str] = &["get", "post", "put", "patch", "delete", "options", "head"];
const SCHEMA_CONSTRAINT_KEYS: &[&str] = &[
    "minLength",
    "maxLength",
    "pattern",
    "minimum",
    "maximum",
    "exclusiveMinimum",
    "exclusiveMaximum",
    "minItems",
    "maxItems",
];

pub struct FastifyAdapter;

impl FrameworkAdapter for FastifyAdapter {
    fn id(&self) -> &'static str {
        ADAPTER_ID
    }
    fn language(&self) -> Language {
        Language::TypeScript
    }
    fn framework(&self) -> &'static str {
        "fastify"
    }

    fn matches(&self, context: &AdapterContext<'_>) -> bool {
        context
            .parsed_files
            .iter()
            .any(|f| f.source_file.language == Language::TypeScript && uses_fastify(&f.source))
    }

    fn extract(
        &self,
        context: &AdapterContext<'_>,
        facts: &mut Vec<ExtractionFact>,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        let mut fastify_files = context
            .parsed_files
            .iter()
            .filter(|f| f.source_file.language == Language::TypeScript && uses_fastify(&f.source));
        if fastify_files.next().is_none() {
            return;
        }

        let mut allocator = FactIdAllocator::new(facts.len());
        let mut emitted_schemas: BTreeSet<String> = BTreeSet::new();

        // Every TypeScript file participates: plugin and schema modules never
        // import fastify themselves but contribute routes and schema
        // constants reachable through the import/export map.
        let ts_files: Vec<&ParsedFile> = context
            .parsed_files
            .iter()
            .filter(|f| f.source_file.language == Language::TypeScript)
            .collect();
        let mut file_contexts: Vec<FileContext> = ts_files
            .iter()
            .map(|file| FileContext::collect(file))
            .collect();
        for (index, file_context) in file_contexts.iter_mut().enumerate() {
            for constant in file_context.schema_constants.values_mut() {
                constant.owner = index;
            }
        }
        resolve_imported_symbols(&mut file_contexts, &ts_files);
        for file_context in &mut file_contexts {
            file_context.collect_registrations();
        }
        let prefixes = build_instance_prefixes(&file_contexts);
        let hook_scopes = build_instance_scopes(&file_contexts);
        let instance_hooks = collect_instance_hooks(&file_contexts, &prefixes);

        for file_context in &file_contexts {
            emit_add_schema_diagnostics(file_context, &prefixes, diagnostics);
            extract_file(
                file_context,
                &file_contexts,
                &prefixes,
                &hook_scopes,
                &instance_hooks,
                &mut allocator,
                &mut emitted_schemas,
                facts,
                diagnostics,
            );
        }
    }
}

fn uses_fastify(source: &str) -> bool {
    source.contains("from 'fastify'")
        || source.contains("from \"fastify\"")
        || source.contains("require('fastify')")
        || source.contains("require(\"fastify\")")
}

// ---------------------------------------------------------------------------
// Per-file declaration context (schema constants, plugin functions, instances)
// ---------------------------------------------------------------------------

/// A JSON Schema object-literal constant, possibly defined in another file.
#[derive(Clone, Copy)]
struct SchemaConstant<'a> {
    node: Node<'a>,
    /// Index of the defining [`FileContext`] in the adapter's context slice;
    /// identifiers nested inside the constant resolve against that scope.
    owner: usize,
}

/// A plugin function (`(instance) => {...}` or `function name(instance) {}`),
/// possibly defined in another file.
#[derive(Clone, Copy)]
struct PluginFunction<'a> {
    node: Node<'a>,
    /// File whose tree `node` belongs to.
    file: &'a ParsedFile,
}

#[derive(Clone, Copy)]
enum ExportedSymbolKind {
    SchemaConstant,
    PluginFunction,
}

/// A module-level declaration reached through `export const/function`.
#[derive(Clone, Copy)]
struct ExportedSymbol<'a> {
    node: Node<'a>,
    file: &'a ParsedFile,
    kind: ExportedSymbolKind,
}

/// One local binding introduced by an import declaration, e.g.
/// `import { userSchema } from './schemas'` binds `userSchema`.
struct ImportBinding {
    local_name: String,
    exported_name: String,
    /// Raw module specifier text (only relative specifiers are resolved).
    module: String,
}

struct FileContext<'a> {
    file: &'a ParsedFile,
    /// JSON Schema constants visible in this file: same-file
    /// `const name = { ... }` declarations plus constants merged in from
    /// imported files during cross-file resolution.
    schema_constants: BTreeMap<String, SchemaConstant<'a>>,
    /// Plugin functions visible in this file: same-file declarations plus
    /// functions merged in from imported files during cross-file resolution.
    plugin_functions: BTreeMap<String, PluginFunction<'a>>,
    /// Import bindings (`import { x as y } from './m'`, default imports).
    imports: Vec<ImportBinding>,
    /// Module-level exports of this file, keyed by exported name.
    exports: BTreeMap<String, ExportedSymbol<'a>>,
    /// Variables initialized from a Fastify factory call (`Fastify()`).
    root_instances: BTreeSet<String>,
    /// `receiver.register(plugin, { prefix })` registrations in source order.
    registrations: Vec<Registration>,
}

struct Registration {
    receiver: String,
    prefix: String,
    target_instance: Option<String>,
}

impl<'a> FileContext<'a> {
    fn collect(file: &'a ParsedFile) -> Self {
        let source = &file.source;
        let mut context = Self {
            file,
            schema_constants: BTreeMap::new(),
            plugin_functions: BTreeMap::new(),
            imports: Vec::new(),
            exports: BTreeMap::new(),
            root_instances: BTreeSet::new(),
            registrations: Vec::new(),
        };

        for_each_node(file, |node| match node.kind() {
            "variable_declarator" => {
                let Some(name) = node.child_by_field_name("name") else {
                    return;
                };
                if name.kind() != "identifier" {
                    return;
                }
                let value = node.child_by_field_name("value");
                if let Some(value) = value
                    && is_fastify_factory(value, source)
                {
                    context
                        .root_instances
                        .insert(node_text(source, name).to_string());
                }
                if let Some(value) = value {
                    let name = node_text(source, name).to_string();
                    if matches!(
                        value.kind(),
                        "arrow_function" | "function" | "function_expression"
                    ) {
                        context
                            .plugin_functions
                            .insert(name, PluginFunction { node: value, file });
                    } else if value.kind() == "object" {
                        context.schema_constants.insert(
                            name,
                            SchemaConstant {
                                node: value,
                                owner: 0,
                            },
                        );
                    }
                }
            }
            "function_declaration" => {
                if let Some(name) = node.child_by_field_name("name")
                    && name.kind() == "identifier"
                {
                    context.plugin_functions.insert(
                        node_text(source, name).to_string(),
                        PluginFunction { node, file },
                    );
                }
            }
            "import_statement" => collect_import_statement(node, source, &mut context.imports),
            "export_statement" => {
                collect_export_statement(node, source, file, &mut context.exports)
            }
            _ => {}
        });

        context
    }
}

/// Records the bindings of an `import ... from '...'` declaration. Default
/// imports bind the exported name `default`; named imports keep their
/// exported name (honoring `as` aliases); namespace imports are ignored.
fn collect_import_statement(node: Node, source: &str, imports: &mut Vec<ImportBinding>) {
    let mut cursor = node.walk();
    let module = node
        .children(&mut cursor)
        .find(|child| child.kind() == "string")
        .and_then(|specifier| string_content(specifier, source));
    let Some(module) = module else {
        return;
    };
    let clause = node
        .children(&mut cursor)
        .find(|child| child.kind() == "import_clause");
    let Some(clause) = clause else {
        return;
    };
    let mut clause_cursor = clause.walk();
    for child in clause.children(&mut clause_cursor) {
        match child.kind() {
            "identifier" => imports.push(ImportBinding {
                local_name: node_text(source, child).to_string(),
                exported_name: "default".to_string(),
                module: module.clone(),
            }),
            "named_imports" => {
                let mut specs_cursor = child.walk();
                for specifier in child.children(&mut specs_cursor) {
                    if specifier.kind() != "import_specifier" {
                        continue;
                    }
                    let Some(exported) = specifier.child_by_field_name("name") else {
                        continue;
                    };
                    let local = specifier.child_by_field_name("alias").unwrap_or(exported);
                    imports.push(ImportBinding {
                        local_name: node_text(source, local).to_string(),
                        exported_name: node_text(source, exported).to_string(),
                        module: module.clone(),
                    });
                }
            }
            _ => {}
        }
    }
}

/// Records the top-level declarations of an `export` statement: exported
/// schema object literals and plugin functions. Other export forms
/// (`export default`, re-exports, type exports) are ignored.
fn collect_export_statement<'a>(
    node: Node<'a>,
    source: &str,
    file: &'a ParsedFile,
    exports: &mut BTreeMap<String, ExportedSymbol<'a>>,
) {
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        match child.kind() {
            "lexical_declaration" | "variable_declaration" => {
                let mut decl_cursor = child.walk();
                for declarator in child.children(&mut decl_cursor) {
                    if declarator.kind() != "variable_declarator" {
                        continue;
                    }
                    let Some(name) = declarator.child_by_field_name("name") else {
                        continue;
                    };
                    if name.kind() != "identifier" {
                        continue;
                    }
                    let Some(value) = declarator.child_by_field_name("value") else {
                        continue;
                    };
                    let kind = match value.kind() {
                        "object" => ExportedSymbolKind::SchemaConstant,
                        "arrow_function" | "function" | "function_expression" => {
                            ExportedSymbolKind::PluginFunction
                        }
                        _ => continue,
                    };
                    exports.insert(
                        node_text(source, name).to_string(),
                        ExportedSymbol {
                            node: value,
                            file,
                            kind,
                        },
                    );
                }
            }
            "function_declaration" => {
                let Some(name) = child.child_by_field_name("name") else {
                    continue;
                };
                if name.kind() != "identifier" {
                    continue;
                }
                exports.insert(
                    node_text(source, name).to_string(),
                    ExportedSymbol {
                        node: child,
                        file,
                        kind: ExportedSymbolKind::PluginFunction,
                    },
                );
            }
            _ => {}
        }
    }
}

fn is_fastify_factory(value: Node, source: &str) -> bool {
    match value.kind() {
        "call_expression" => {
            let fn_node = value.child_by_field_name("function");
            match fn_node {
                Some(fn_node) => match fn_node.kind() {
                    "identifier" => node_text(source, fn_node).eq_ignore_ascii_case("fastify"),
                    "call_expression" => {
                        // `require("fastify")()` shape.
                        first_string_arg(fn_node, source)
                            .is_some_and(|module| module.contains("fastify"))
                    }
                    _ => false,
                },
                None => false,
            }
        }
        _ => false,
    }
}

/// The scoped instance name a registered plugin receives: the first parameter
/// of an inline plugin function, or of a named plugin resolved by identifier
/// within the same file or through an import.
fn plugin_scope_param<'a>(
    plugin_arg: Node<'a>,
    source: &str,
    context: &FileContext<'a>,
) -> Option<String> {
    let plugin = match plugin_arg.kind() {
        "arrow_function" | "function" | "function_expression" => {
            let file = context.file;
            PluginFunction {
                node: plugin_arg,
                file,
            }
        }

        "identifier" => *context
            .plugin_functions
            .get(node_text(source, plugin_arg))?,
        _ => return None,
    };
    first_function_param(plugin.node, &plugin.file.source)
}
impl<'a> FileContext<'a> {
    /// Collects `receiver.register(plugin, { prefix })` calls. Runs after
    /// [`resolve_imported_symbols`] so a plugin referenced by identifier
    /// through an import resolves to its scoped instance name.
    fn collect_registrations(&mut self) {
        let file = self.file;
        let source = &file.source;
        let mut found: Vec<Registration> = Vec::new();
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
            if property.kind() != "property_identifier" || node_text(source, property) != "register"
            {
                return;
            }
            let Some(object) = fn_node.child_by_field_name("object") else {
                return;
            };
            if object.kind() != "identifier" {
                return;
            }
            let Some(args) = node.child_by_field_name("arguments") else {
                return;
            };
            let Some(plugin_arg) = first_argument(args) else {
                return;
            };
            let options = argument_at(args, 1);
            let prefix = options
                .and_then(|options| object_property(options, "prefix", source))
                .and_then(|prefix| string_content(prefix, source))
                .unwrap_or_default();
            found.push(Registration {
                receiver: node_text(source, object).to_string(),
                prefix,
                target_instance: plugin_scope_param(plugin_arg, source, self),
            });
        });
        self.registrations.extend(found);
    }
}

/// Composes instance prefixes through `register` chains until stable. Root
/// factory instances start at "" and every plugin scope accumulates its
/// receiver's prefix plus its own registration prefix.
fn build_instance_prefixes(contexts: &[FileContext]) -> BTreeMap<String, String> {
    let mut prefixes: BTreeMap<String, String> = BTreeMap::new();
    for context in contexts {
        for instance in &context.root_instances {
            prefixes.entry(instance.clone()).or_default();
        }
    }

    for _ in 0..16 {
        let mut changed = false;
        for context in contexts {
            for registration in &context.registrations {
                let Some(base) = prefixes.get(&registration.receiver) else {
                    continue;
                };
                let Some(target) = &registration.target_instance else {
                    continue;
                };
                let composed = join_paths(base, &registration.prefix);
                if prefixes.get(target) != Some(&composed) {
                    prefixes.insert(target.clone(), composed);
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }

    prefixes
}

/// Merges imported schema constants and plugin functions into each file's
/// visible-symbol maps. For every `import { x } from './m'` binding the module
/// specifier is resolved against the parsed TypeScript files, then the
/// exporting file's declaration is inserted under the local name. Same-file
/// declarations win over imports.
fn resolve_imported_symbols<'a>(contexts: &mut [FileContext<'a>], files: &[&ParsedFile]) {
    let export_maps: Vec<BTreeMap<String, ExportedSymbol<'a>>> = contexts
        .iter()
        .map(|context| context.exports.clone())
        .collect();
    #[allow(clippy::needless_range_loop)]
    for index in 0..contexts.len() {
        let importer = &contexts[index];
        let mut constants: Vec<(String, SchemaConstant<'a>)> = Vec::new();
        let mut plugins: Vec<(String, PluginFunction<'a>)> = Vec::new();
        for binding in &importer.imports {
            let Some(module_rel) = resolve_module(
                &binding.module,
                &importer.file.source_file.relative_path,
                files,
            ) else {
                continue;
            };
            let Some(owner) = files
                .iter()
                .position(|file| file.source_file.relative_path == module_rel)
            else {
                continue;
            };
            if owner == index {
                continue;
            }
            let Some(symbol) = export_maps[owner].get(&binding.exported_name) else {
                continue;
            };
            match symbol.kind {
                ExportedSymbolKind::SchemaConstant => constants.push((
                    binding.local_name.clone(),
                    SchemaConstant {
                        node: symbol.node,
                        owner,
                    },
                )),
                ExportedSymbolKind::PluginFunction => plugins.push((
                    binding.local_name.clone(),
                    PluginFunction {
                        node: symbol.node,
                        file: symbol.file,
                    },
                )),
            }
        }
        let context = &mut contexts[index];
        for (name, constant) in constants {
            context.schema_constants.entry(name).or_insert(constant);
        }
        for (name, plugin) in plugins {
            context.plugin_functions.entry(name).or_insert(plugin);
        }
    }
}

/// Resolves a relative module specifier to the `relative_path` of a parsed
/// file. Only `./`/`../` specifiers participate; bare package names are left
/// unresolved. Candidate targets are the lexically normalized path plus
/// `.ts` and `/index.ts` extensions.
fn resolve_module(specifier: &str, importer_rel: &str, files: &[&ParsedFile]) -> Option<String> {
    if !specifier.starts_with('.') {
        return None;
    }
    let mut segments: Vec<&str> = Vec::new();
    let base = match importer_rel.rfind('/') {
        Some(index) => &importer_rel[..index],
        None => "",
    };
    for segment in base.split('/').filter(|segment| !segment.is_empty()) {
        segments.push(segment);
    }
    for segment in specifier.split('/') {
        match segment {
            "." | "" => {}
            ".." => {
                segments.pop()?;
            }
            other => segments.push(other),
        }
    }
    let joined = segments.join("/");
    ["", ".ts", "/index.ts"].iter().find_map(|suffix| {
        let candidate = format!("{joined}{suffix}");
        files
            .iter()
            .map(|file| file.source_file.relative_path.as_str())
            .find(|rel| *rel == candidate)
            .map(|rel| rel.to_string())
    })
}

// ---------------------------------------------------------------------------
// Route collection + emission
// ---------------------------------------------------------------------------

struct DetectedRoute<'a> {
    method: String,
    path: String,
    handler: String,
    handler_node: Node<'a>,
    schema_node: Option<Node<'a>>,
    decl_node: Node<'a>,
    /// Fastify instance the route is registered on (the call's receiver).
    receiver: String,
    /// Route-level lifecycle hooks (`onRequest`/`preHandler`) declared in
    /// the route options object, in source order.
    hooks: Vec<HookRef<'a>>,
    /// True for `fastify.route({...})` registrations, whose attached `//`
    /// comment participates in description lifting.
    route_object_form: bool,
}

/// A named route-level hook value: `onRequest: verifyToken` or an element of
/// `preHandler: [verifyToken, loadUser]`.
#[derive(Clone)]
struct HookRef<'a> {
    name: String,
    node: Node<'a>,
}

#[allow(clippy::too_many_arguments)]
fn extract_file(
    context: &FileContext,
    contexts: &[FileContext],
    prefixes: &BTreeMap<String, String>,
    hook_scopes: &BTreeMap<String, String>,
    instance_hooks: &[InstanceHookEvidence<'_>],
    allocator: &mut FactIdAllocator,
    emitted_schemas: &mut BTreeSet<String>,
    facts: &mut Vec<ExtractionFact>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let file = context.file;
    let source = &file.source;
    let rel = file.source_file.relative_path.clone();

    let mut routes: Vec<DetectedRoute> = Vec::new();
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
        let Some(object) = fn_node.child_by_field_name("object") else {
            return;
        };
        if object.kind() != "identifier" || !prefixes.contains_key(node_text(source, object)) {
            return;
        }
        let Some(property) = fn_node.child_by_field_name("property") else {
            return;
        };
        if property.kind() != "property_identifier" {
            return;
        }
        let Some(args) = node.child_by_field_name("arguments") else {
            return;
        };
        let property_text = node_text(source, property);
        if property_text == "route" {
            routes.extend(parse_route_object_call(node, args, source, prefixes));
        } else if SHORTHAND_METHODS.contains(&property_text) {
            routes.extend(parse_shorthand_call(
                node,
                args,
                property_text,
                source,
                prefixes,
            ));
        }
    });
    routes.sort_by_key(|route| route.decl_node.start_byte());

    for route in &routes {
        let id = allocator.next_id("route");
        facts.push(ExtractionFact::Route(RouteFact {
            schema_version: 1,
            id: id.clone(),
            adapter_id: ADAPTER_ID.to_string(),
            method: route.method.clone(),
            path: route.path.clone(),
            handler: route.handler.clone(),
            confidence: Confidence::Exact,
            source_span: SourceSpan::from_node(rel.clone(), route.decl_node, "fastify_route"),
            extraction_reason: "fastify_route".to_string(),
        }));
        if let Some((doc_node, text)) = route_description(context, route) {
            facts.push(ExtractionFact::Description(DescriptionFact {
                schema_version: 1,
                id: allocator.next_id("description"),
                adapter_id: ADAPTER_ID.to_string(),
                route_id: id.clone(),
                text,
                source_span: SourceSpan::from_node(rel.clone(), doc_node, "fastify_doc_comment"),
                extraction_reason: "fastify_doc_comment".to_string(),
            }));
        }
        extract_sub_facts(
            context,
            contexts,
            route,
            &id,
            &rel,
            allocator,
            emitted_schemas,
            facts,
            diagnostics,
        );

        emit_hook_facts(
            route,
            &id,
            &rel,
            hook_scopes,
            instance_hooks,
            allocator,
            facts,
        );
    }
}

/// A register-level hook: `instance.addHook('onRequest', name)` collected
/// anywhere in the workspace. Applies to every route whose receiver instance
/// is the hook's instance or a plugin scope registered under it.
struct InstanceHookEvidence<'a> {
    instance: String,
    name: String,
    node: Node<'a>,
    rel: String,
}

/// Emits [`MiddlewareFact`]s and auth-hinted [`SecurityFact`]s for one route:
/// first the instance-scope hooks inherited through `register` composition
/// (source order across ancestors), then the route's own `onRequest`/
/// `preHandler` options hooks in source order. Hook names matching the auth
/// hints additionally promote the route to a bearer security requirement.
#[allow(clippy::too_many_arguments)]
fn emit_hook_facts(
    route: &DetectedRoute,
    route_id: &str,
    rel: &str,
    hook_scopes: &BTreeMap<String, String>,
    instance_hooks: &[InstanceHookEvidence<'_>],
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
) {
    let mut order = 0usize;
    let ancestors = instance_ancestors(&route.receiver, hook_scopes);
    let mut scope_hooks: Vec<&InstanceHookEvidence> = instance_hooks
        .iter()
        .filter(|hook| ancestors.contains(&hook.instance))
        .collect();
    scope_hooks.sort_by(|a, b| (&a.rel, a.node.start_byte()).cmp(&(&b.rel, b.node.start_byte())));
    for hook in scope_hooks {
        facts.push(ExtractionFact::Middleware(MiddlewareFact {
            schema_version: 1,
            id: allocator.next_id("middleware"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            router: route.receiver.clone(),
            middleware: hook.name.clone(),
            order,
            confidence: Confidence::Inferred,
            source_span: SourceSpan::from_node(
                hook.rel.clone(),
                hook.node,
                "fastify_instance_hook",
            ),
            extraction_reason: "fastify_instance_hook".to_string(),
        }));
        order += 1;
        if hook_has_auth_hint(&hook.name) {
            push_hook_security(
                &hook.name,
                &SourceSpan::from_node(hook.rel.clone(), hook.node, "fastify_instance_hook"),
                route_id,
                allocator,
                facts,
            );
        }
    }
    for hook in &route.hooks {
        facts.push(ExtractionFact::Middleware(MiddlewareFact {
            schema_version: 1,
            id: allocator.next_id("middleware"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            router: route.receiver.clone(),
            middleware: hook.name.clone(),
            order,
            confidence: Confidence::Exact,
            source_span: SourceSpan::from_node(rel.to_string(), hook.node, "fastify_route_hook"),
            extraction_reason: "fastify_route_hook".to_string(),
        }));
        order += 1;
        if hook_has_auth_hint(&hook.name) {
            push_hook_security(
                &hook.name,
                &SourceSpan::from_node(rel.to_string(), hook.node, "fastify_route_hook"),
                route_id,
                allocator,
                facts,
            );
        }
    }
}

/// Route-level lifecycle hooks from an options object: `onRequest` and
/// `preHandler`, each an identifier or array of identifiers. Inline arrow/
/// function expressions and call expressions carry no stable name and are
/// skipped deliberately — hooks mutate per-request context rather than the
/// API shape, so only named middleware surfaces as evidence.
fn options_hooks<'a>(options_node: Option<Node<'a>>, source: &str) -> Vec<HookRef<'a>> {
    const HOOK_KEYS: &[&str] = &["onRequest", "preHandler"];
    let Some(options_node) = options_node else {
        return Vec::new();
    };
    if options_node.kind() != "object" {
        return Vec::new();
    }
    let mut hooks = Vec::new();
    for (key, value) in object_properties(options_node, source) {
        if !HOOK_KEYS.contains(&key.as_str()) {
            continue;
        }
        hooks.extend(hook_refs_from_value(value, source));
    }
    hooks
}

/// Hook references from one options value: an identifier, or an array of
/// identifiers. Any other expression shape (inline arrow/function, call) is
/// skipped — see [`options_hooks`].
fn hook_refs_from_value<'a>(value: Node<'a>, source: &str) -> Vec<HookRef<'a>> {
    let mut refs = Vec::new();
    match value.kind() {
        "identifier" => refs.push(HookRef {
            name: node_text(source, value).to_string(),
            node: value,
        }),
        "array" => {
            let mut cursor = value.walk();
            for element in value.children(&mut cursor) {
                if element.kind() == "identifier" {
                    refs.push(HookRef {
                        name: node_text(source, element).to_string(),
                        node: element,
                    });
                }
            }
        }
        _ => {}
    }
    refs
}

/// Collects `instance.addHook('onRequest' | 'preHandler', name)` calls
/// across every parsed file. Only identifier hook values participate; other
/// hook lifecycle stages (`onSend`, `preValidation`, ...) do not map to
/// route-level middleware/auth evidence and are ignored.
fn collect_instance_hooks<'a>(
    contexts: &[FileContext<'a>],
    prefixes: &BTreeMap<String, String>,
) -> Vec<InstanceHookEvidence<'a>> {
    const HOOK_TYPES: &[&str] = &["onRequest", "preHandler"];
    let mut hooks = Vec::new();
    for context in contexts {
        let file = context.file;
        let source = &file.source;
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
            let Some(object) = fn_node.child_by_field_name("object") else {
                return;
            };
            if object.kind() != "identifier" || !prefixes.contains_key(node_text(source, object)) {
                return;
            }
            let Some(property) = fn_node.child_by_field_name("property") else {
                return;
            };
            if property.kind() != "property_identifier" || node_text(source, property) != "addHook"
            {
                return;
            }
            let Some(args) = node.child_by_field_name("arguments") else {
                return;
            };
            let Some(hook_type) = first_argument(args).and_then(|arg| string_content(arg, source))
            else {
                return;
            };
            if !HOOK_TYPES.contains(&hook_type.as_str()) {
                return;
            }
            let Some(middleware) = argument_at(args, 1) else {
                return;
            };
            if middleware.kind() != "identifier" {
                return;
            }
            hooks.push(InstanceHookEvidence {
                instance: node_text(source, object).to_string(),
                name: node_text(source, middleware).to_string(),
                node,
                rel: file.source_file.relative_path.clone(),
            });
        });
    }
    hooks
}

/// Maps every plugin-scope instance to its registering receiver instance
/// (`receiver.register(plugin)` where `plugin`'s scope param is the child),
/// so a hook registered on an ancestor applies to descendant scopes.
fn build_instance_scopes(contexts: &[FileContext]) -> BTreeMap<String, String> {
    let mut scopes = BTreeMap::new();
    for context in contexts {
        for registration in &context.registrations {
            if let Some(target) = &registration.target_instance {
                scopes
                    .entry(target.clone())
                    .or_insert_with(|| registration.receiver.clone());
            }
        }
    }
    scopes
}

/// The instance itself plus every ancestor reached by walking the
/// registration parent chain; cycle-safe.
fn instance_ancestors(instance: &str, scopes: &BTreeMap<String, String>) -> BTreeSet<String> {
    let mut ancestors = BTreeSet::new();
    let mut current = Some(instance.to_string());
    while let Some(name) = current
        && ancestors.insert(name.clone())
    {
        current = scopes.get(&name).cloned();
    }
    ancestors
}

/// True when a hook identifier hints at authentication. Name-heuristic
/// promotion: documented as such in the fixture README.
fn hook_has_auth_hint(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("auth")
        || lower.contains("jwt")
        || lower.contains("bearer")
        || lower.contains("apikey")
        || lower.contains("api_key")
        || lower.contains("api-key")
        || lower.contains("verifytoken")
        || lower.contains("token")
        || lower.contains("passport")
}

/// Emits the bearer [`SecurityFact`] promoted from an auth-hinted hook.
/// The scheme is keyed by the hook's own identifier so distinct hooks keep
/// distinct security schemes.
fn push_hook_security(
    hook_name: &str,
    span: &SourceSpan,
    route_id: &str,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
) {
    facts.push(ExtractionFact::Security(SecurityFact {
        schema_version: 1,
        id: allocator.next_id("security"),
        adapter_id: ADAPTER_ID.to_string(),
        route_id: route_id.to_string(),
        scheme_name: hook_name.to_string(),
        scheme: SecuritySchemeFact::Http {
            scheme: "bearer".to_string(),
            bearer_format: Some("JWT".to_string()),
        },
        metadata: None,
        confidence: Confidence::Inferred,
        source_span: span.clone(),
        extraction_reason: "fastify_hook_auth_hint".to_string(),
    }));
}

/// Resolves the documentation lifted into a [`DescriptionFact`] for a route.
/// A named handler declared in the same file contributes the comment attached
/// to its declaration; otherwise a `fastify.route({...})` registration
/// contributes the comment attached to the call itself. Shorthand calls with
/// inline handlers have no separate handler declaration to lift from.
fn route_description<'a>(
    context: &FileContext<'a>,
    route: &DetectedRoute<'a>,
) -> Option<(Node<'a>, String)> {
    let source = &context.file.source;
    if route.handler_node.kind() == "identifier"
        && let Some(declaration) =
            find_local_function_declaration(context.file, source, &route.handler)
        && let Some(doc) = attached_doc_comment(declaration, source)
    {
        return Some(doc);
    }
    if route.route_object_form {
        return attached_doc_comment(route.decl_node, source);
    }
    None
}

/// Finds the top-level `function name(...) {...}` or `const name = (...) =>`
/// declaration binding `name` in `file`, outermost-first.
fn find_local_function_declaration<'a>(
    file: &'a ParsedFile,
    source: &str,
    name: &str,
) -> Option<Node<'a>> {
    let mut found: Option<Node<'a>> = None;
    for_each_node(file, |node| {
        if found.is_some() {
            return;
        }
        let declared = match node.kind() {
            "function_declaration" => node
                .child_by_field_name("name")
                .map(|name_node| node_text(source, name_node)),
            "lexical_declaration" | "variable_declaration" => node
                .children(&mut node.walk())
                .find(|declarator| declarator.kind() == "variable_declarator")
                .and_then(|declarator| declarator.child_by_field_name("name"))
                .map(|name_node| node_text(source, name_node)),
            _ => None,
        };
        if declared == Some(name) {
            found = Some(node);
        }
    });
    found
}

/// Collects the run of comment lines ending on the row directly above `node`
/// (no blank line in between), strips their markers, and joins them with
/// single spaces. Returns the outermost comment node and the cleaned text.
fn attached_doc_comment<'a>(node: Node<'a>, source: &str) -> Option<(Node<'a>, String)> {
    // A trailing call expression sits inside an `expression_statement`; the
    // attached comment is a sibling of that statement, not of the call.
    let anchor = match node.parent() {
        Some(parent) if parent.kind() == "expression_statement" => parent,
        _ => node,
    };
    let mut segments: Vec<String> = Vec::new();
    let mut doc_node: Option<Node<'a>> = None;
    let mut current = anchor;
    let mut anchor_row = anchor.start_position().row;
    while let Some(previous) = current.prev_sibling() {
        if previous.kind() != "comment" || previous.end_position().row + 1 != anchor_row {
            break;
        }
        let gap = &source[previous.end_byte()..current.start_byte()];
        if gap.lines().skip(1).any(|line| !line.trim().is_empty()) {
            break;
        }
        segments.push(strip_comment_markers(node_text(source, previous)));
        doc_node = Some(previous);
        anchor_row = previous.start_position().row;
        current = previous;
    }
    let doc_node = doc_node?;
    segments.reverse();
    let text = segments.join(" ");
    (!text.is_empty()).then_some((doc_node, text))
}

/// Removes `//`, `///`, and block-delimiter markers from each comment line,
/// trims leading whitespace, drops empty lines.
fn strip_comment_markers(comment: &str) -> String {
    let mut segments: Vec<&str> = Vec::new();
    for raw_line in comment.lines() {
        let mut line = raw_line.trim();
        while let Some(rest) = line
            .strip_prefix("///")
            .or_else(|| line.strip_prefix("//"))
            .or_else(|| line.strip_prefix("/*"))
            .or_else(|| line.strip_prefix("*/"))
            .or_else(|| line.strip_prefix("*"))
        {
            line = rest.trim_start();
            if let Some(rest) = line.strip_suffix("*/") {
                line = rest.trim_end();
            }
        }
        if let Some(rest) = line.strip_suffix("*/") {
            line = rest.trim_end();
        }
        if !line.is_empty() {
            segments.push(line);
        }
    }
    segments.join(" ")
}

/// `fastify.route({ method, url, schema, handler })` — `method` may be a
/// single string or an array of strings, expanded into one route each.
fn parse_route_object_call<'a>(
    decl_node: Node<'a>,
    args: Node<'a>,
    source: &str,
    prefixes: &BTreeMap<String, String>,
) -> Vec<DetectedRoute<'a>> {
    let Some(options) = first_argument(args) else {
        return Vec::new();
    };
    if options.kind() != "object" {
        return Vec::new();
    }
    let mut methods: Vec<String> = Vec::new();
    let mut url: Option<String> = None;
    let mut schema_node: Option<Node> = None;
    let mut handler_node: Option<Node> = None;
    let mut hooks: Vec<HookRef> = Vec::new();
    let mut cursor = options.walk();
    for pair in options.children(&mut cursor) {
        if pair.kind() != "pair" {
            continue;
        }
        let Some(key) = pair.child_by_field_name("key") else {
            continue;
        };
        let Some(value) = pair.child_by_field_name("value") else {
            continue;
        };
        match object_key_text(key, source).as_str() {
            "method" => collect_method_values(value, source, &mut methods),
            "url" => url = string_content(value, source),
            "schema" => schema_node = Some(value),
            "handler" => handler_node = Some(value),
            "onRequest" | "preHandler" => hooks.extend(hook_refs_from_value(value, source)),
            _ => {}
        }
    }
    let Some(url) = url else {
        return Vec::new();
    };
    if !url.starts_with('/') {
        return Vec::new();
    }
    let Some(handler_node) = handler_node else {
        return Vec::new();
    };
    methods.retain(|method| method != "all");
    methods.sort();
    methods.dedup();
    methods
        .into_iter()
        .map(|method| {
            build_detected_route(
                method,
                url.clone(),
                decl_node,
                handler_node,
                schema_node,
                source,
                prefixes,
                true,
                hooks.clone(),
            )
        })
        .collect()
}

/// `fastify.get(url, options?, handler?)` shorthand forms. The handler may be
/// positional (last function argument) or nested in `options.handler`.
fn parse_shorthand_call<'a>(
    decl_node: Node<'a>,
    args: Node<'a>,
    method: &str,
    source: &str,
    prefixes: &BTreeMap<String, String>,
) -> Vec<DetectedRoute<'a>> {
    let Some(url_arg) = first_argument(args) else {
        return Vec::new();
    };
    let raw_path = match url_arg.kind() {
        "string" => string_content(url_arg, source),
        "template_string" if !has_template_substitution(url_arg) => {
            template_literal(url_arg, source)
        }
        _ => None,
    };
    let Some(raw_path) = raw_path else {
        return Vec::new();
    };
    if !raw_path.starts_with('/') {
        return Vec::new();
    }

    let mut options_node: Option<Node> = None;
    let mut handler_node: Option<Node> = None;
    for arg in real_arguments(args).into_iter().skip(1) {
        match arg.kind() {
            "object" => {
                if options_node.is_none() {
                    options_node = Some(arg);
                }
            }
            "arrow_function" | "function" | "function_expression" | "identifier" => {
                handler_node = Some(arg)
            }
            _ => {}
        }
    }
    let handler_node = match handler_node
        .or_else(|| options_node.and_then(|options| object_property(options, "handler", source)))
    {
        Some(handler) => handler,
        None => return Vec::new(),
    };
    let schema_node = options_node.and_then(|options| object_property(options, "schema", source));
    let hooks = options_hooks(options_node, source);
    vec![build_detected_route(
        method.to_string(),
        raw_path,
        decl_node,
        handler_node,
        schema_node,
        source,
        prefixes,
        false,
        hooks,
    )]
}

#[allow(clippy::too_many_arguments)]
fn build_detected_route<'a>(
    method: String,
    raw_path: String,
    decl_node: Node<'a>,
    handler_node: Node<'a>,
    schema_node: Option<Node<'a>>,
    source: &str,
    prefixes: &BTreeMap<String, String>,
    route_object_form: bool,
    hooks: Vec<HookRef<'a>>,
) -> DetectedRoute<'a> {
    let handler_name = match handler_node.kind() {
        "identifier" => node_text(source, handler_node).to_string(),
        _ => anonymous_handler_name(&method, &raw_path),
    };
    let receiver = decl_node
        .child_by_field_name("function")
        .and_then(|fn_node| fn_node.child_by_field_name("object"))
        .map(|object| node_text(source, object).to_string())
        .unwrap_or_default();
    let prefix = prefixes.get(&receiver).cloned().unwrap_or_default();
    let path = normalize_fastify_path(&join_paths(&prefix, &raw_path));
    DetectedRoute {
        method,
        path,
        handler: handler_name,
        handler_node,
        schema_node,
        decl_node,
        receiver,
        hooks,
        route_object_form,
    }
}

fn collect_method_values(value: Node, source: &str, methods: &mut Vec<String>) {
    match value.kind() {
        "string" => {
            if let Some(method) = string_content(value, source) {
                methods.push(method.to_ascii_lowercase());
            }
        }
        "array" => {
            let mut cursor = value.walk();
            for element in value.children(&mut cursor) {
                if element.kind() == "string"
                    && let Some(method) = string_content(element, source)
                {
                    methods.push(method.to_ascii_lowercase());
                }
            }
        }
        _ => {}
    }
}

fn anonymous_handler_name(method: &str, raw_path: &str) -> String {
    let cleaned: Vec<&str> = raw_path
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect();
    format!("{}_{}", method, cleaned.join("_")).to_lowercase()
}

// ---------------------------------------------------------------------------
// Sub-fact extraction (schema slots + handler signals)
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn extract_sub_facts(
    context: &FileContext,
    contexts: &[FileContext],
    route: &DetectedRoute,
    route_id: &str,
    rel: &str,
    allocator: &mut FactIdAllocator,
    emitted_schemas: &mut BTreeSet<String>,
    facts: &mut Vec<ExtractionFact>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let source = &context.file.source;

    let mut covered_statuses: BTreeSet<String> = BTreeSet::new();
    if let Some(schema_node) = route.schema_node {
        let mut cursor = schema_node.walk();
        for pair in schema_node.children(&mut cursor) {
            if pair.kind() != "pair" {
                continue;
            }
            let Some(key) = pair.child_by_field_name("key") else {
                continue;
            };
            let Some(value) = pair.child_by_field_name("value") else {
                continue;
            };
            match object_key_text(key, source).as_str() {
                "params" => {
                    let properties_node =
                        object_property(value, "properties", source).unwrap_or(value);
                    for (name, property) in object_properties(properties_node, source) {
                        let schema = convert_json_schema(
                            contexts,
                            context,
                            property,
                            rel,
                            allocator,
                            emitted_schemas,
                            facts,
                            diagnostics,
                        );
                        facts.push(ExtractionFact::Parameter(ParameterFact {
                            schema_version: 1,
                            id: allocator.next_id("parameter"),
                            adapter_id: ADAPTER_ID.to_string(),
                            route_id: route_id.to_string(),
                            handler: route.handler.clone(),
                            name,
                            location: ParameterLocation::Path,
                            required: true,
                            schema,
                            confidence: Confidence::Exact,
                            source_span: SourceSpan::from_node(
                                rel,
                                property,
                                "fastify_schema_params",
                            ),
                            extraction_reason: "fastify_schema_params".to_string(),
                        }));
                    }
                }
                "querystring" | "query" => {
                    emit_parameter_slot(
                        contexts,
                        context,
                        value,
                        ParameterLocation::Query,
                        route,
                        route_id,
                        rel,
                        allocator,
                        emitted_schemas,
                        facts,
                        diagnostics,
                    );
                }
                "headers" => {
                    emit_parameter_slot(
                        contexts,
                        context,
                        value,
                        ParameterLocation::Header,
                        route,
                        route_id,
                        rel,
                        allocator,
                        emitted_schemas,
                        facts,
                        diagnostics,
                    );
                }
                "body" => {
                    let schema = convert_json_schema(
                        contexts,
                        context,
                        value,
                        rel,
                        allocator,
                        emitted_schemas,
                        facts,
                        diagnostics,
                    );
                    let required = !required_names(value, source).is_empty();
                    facts.push(ExtractionFact::RequestBody(RequestBodyFact {
                        schema_version: 1,
                        id: allocator.next_id("request-body"),
                        adapter_id: ADAPTER_ID.to_string(),
                        route_id: route_id.to_string(),
                        handler: route.handler.clone(),
                        media_type: "application/json".to_string(),
                        schema,
                        required,
                        confidence: Confidence::Exact,
                        source_span: SourceSpan::from_node(rel, value, "fastify_schema_body"),
                        extraction_reason: "fastify_schema_body".to_string(),
                    }));
                }
                "response" => {
                    let mut cursor = value.walk();
                    for status_pair in value.children(&mut cursor) {
                        if status_pair.kind() != "pair" {
                            continue;
                        }
                        let Some(status_key) = status_pair.child_by_field_name("key") else {
                            continue;
                        };
                        let Some(status_value) = status_pair.child_by_field_name("value") else {
                            continue;
                        };
                        let Some(status) = response_status_text(status_key, source) else {
                            if let Some(wildcard) = wildcard_status_text(status_key, source) {
                                diagnostics.push(Diagnostic::warning(
                                    "CHARTE_RS_FASTIFY_WILDCARD_STATUS",
                                    format!(
                                        "Wildcard response status `{wildcard}` is not \
                                         expanded; the status entry was skipped."
                                    ),
                                    Some(ADAPTER_ID.to_string()),
                                    Some(SourceSpan::from_node(
                                        rel,
                                        status_key,
                                        "fastify_wildcard_status",
                                    )),
                                ));
                            }
                            continue;
                        };
                        let schema = convert_json_schema(
                            contexts,
                            context,
                            status_value,
                            rel,
                            allocator,
                            emitted_schemas,
                            facts,
                            diagnostics,
                        );
                        let is_null = matches!(
                            &schema,
                            SchemaRefFact::Inline {
                                schema: SchemaFactShape::Primitive { name, .. },
                            } if name == "null"
                        );
                        covered_statuses.insert(status.clone());
                        facts.push(ExtractionFact::Response(ResponseFact {
                            schema_version: 1,
                            id: allocator.next_id("response"),
                            adapter_id: ADAPTER_ID.to_string(),
                            route_id: route_id.to_string(),
                            handler: route.handler.clone(),
                            status,
                            description: String::new(),
                            media_type: if is_null {
                                None
                            } else {
                                Some("application/json".to_string())
                            },
                            schema: if is_null {
                                SchemaRefFact::Unknown
                            } else {
                                schema
                            },
                            headers: Vec::new(),
                            confidence: Confidence::Exact,
                            source_span: SourceSpan::from_node(
                                rel,
                                status_value,
                                "fastify_schema_response",
                            ),
                            extraction_reason: "fastify_schema_response".to_string(),
                        }));
                    }
                }
                _ => {}
            }
        }
    }

    let has_schema = route.schema_node.is_some();
    extract_handler_facts(
        context,
        route,
        route_id,
        rel,
        &covered_statuses,
        has_schema && route_has_schema_slot(route.schema_node, source, "querystring"),
        has_schema && route_has_schema_slot(route.schema_node, source, "headers"),
        allocator,
        facts,
    );
}

#[allow(clippy::too_many_arguments)]
fn route_has_schema_slot(schema_node: Option<Node>, source: &str, key: &str) -> bool {
    schema_node.is_some_and(|schema_node| object_property(schema_node, key, source).is_some())
}

/// Emits typed parameters from a `querystring`/`headers` JSON Schema object.
#[allow(clippy::too_many_arguments)]
fn emit_parameter_slot(
    contexts: &[FileContext],
    context: &FileContext,
    value: Node,
    location: ParameterLocation,
    route: &DetectedRoute,
    route_id: &str,
    rel: &str,
    allocator: &mut FactIdAllocator,
    emitted_schemas: &mut BTreeSet<String>,
    facts: &mut Vec<ExtractionFact>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let source = &context.file.source;
    let required = required_names(value, source);
    let properties_node = object_property(value, "properties", source).unwrap_or(value);
    for (name, property) in object_properties(properties_node, source) {
        let schema = convert_json_schema(
            contexts,
            context,
            property,
            rel,
            allocator,
            emitted_schemas,
            facts,
            diagnostics,
        );
        facts.push(ExtractionFact::Parameter(ParameterFact {
            schema_version: 1,
            id: allocator.next_id("parameter"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            handler: route.handler.clone(),
            name: name.clone(),
            location: location.clone(),
            required: required.contains(&name),
            schema,
            confidence: Confidence::Exact,
            source_span: SourceSpan::from_node(rel, property, "fastify_schema_parameter"),
            extraction_reason: "fastify_schema_parameter".to_string(),
        }));
    }
}

// ---------------------------------------------------------------------------
// JSON Schema -> SchemaFactShape conversion
// ---------------------------------------------------------------------------

/// Converts an inline JSON Schema object literal into a [`SchemaRefFact`].
///
/// Supports the `$ref`-free subset: `type`, `properties`, `required`, `items`,
/// `enum`, `format`, `additionalProperties`, `nullable`, and common numeric and
/// string constraints. Identifiers resolve against same-file schema constants
/// and constants merged in from imported files (`contexts` carries every
/// file's scope so an identifier defined elsewhere resolves in its own
/// context) and are emitted as named schema facts. Unresolved identifiers emit
/// `CHARTE_RS_FASTIFY_UNRESOLVED_SCHEMA`. `$ref`, `addSchema` references, and
/// builder-call expressions emit `CHARTE_RS_FASTIFY_UNSUPPORTED_SCHEMA_REF`.
#[allow(clippy::too_many_arguments)]
fn convert_json_schema(
    contexts: &[FileContext],
    context: &FileContext,
    node: Node,
    rel: &str,
    allocator: &mut FactIdAllocator,
    emitted_schemas: &mut BTreeSet<String>,
    facts: &mut Vec<ExtractionFact>,
    diagnostics: &mut Vec<Diagnostic>,
) -> SchemaRefFact {
    let source = &context.file.source;
    match node.kind() {
        "identifier" => {
            let name = node_text(source, node);
            let Some(constant) = context.schema_constants.get(name) else {
                diagnostics.push(unresolved_schema_diagnostic(rel, node, name));
                return SchemaRefFact::Unknown;
            };
            // The constant may live in an imported file; its body resolves in
            // the defining file's scope and is reported with that file's span.
            let def = &contexts[constant.owner];
            let const_rel = def.file.source_file.relative_path.clone();
            if emitted_schemas.insert(name.to_string()) {
                let shape = json_schema_shape(
                    contexts,
                    def,
                    constant.node,
                    &const_rel,
                    allocator,
                    emitted_schemas,
                    facts,
                    diagnostics,
                );
                facts.push(ExtractionFact::Schema(SchemaFact {
                    schema_version: 1,
                    id: allocator.next_id("schema"),
                    adapter_id: ADAPTER_ID.to_string(),
                    name: name.to_string(),
                    schema: shape,
                    confidence: Confidence::Exact,
                    source_span: SourceSpan::from_node(
                        const_rel,
                        constant.node,
                        "fastify_schema_constant",
                    ),
                    extraction_reason: "fastify_schema_constant".to_string(),
                }));
            }
            SchemaRefFact::Ref {
                name: name.to_string(),
            }
        }
        "object" => {
            if has_ref_pair(node, source) {
                diagnostics.push(unsupported_schema_diagnostic(
                    rel,
                    node,
                    "`$ref` schema references are not supported; the schema slot was left unknown.",
                ));
                return SchemaRefFact::Unknown;
            }
            SchemaRefFact::Inline {
                schema: json_schema_shape(
                    contexts,
                    context,
                    node,
                    rel,
                    allocator,
                    emitted_schemas,
                    facts,
                    diagnostics,
                ),
            }
        }
        _ => {
            diagnostics.push(unsupported_schema_diagnostic(
                rel,
                node,
                "Schema expressions such as `addSchema` references or fluent-json-schema \
                 builder chains are not supported; the schema slot was left unknown.",
            ));
            SchemaRefFact::Unknown
        }
    }
}

fn unresolved_schema_diagnostic(rel: &str, node: Node, name: &str) -> Diagnostic {
    Diagnostic::warning(
        "CHARTE_RS_FASTIFY_UNRESOLVED_SCHEMA",
        format!(
            "Schema identifier `{name}` does not resolve to a visible constant; \
             the schema slot was left unknown."
        ),
        Some(ADAPTER_ID.to_string()),
        Some(SourceSpan::from_node(
            rel,
            node,
            "fastify_unresolved_schema",
        )),
    )
}

fn unsupported_schema_diagnostic(rel: &str, node: Node, message: &str) -> Diagnostic {
    Diagnostic::warning(
        "CHARTE_RS_FASTIFY_UNSUPPORTED_SCHEMA_REF",
        message,
        Some(ADAPTER_ID.to_string()),
        Some(SourceSpan::from_node(
            rel,
            node,
            "fastify_unsupported_schema",
        )),
    )
}

/// Emits one diagnostic per `instance.addSchema({...})` registration on a
/// known Fastify instance (root factory instance or plugin scope).
fn emit_add_schema_diagnostics(
    context: &FileContext,
    prefixes: &BTreeMap<String, String>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let file = context.file;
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
        if property.kind() != "property_identifier" || node_text(source, property) != "addSchema" {
            return;
        }
        let Some(object) = fn_node.child_by_field_name("object") else {
            return;
        };
        if object.kind() != "identifier" || !prefixes.contains_key(node_text(source, object)) {
            return;
        }
        diagnostics.push(unsupported_schema_diagnostic(
            &rel,
            node,
            "`addSchema` shared schema registrations are not supported; the schema was skipped.",
        ));
    });
}

fn has_ref_pair(object_node: Node, source: &str) -> bool {
    let mut cursor = object_node.walk();
    for pair in object_node.children(&mut cursor) {
        if pair.kind() != "pair" {
            continue;
        }
        if let Some(key) = pair.child_by_field_name("key")
            && object_key_text(key, source) == "$ref"
        {
            return true;
        }
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn json_schema_shape(
    contexts: &[FileContext],
    context: &FileContext,
    node: Node,
    rel: &str,
    allocator: &mut FactIdAllocator,
    emitted_schemas: &mut BTreeSet<String>,
    facts: &mut Vec<ExtractionFact>,
    diagnostics: &mut Vec<Diagnostic>,
) -> SchemaFactShape {
    let source = &context.file.source;
    let mut type_name: Option<String> = None;
    let mut format: Option<String> = None;
    let mut properties_node: Option<Node> = None;
    let mut required: Vec<String> = Vec::new();
    let mut items_node: Option<Node> = None;
    let mut enum_values: Option<Vec<String>> = None;
    let mut additional_properties: Option<Node> = None;
    let mut nullable = false;
    let mut constraints: BTreeMap<String, String> = BTreeMap::new();

    let mut cursor = node.walk();
    for pair in node.children(&mut cursor) {
        if pair.kind() != "pair" {
            continue;
        }
        let Some(key) = pair.child_by_field_name("key") else {
            continue;
        };
        let Some(value) = pair.child_by_field_name("value") else {
            continue;
        };
        match object_key_text(key, source).as_str() {
            "type" => type_name = string_content(value, source),
            "format" => format = string_content(value, source),
            "properties" => properties_node = Some(value),
            "required" => required = string_array(value, source),
            "items" => items_node = Some(value),
            "enum" => enum_values = Some(string_array(value, source)),
            "additionalProperties" => {
                if value.kind() == "object" || value.kind() == "identifier" {
                    additional_properties = Some(value);
                }
            }
            "nullable" => nullable = value.kind() == "true",
            key_text if SCHEMA_CONSTRAINT_KEYS.contains(&key_text) => {
                if matches!(value.kind(), "string" | "number") {
                    constraints.insert(
                        key_text.to_string(),
                        scalar_literal_text(value, source).unwrap_or_default(),
                    );
                }
            }
            _ => {}
        }
    }

    let mut shape = match type_name.as_deref() {
        Some("object") => {
            let mut props = BTreeMap::new();
            if let Some(properties_node) = properties_node {
                for (name, property) in object_properties(properties_node, source) {
                    let schema = convert_json_schema(
                        contexts,
                        context,
                        property,
                        rel,
                        allocator,
                        emitted_schemas,
                        facts,
                        diagnostics,
                    );
                    props.insert(
                        name.clone(),
                        SchemaPropertyFact {
                            schema,
                            required: required.contains(&name),
                            source_span: SourceSpan::from_node(
                                String::new(),
                                property,
                                "fastify_json_schema_property",
                            ),
                        },
                    );
                }
            }
            SchemaFactShape::Object {
                properties: props,
                required,
            }
        }
        Some("array") => {
            let items = items_node
                .map(|items| {
                    convert_json_schema(
                        contexts,
                        context,
                        items,
                        rel,
                        allocator,
                        emitted_schemas,
                        facts,
                        diagnostics,
                    )
                })
                .unwrap_or(SchemaRefFact::Unknown);
            SchemaFactShape::Array {
                items: Box::new(items),
            }
        }
        Some(kind @ ("string" | "number" | "integer" | "boolean" | "null")) => {
            SchemaFactShape::Primitive {
                name: kind.to_string(),
                format,
            }
        }
        _ => match (properties_node, additional_properties) {
            (Some(properties_node), _) => {
                let mut props = BTreeMap::new();
                for (name, property) in object_properties(properties_node, source) {
                    let schema = convert_json_schema(
                        contexts,
                        context,
                        property,
                        rel,
                        allocator,
                        emitted_schemas,
                        facts,
                        diagnostics,
                    );
                    props.insert(
                        name.clone(),
                        SchemaPropertyFact {
                            schema,
                            required: required.contains(&name),
                            source_span: SourceSpan::from_node(
                                String::new(),
                                property,
                                "fastify_json_schema_property",
                            ),
                        },
                    );
                }
                SchemaFactShape::Object {
                    properties: props,
                    required,
                }
            }
            (None, Some(additional)) => {
                let additional = convert_json_schema(
                    contexts,
                    context,
                    additional,
                    rel,
                    allocator,
                    emitted_schemas,
                    facts,
                    diagnostics,
                );
                SchemaFactShape::Map {
                    additional_properties: Box::new(additional),
                }
            }
            (None, None) => SchemaFactShape::Primitive {
                name: type_name.unwrap_or_else(|| "object".to_string()),
                format,
            },
        },
    };

    if let Some(values) = enum_values {
        shape = SchemaFactShape::Enum {
            base: Box::new(shape),
            values,
        };
    }
    if !constraints.is_empty() {
        shape = SchemaFactShape::Constrained {
            schema: Box::new(shape),
            constraints,
        };
    }
    if nullable {
        shape = SchemaFactShape::Nullable {
            schema: Box::new(SchemaRefFact::Inline { schema: shape }),
        };
    }
    shape
}

// ---------------------------------------------------------------------------
// Handler signal analysis (request access, reply usage, async returns)
// ---------------------------------------------------------------------------

struct ReplyResponse<'a> {
    status: String,
    media_type: Option<String>,
    schema: SchemaRefFact,
    no_content: bool,
    node: Node<'a>,
}

struct HandlerAnalysis<'a> {
    query_params: Vec<(String, Node<'a>)>,
    header_params: Vec<(String, Node<'a>)>,
    body_present: bool,
    body_fields: BTreeSet<String>,
    body_node: Option<Node<'a>>,
    responses: Vec<ReplyResponse<'a>>,
    /// Response headers with the reply status active when each call happened.
    response_headers: Vec<(String, ResponseHeaderFact)>,
}

#[allow(clippy::too_many_arguments)]
fn extract_handler_facts(
    context: &FileContext,
    route: &DetectedRoute,
    route_id: &str,
    rel: &str,
    covered_statuses: &BTreeSet<String>,
    has_schema_query: bool,
    has_schema_headers: bool,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
) {
    let source = &context.file.source;
    let (request_var, reply_var) = handler_param_names(route.handler_node, source);
    let analysis = analyze_handler(
        route.handler_node,
        source,
        request_var.as_deref(),
        reply_var.as_deref(),
    );

    if !has_schema_query {
        for (name, node) in &analysis.query_params {
            facts.push(ExtractionFact::Parameter(ParameterFact {
                schema_version: 1,
                id: allocator.next_id("parameter"),
                adapter_id: ADAPTER_ID.to_string(),
                route_id: route_id.to_string(),
                handler: route.handler.clone(),
                name: name.clone(),
                location: ParameterLocation::Query,
                required: false,
                schema: string_schema_ref(),
                confidence: Confidence::Inferred,
                source_span: SourceSpan::from_node(rel, *node, "fastify_request_query_access"),
                extraction_reason: "fastify_request_query_access".to_string(),
            }));
        }
    }
    if !has_schema_headers {
        for (name, node) in &analysis.header_params {
            facts.push(ExtractionFact::Parameter(ParameterFact {
                schema_version: 1,
                id: allocator.next_id("parameter"),
                adapter_id: ADAPTER_ID.to_string(),
                route_id: route_id.to_string(),
                handler: route.handler.clone(),
                name: name.clone(),
                location: ParameterLocation::Header,
                required: false,
                schema: string_schema_ref(),
                confidence: Confidence::Inferred,
                source_span: SourceSpan::from_node(rel, *node, "fastify_request_header_access"),
                extraction_reason: "fastify_request_header_access".to_string(),
            }));
        }
    }

    if analysis.body_present && !route_has_body_schema(route.schema_node, source) {
        let schema = if analysis.body_fields.is_empty() {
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
                        source_span: SourceSpan::from_node(
                            rel,
                            analysis.body_node.unwrap_or(route.decl_node),
                            "fastify_request_body_field",
                        ),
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
                "fastify_request_body_access",
            ),
            extraction_reason: "fastify_request_body_access".to_string(),
        }));
    }

    // Reply-driven responses, skipping statuses already covered by the route's
    // `schema.response` block.
    let mut emitted_statuses: BTreeSet<String> = covered_statuses.clone();
    for response in &analysis.responses {
        if response.no_content {
            if emitted_statuses.insert(response.status.clone()) {
                facts.push(ExtractionFact::Response(ResponseFact {
                    schema_version: 1,
                    id: allocator.next_id("response"),
                    adapter_id: ADAPTER_ID.to_string(),
                    route_id: route_id.to_string(),
                    handler: route.handler.clone(),
                    status: response.status.clone(),
                    description: String::new(),
                    media_type: None,
                    schema: SchemaRefFact::Unknown,
                    headers: Vec::new(),
                    confidence: Confidence::Inferred,
                    source_span: SourceSpan::from_node(rel, response.node, "fastify_reply_send"),
                    extraction_reason: "fastify_reply_send".to_string(),
                }));
            }
            continue;
        }
        if !emitted_statuses.insert(response.status.clone()) {
            continue;
        }
        let media_type = response
            .media_type
            .clone()
            .unwrap_or_else(|| "application/json".to_string());
        facts.push(ExtractionFact::Response(ResponseFact {
            schema_version: 1,
            id: allocator.next_id("response"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            handler: route.handler.clone(),
            status: response.status.clone(),
            description: String::new(),
            media_type: Some(media_type),
            schema: response.schema.clone(),
            headers: Vec::new(),
            confidence: Confidence::Inferred,
            source_span: SourceSpan::from_node(rel, response.node, "fastify_reply_send"),
            extraction_reason: "fastify_reply_send".to_string(),
        }));
    }

    // Async handler return values fill uncovered statuses (default 200).
    if is_async_function(route.handler_node) {
        let return_values = bare_return_values(route.handler_node, source, reply_var.as_deref());
        for (value, node) in return_values {
            if !emitted_statuses.insert("200".to_string()) {
                continue;
            }
            let schema = value
                .map(|value| schema_from_js_value(value, source))
                .unwrap_or(SchemaRefFact::Unknown);
            let is_plain_text = matches!(
                &schema,
                SchemaRefFact::Inline {
                    schema: SchemaFactShape::Primitive { name, .. },
                } if name == "string"
            ) || value.is_some_and(|value| value.kind() == "string");
            let media_type = if is_plain_text {
                "text/plain".to_string()
            } else {
                "application/json".to_string()
            };
            facts.push(ExtractionFact::Response(ResponseFact {
                schema_version: 1,
                id: allocator.next_id("response"),
                adapter_id: ADAPTER_ID.to_string(),
                route_id: route_id.to_string(),
                handler: route.handler.clone(),
                status: "200".to_string(),
                description: String::new(),
                media_type: Some(media_type),
                schema,
                headers: Vec::new(),
                confidence: Confidence::Inferred,
                source_span: SourceSpan::from_node(rel, node, "fastify_async_return"),
                extraction_reason: "fastify_async_return".to_string(),
            }));
            break;
        }
    }

    // Response headers attach to the response of the reply status active when
    // each header call happened; fall back to the route's first response.
    for (target_status, header) in &analysis.response_headers {
        let mut applied = false;
        for fact in facts.iter_mut().rev() {
            if let ExtractionFact::Response(response) = fact
                && response.route_id == route_id
                && response.status == *target_status
            {
                response.headers.push(header.clone());
                applied = true;
                break;
            }
        }
        if !applied {
            for fact in facts.iter_mut() {
                if let ExtractionFact::Response(response) = fact
                    && response.route_id == route_id
                {
                    response.headers.push(header.clone());
                    break;
                }
            }
        }
    }
}

fn string_schema_ref() -> SchemaRefFact {
    SchemaRefFact::Inline {
        schema: SchemaFactShape::Primitive {
            name: "string".to_string(),
            format: None,
        },
    }
}

fn route_has_body_schema(schema_node: Option<Node>, source: &str) -> bool {
    schema_node.is_some_and(|schema_node| object_property(schema_node, "body", source).is_some())
}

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

fn first_function_param(node: Node, source: &str) -> Option<String> {
    let params = node.child_by_field_name("parameters")?;
    let mut cursor = params.walk();
    for child in params.children(&mut cursor) {
        match child.kind() {
            "required_parameter" | "optional_parameter" => {
                if let Some(ident) = child.child_by_field_name("pattern")
                    && ident.kind() == "identifier"
                {
                    return Some(node_text(source, ident).to_string());
                }
            }
            "identifier" => return Some(node_text(source, child).to_string()),
            _ => {}
        }
    }
    None
}

fn is_async_function(node: Node) -> bool {
    let mut cursor = node.walk();
    node.children(&mut cursor)
        .any(|child| child.kind() == "async")
}

fn analyze_handler<'a>(
    handler_node: Node<'a>,
    source: &str,
    request_var: Option<&str>,
    reply_var: Option<&str>,
) -> HandlerAnalysis<'a> {
    let mut query_params: Vec<(String, Node)> = Vec::new();
    let mut header_params: Vec<(String, Node)> = Vec::new();
    let mut body_present = false;
    let mut body_fields: BTreeSet<String> = BTreeSet::new();
    let mut body_node: Option<Node> = None;
    let mut responses: Vec<ReplyResponse> = Vec::new();
    let mut response_headers: Vec<(String, ResponseHeaderFact)> = Vec::new();
    let mut pending_status = String::from("200");
    let mut content_type: Option<String> = None;

    for_each_node_from(handler_node, |node| {
        if (node.kind() == "member_expression" || node.kind() == "subscript_expression")
            && let (Some(req), Some(segs)) = (request_var, access_segments(node, source))
        {
            if segs.first().map(String::as_str) == Some(req) && segs.len() >= 3 {
                match segs[1].as_str() {
                    "query" => query_params.push((segs[2].clone(), node)),
                    "headers" => header_params.push((segs[2].clone(), node)),
                    "body" => {
                        body_present = true;
                        body_fields.insert(segs[2].clone());
                        if body_node.is_none() {
                            body_node = Some(node);
                        }
                    }
                    _ => {}
                }
            } else if let Some(req) = request_var
                && segs.first().map(String::as_str) == Some(req)
                && segs.len() == 2
                && segs[1] == "body"
            {
                body_present = true;
                if body_node.is_none() {
                    body_node = Some(node);
                }
            }
        }

        if node.kind() != "call_expression" {
            return;
        }
        let base = call_base(node, source);
        let prop = call_property(node, source);

        if let Some(req) = request_var
            && base.as_deref() == Some(req)
            && matches!(prop.as_deref(), Some("get") | Some("header"))
            && let Some(name) = first_string_arg(node, source)
        {
            header_params.push((name, node));
        }
        if let Some(reply) = reply_var {
            if base.as_deref() != Some(reply) {
                return;
            }
            match prop.as_deref() {
                Some("code") | Some("status") => {
                    if let Some(status) = first_number_arg(node, source) {
                        pending_status = status;
                    }
                }
                Some("type") => {
                    content_type = first_string_arg(node, source);
                }
                Some("send") => {
                    let value = first_arg_value(node);
                    let no_content = value.is_none();
                    let schema = value
                        .map(|value| schema_from_js_value(value, source))
                        .unwrap_or(SchemaRefFact::Unknown);
                    let status = chained_reply_status(node, source)
                        .unwrap_or_else(|| pending_status.clone());
                    responses.push(ReplyResponse {
                        status,
                        media_type: content_type.clone(),
                        schema,
                        no_content,
                        node,
                    });
                    pending_status = String::from("200");
                }
                Some("header") => {
                    if let Some(name) = first_string_arg(node, source) {
                        let args = node.child_by_field_name("arguments");
                        let value = args
                            .and_then(|args| argument_at(args, 1))
                            .and_then(|value| string_content(value, source));
                        response_headers.push((
                            pending_status.clone(),
                            ResponseHeaderFact {
                                name,
                                value,
                                source_span: SourceSpan::from_node(
                                    String::new(),
                                    node,
                                    "fastify_reply_header",
                                ),
                            },
                        ));
                    }
                }
                Some("headers") => {
                    let args = node.child_by_field_name("arguments");
                    if let Some(object) = args.and_then(|args| first_arg_value(args))
                        && object.kind() == "object"
                    {
                        let mut cursor = object.walk();
                        for pair in object.children(&mut cursor) {
                            if pair.kind() != "pair" {
                                continue;
                            }
                            if let Some(key) = pair.child_by_field_name("key") {
                                response_headers.push((
                                    pending_status.clone(),
                                    ResponseHeaderFact {
                                        name: object_key_text(key, source),
                                        value: None,
                                        source_span: SourceSpan::from_node(
                                            String::new(),
                                            pair,
                                            "fastify_reply_headers",
                                        ),
                                    },
                                ));
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    });

    HandlerAnalysis {
        query_params,
        header_params,
        body_present,
        body_fields,
        body_node,
        responses,
        response_headers,
    }
}

/// Status from `.code(n)`/`.status(n)` links inside the same reply chain, e.g.
/// the 204 in `reply.code(204).send()`. The inner call is visited after the
/// outer `send` during traversal, so the chain is inspected directly.
fn chained_reply_status(call: Node, source: &str) -> Option<String> {
    let mut cur = call.child_by_field_name("function")?;
    loop {
        if cur.kind() != "member_expression" {
            return None;
        }
        cur = cur.child_by_field_name("object")?;
        if cur.kind() != "call_expression" {
            return None;
        }
        if let Some(prop) = call_property(cur, source)
            && (prop == "code" || prop == "status")
            && let Some(status) = first_number_arg(cur, source)
        {
            return Some(status);
        }
        cur = cur.child_by_field_name("function")?;
    }
}

fn bare_return_values<'a>(
    handler_node: Node<'a>,
    source: &str,
    reply_var: Option<&str>,
) -> Vec<(Option<Node<'a>>, Node<'a>)> {
    let mut out = Vec::new();
    collect_return_values(handler_node, source, reply_var, &mut out, true);
    out
}

/// Collects `return <expr>` statements that do not route through the reply
/// variable, plus a concise arrow handler's expression body. Nested functions
/// are not descended into.
fn collect_return_values<'a>(
    node: Node<'a>,
    source: &str,
    reply_var: Option<&str>,
    out: &mut Vec<(Option<Node<'a>>, Node<'a>)>,
    is_root: bool,
) {
    if !is_root
        && matches!(
            node.kind(),
            "arrow_function" | "function" | "function_expression" | "function_declaration"
        )
    {
        return;
    }

    if node.kind() == "return_statement" {
        let inner = real_arguments(node)
            .into_iter()
            .next()
            .and_then(|value| unwrap_parentheses(value));
        let is_reply_routed = inner.is_some_and(|value| {
            reply_var.is_some_and(|reply| call_base(value, source).as_deref() == Some(reply))
        });
        if !is_reply_routed {
            out.push((inner, node));
        }
        return;
    }

    // Concise arrow bodies (`async () => ({ ok: true })`).
    if is_root
        && node.kind() == "arrow_function"
        && let Some(body) = node
            .child_by_field_name("body")
            .and_then(|body| unwrap_parentheses(body))
        && body.kind() != "statement_block"
        && !reply_var.is_some_and(|reply| call_base(body, source).as_deref() == Some(reply))
    {
        out.push((Some(body), node));
    }

    let count = node.child_count() as u32;
    for i in 0..count {
        if let Some(child) = node.child(i) {
            collect_return_values(child, source, reply_var, out, false);
        }
    }
}

/// Strips wrapping parentheses: `({ ok: true })` -> the object literal.
fn unwrap_parentheses<'a>(node: Node<'a>) -> Option<Node<'a>> {
    let mut cur = node;
    while cur.kind() == "parenthesized_expression" {
        cur = real_arguments(cur).into_iter().next()?;
    }
    Some(cur)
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
/// segments left-to-right (e.g. `["request", "query", "limit"]`).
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

/// Leftmost identifier of a call's target, e.g. `reply` for
/// `reply.code(204).send()`.
fn call_base(call: Node, source: &str) -> Option<String> {
    let mut cur = call.child_by_field_name("function")?;
    loop {
        match cur.kind() {
            "member_expression" => cur = cur.child_by_field_name("object")?,
            "call_expression" => cur = cur.child_by_field_name("function")?,
            "parenthesized_expression" => cur = real_arguments(cur).into_iter().next()?,
            "identifier" => return Some(node_text(source, cur).to_string()),
            _ => return None,
        }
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

/// The value of `key` in an object literal, when present.
fn object_property<'a>(object_node: Node<'a>, key: &str, source: &str) -> Option<Node<'a>> {
    let mut cursor = object_node.walk();
    for pair in object_node.children(&mut cursor) {
        if pair.kind() != "pair" {
            continue;
        }
        if let Some(pair_key) = pair.child_by_field_name("key")
            && object_key_text(pair_key, source) == key
        {
            return pair.child_by_field_name("value");
        }
    }
    None
}

/// `(key, value-node)` pairs of an object literal in source order.
fn object_properties<'a>(object_node: Node<'a>, source: &str) -> Vec<(String, Node<'a>)> {
    let mut out = Vec::new();
    let mut cursor = object_node.walk();
    for pair in object_node.children(&mut cursor) {
        if pair.kind() != "pair" {
            continue;
        }
        let Some(key) = pair.child_by_field_name("key") else {
            continue;
        };
        let Some(value) = pair.child_by_field_name("value") else {
            continue;
        };
        out.push((object_key_text(key, source), value));
    }
    out
}

fn object_key_text(key: Node, source: &str) -> String {
    match key.kind() {
        "property_identifier" => node_text(source, key).to_string(),
        "string" => string_content(key, source).unwrap_or_default(),
        "number" => node_text(source, key).to_string(),
        _ => node_text(source, key).to_string(),
    }
}

/// Names listed in a JSON Schema `required: [...]` array.
fn required_names(object_node: Node, source: &str) -> Vec<String> {
    object_property(object_node, "required", source)
        .map(|array_node| string_array(array_node, source))
        .unwrap_or_default()
}

fn string_array(array_node: Node, source: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cursor = array_node.walk();
    for element in array_node.children(&mut cursor) {
        if element.kind() == "string"
            && let Some(text) = string_content(element, source)
        {
            out.push(text);
        }
    }
    out
}

/// Wildcard response status class keys (`'1xx'`..`'5xx'`).
fn wildcard_status_text(key: Node, source: &str) -> Option<String> {
    let text = string_content(key, source)?;
    let bytes = text.as_bytes();
    if bytes.len() == 3 && (b'1'..=b'5').contains(&bytes[0]) && bytes[1] == b'x' && bytes[2] == b'x'
    {
        Some(text)
    } else {
        None
    }
}

/// Raw literal text of a string or number node without quotes.
fn scalar_literal_text(node: Node, source: &str) -> Option<String> {
    match node.kind() {
        "string" => string_content(node, source),
        "number" | "true" | "false" => Some(node_text(source, node).to_string()),
        _ => None,
    }
}

/// Numeric response status keys only; wildcard class keys such as `'2xx'` are
/// rejected here and reported by the caller as `CHARTE_RS_FASTIFY_WILDCARD_STATUS`.
fn response_status_text(key: Node, source: &str) -> Option<String> {
    match key.kind() {
        "number" => Some(node_text(source, key).to_string()),
        "string" => {
            let text = string_content(key, source)?;
            if !text.is_empty() && text.chars().all(|c| c.is_ascii_digit()) {
                Some(text)
            } else {
                None
            }
        }
        _ => None,
    }
}

fn string_content(node: Node, source: &str) -> Option<String> {
    if node.kind() != "string" {
        return None;
    }
    let mut out = String::new();
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.kind() == "string_fragment" {
            out.push_str(node_text(source, child));
        }
    }
    Some(out)
}

fn real_arguments(args: Node) -> Vec<Node> {
    let mut out = Vec::new();
    let mut cursor = args.walk();
    for child in args.children(&mut cursor) {
        if child.is_named() && child.kind() != "comment" {
            out.push(child);
        }
    }
    out
}

fn first_argument(args: Node) -> Option<Node> {
    real_arguments(args).into_iter().next()
}

fn argument_at(args: Node, index: usize) -> Option<Node> {
    real_arguments(args).into_iter().nth(index)
}

fn first_string_arg(call: Node, source: &str) -> Option<String> {
    let args = call.child_by_field_name("arguments")?;
    let first = first_argument(args)?;
    string_content(first, source)
}

fn first_number_arg(call: Node, source: &str) -> Option<String> {
    let args = call.child_by_field_name("arguments")?;
    let first = first_argument(args)?;
    if first.kind() == "number" {
        Some(node_text(source, first).to_string())
    } else {
        None
    }
}

fn first_arg_value(call: Node) -> Option<Node> {
    let args = call.child_by_field_name("arguments")?;
    first_argument(args)
}

fn has_template_substitution(node: Node) -> bool {
    let mut stack = vec![node];
    while let Some(n) = stack.pop() {
        if n.kind() == "template_substitution" {
            return true;
        }
        let count = n.child_count() as u32;
        for i in 0..count {
            if let Some(c) = n.child(i) {
                stack.push(c);
            }
        }
    }
    false
}

fn template_literal(node: Node, source: &str) -> Option<String> {
    if node.kind() != "template_string" {
        return None;
    }
    let mut out = String::new();
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.kind() == "string_fragment" {
            out.push_str(node_text(source, child));
        }
    }
    Some(out)
}

/// Payload shape inference for reply/return values.
fn schema_from_js_value(node: Node, source: &str) -> SchemaRefFact {
    if node.kind() == "parenthesized_expression" {
        return real_arguments(node)
            .into_iter()
            .next()
            .map(|inner| schema_from_js_value(inner, source))
            .unwrap_or(SchemaRefFact::Unknown);
    }
    match node.kind() {
        "object" => {
            let mut properties = BTreeMap::new();
            let mut required = Vec::new();
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                if child.kind() == "pair" {
                    let key = child.child_by_field_name("key");
                    let value = child.child_by_field_name("value");
                    let name = match key {
                        Some(k) if k.kind() == "property_identifier" => {
                            node_text(source, k).to_string()
                        }
                        Some(k) if k.kind() == "string" => {
                            string_content(k, source).unwrap_or_default()
                        }
                        _ => continue,
                    };
                    let schema = value
                        .map(|v| schema_from_js_value(v, source))
                        .unwrap_or(SchemaRefFact::Unknown);
                    properties.insert(
                        name.clone(),
                        SchemaPropertyFact {
                            schema,
                            required: true,
                            source_span: SourceSpan::from_node(
                                String::new(),
                                child,
                                "fastify_reply_payload_property",
                            ),
                        },
                    );
                    required.push(name);
                } else if child.kind() == "shorthand_property_identifier" {
                    let name = node_text(source, child).to_string();
                    properties.insert(
                        name.clone(),
                        SchemaPropertyFact {
                            schema: SchemaRefFact::Unknown,
                            required: true,
                            source_span: SourceSpan::from_node(
                                String::new(),
                                child,
                                "fastify_reply_payload_property",
                            ),
                        },
                    );
                    required.push(name);
                }
            }
            SchemaRefFact::Inline {
                schema: SchemaFactShape::Object {
                    properties,
                    required,
                },
            }
        }
        "array" => {
            let mut cursor = node.walk();
            let first_elem = node
                .children(&mut cursor)
                .find(|c| {
                    matches!(
                        c.kind(),
                        "object" | "array" | "string" | "number" | "true" | "false"
                    )
                })
                .map(|c| schema_from_js_value(c, source))
                .unwrap_or(SchemaRefFact::Unknown);
            SchemaRefFact::Inline {
                schema: SchemaFactShape::Array {
                    items: Box::new(first_elem),
                },
            }
        }
        "string" => SchemaRefFact::Inline {
            schema: SchemaFactShape::Primitive {
                name: "string".to_string(),
                format: None,
            },
        },
        "number" => SchemaRefFact::Inline {
            schema: SchemaFactShape::Primitive {
                name: "number".to_string(),
                format: None,
            },
        },
        "true" | "false" => SchemaRefFact::Inline {
            schema: SchemaFactShape::Primitive {
                name: "boolean".to_string(),
                format: None,
            },
        },
        _ => SchemaRefFact::Unknown,
    }
}

/// Normalizes Fastify `:param` tokens to OpenAPI `{param}` templates.
fn normalize_fastify_path(path: &str) -> String {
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

fn join_paths(base: &str, path: &str) -> String {
    if base.is_empty() {
        return path.to_string();
    }
    if path.is_empty() {
        return base.to_string();
    }
    let b = base.strip_suffix('/').unwrap_or(base);
    let p = if path.starts_with('/') {
        path.to_string()
    } else {
        format!("/{}", path)
    };
    format!("{}{}", b, p)
}
