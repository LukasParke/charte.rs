use std::collections::{BTreeMap, BTreeSet};

use tree_sitter::Node;

use crate::{
    adapters::{AdapterContext, FactIdAllocator, FrameworkAdapter},
    diagnostics::Diagnostic,
    facts::{
        Confidence, DescriptionFact, ExtractionFact, MiddlewareFact, ParameterFact,
        ParameterLocation, RequestBodyFact, ResponseFact, ResponseHeaderFact, RouteFact,
        SchemaFact, SchemaFactShape, SchemaPropertyFact, SchemaRefFact, SecurityFact,
        SecuritySchemeFact, SourceSpan, TagFact, node_text,
    },
    parser::ParsedFile,
    workspace::Language,
};

const ADAPTER_ID: &str = "typescript/nestjs";

/// Verb decorators mapped to the HTTP methods they register. `@All` registers
/// every standard method, mirroring NestJS routing semantics.
const VERB_METHODS: &[(&str, &[&str])] = &[
    ("Get", &["get"]),
    ("Post", &["post"]),
    ("Put", &["put"]),
    ("Patch", &["patch"]),
    ("Delete", &["delete"]),
    ("Options", &["options"]),
    ("Head", &["head"]),
    (
        "All",
        &["delete", "get", "head", "options", "patch", "post", "put"],
    ),
];

pub struct NestjsAdapter;

impl FrameworkAdapter for NestjsAdapter {
    fn id(&self) -> &'static str {
        ADAPTER_ID
    }

    fn language(&self) -> Language {
        Language::TypeScript
    }

    fn framework(&self) -> &'static str {
        "nestjs"
    }

    fn matches(&self, context: &AdapterContext<'_>) -> bool {
        context
            .parsed_files
            .iter()
            .any(|f| f.source_file.language == Language::TypeScript && uses_nestjs(&f.source))
    }

    fn extract(
        &self,
        context: &AdapterContext<'_>,
        facts: &mut Vec<ExtractionFact>,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        let ts_candidates: Vec<&ParsedFile> = context
            .parsed_files
            .iter()
            .filter(|f| f.source_file.language == Language::TypeScript)
            .collect();
        // Controllers registered through `@Module({ controllers: [...] })` are
        // extracted even when their file does not import @nestjs/common
        // directly (e.g. decorators re-exported from a shared barrel).
        let module_controller_files = build_module_controller_files(&ts_candidates);
        let ts_files: Vec<&ParsedFile> = ts_candidates
            .into_iter()
            .filter(|f| {
                uses_nestjs(&f.source)
                    || module_controller_files.contains(&f.source_file.relative_path)
            })
            .collect();

        let mut allocator = FactIdAllocator::new(facts.len());
        for file in &ts_files {
            extract_file(file, &mut allocator, facts, diagnostics);
        }
    }
}

fn uses_nestjs(source: &str) -> bool {
    source.contains("'@nestjs/common'") || source.contains("\"@nestjs/common\"")
}

// ---------------------------------------------------------------------------
// @Module controllers discovery
// ---------------------------------------------------------------------------

/// Resolves the files defining controllers registered through
/// `@Module({ controllers: [...] })`, using an import map over all scanned
/// TypeScript files (the same import/export map approach as express.rs
/// `build_router_prefixes`).
fn build_module_controller_files(files: &[&ParsedFile]) -> BTreeSet<String> {
    let all_paths: BTreeSet<String> = files
        .iter()
        .map(|f| f.source_file.relative_path.clone())
        .collect();
    // Local import bindings per file: binding name -> module specifier.
    let mut imports: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    // Files declaring `@Controller(...)` classes: file -> class names.
    let mut controller_classes: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

    for file in files {
        let source = &file.source;
        let rel = &file.source_file.relative_path;
        let mut class_names: Vec<String> = Vec::new();
        for_each_node(file, |node| match node.kind() {
            "import_statement" => {
                for (binding, specifier) in import_bindings(node, source) {
                    imports
                        .entry(rel.clone())
                        .or_default()
                        .insert(binding, specifier);
                }
            }
            "class_declaration" => {
                if let Some(name) = class_name(node, source) {
                    let decorators = decorator_calls(node, source);
                    if decorators.iter().any(|d| d.name == "Controller") {
                        class_names.push(name);
                    }
                }
            }
            _ => {}
        });
        if !class_names.is_empty() {
            controller_classes.insert(rel.clone(), class_names.into_iter().collect());
        }
    }

    let mut registered: BTreeSet<String> = BTreeSet::new();
    for file in files {
        let source = &file.source;
        let rel = &file.source_file.relative_path;
        let file_imports = imports.get(rel);
        for_each_node(file, |node| {
            if node.kind() != "class_declaration" {
                return;
            }
            let decorators = decorator_calls(node, source);
            let Some(module_decorator) = decorators.iter().find(|d| d.name == "Module") else {
                return;
            };
            for ident in module_controller_idents(module_decorator.call, source) {
                // Locally declared controller class.
                if controller_classes
                    .get(rel)
                    .is_some_and(|names| names.contains(&ident))
                {
                    registered.insert(rel.clone());
                    continue;
                }
                // Imported symbol: resolve through the import map.
                if let Some(specifier) = file_imports.and_then(|m| m.get(&ident))
                    && let Some(target) = resolve_relative_import(specifier, rel, &all_paths)
                {
                    registered.insert(target);
                }
            }
        });
    }
    registered
}

/// Extracts `(local binding, module specifier)` pairs from an
/// `import { A, B as C } from './x'` statement.
fn import_bindings(statement: Node<'_>, source: &str) -> Vec<(String, String)> {
    let Some(specifier_node) = statement
        .child_by_field_name("source")
        .and_then(|s| string_content(s, source))
    else {
        return Vec::new();
    };
    let Some(clause) = child_of_kind(statement, "import_clause") else {
        return Vec::new();
    };
    let Some(named) = child_of_kind(clause, "named_imports") else {
        return Vec::new();
    };
    named_children(named)
        .into_iter()
        .filter(|c| c.kind() == "import_specifier")
        .filter_map(|spec| {
            let name = spec.child_by_field_name("name")?;
            let alias = spec.child_by_field_name("alias");
            let binding = alias.unwrap_or(name);
            Some((
                node_text(source, binding).to_string(),
                specifier_node.clone(),
            ))
        })
        .collect()
}

/// Collects the identifier entries of a `@Module({ controllers: [...] })`
/// decorator's controllers array.
fn module_controller_idents(call: Node<'_>, source: &str) -> Vec<String> {
    let Some(args) = call.child_by_field_name("arguments") else {
        return Vec::new();
    };
    let Some(object) = first_argument(args) else {
        return Vec::new();
    };
    if object.kind() != "object" {
        return Vec::new();
    }
    let Some(controllers_pair) = named_children(object).into_iter().find(|pair| {
        pair.kind() == "pair"
            && child_of_kind(*pair, "property_identifier")
                .is_some_and(|key| node_text(source, key) == "controllers")
    }) else {
        return Vec::new();
    };
    let Some(array) = child_of_kind(controllers_pair, "array") else {
        return Vec::new();
    };
    named_children(array)
        .into_iter()
        .filter(|c| c.kind() == "identifier")
        .map(|c| node_text(source, c).to_string())
        .collect()
}

/// Resolves a relative import specifier against the importing file's
/// directory, returning the matching scanned file's relative path.
fn resolve_relative_import(
    specifier: &str,
    from_rel: &str,
    all_paths: &BTreeSet<String>,
) -> Option<String> {
    let spec = specifier.strip_prefix('.')?;
    let dir = std::path::Path::new(from_rel).parent()?;
    let mut joined = dir.to_path_buf();
    for part in spec.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            joined.pop();
        } else {
            joined.push(part);
        }
    }
    let base = joined.to_string_lossy().into_owned();
    [
        base.clone(),
        format!("{}.ts", base),
        format!("{}.tsx", base),
        format!("{}/index.ts", base),
    ]
    .into_iter()
    .find(|candidate| all_paths.contains(candidate))
}

// ---------------------------------------------------------------------------
// Collected declarations
// ---------------------------------------------------------------------------

/// A `@Controller(...)`-decorated class with its resolved static prefix.
struct ControllerDef<'a> {
    class_node: Node<'a>,
    name: String,
    prefix: String,
    /// `@ApiTags('x', ...)` names declared on the controller class, in
    /// declaration order, paired with the backing decorator call node.
    tags: Vec<(String, Node<'a>)>,
    /// Static `@Version('1')` value normalized to a `vN` segment.
    version: Option<String>,
    /// `@UseGuards(...)` guard identifiers on the controller class, in
    /// declaration order, paired with the backing decorator call node.
    guards: Vec<(String, Node<'a>)>,
}

/// A plain class with typed fields, emitted as a named component schema.
struct DtoDef<'a> {
    name: String,
    node: Node<'a>,
}

/// One expandable route registration: a verb decorator applied to a method.
struct RouteEntry<'a> {
    http_method: String,
    path: String,
    handler: String,
    /// Owning controller class name; the middleware `router` label.
    router: String,
    verb_call: Node<'a>,
    method_node: Node<'a>,
    /// Deduped `@ApiTags` names (class-level then method-level), paired with
    /// the backing decorator call node.
    tags: Vec<(String, Node<'a>)>,
    /// Applicable `@UseGuards(...)` guards (class-level first, then
    /// method-level) in declaration order.
    guards: Vec<(String, Node<'a>)>,
}

/// A parsed decorator: its name plus the call expression backing it.
struct Decorator<'a> {
    name: String,
    call: Node<'a>,
    args: Option<Node<'a>>,
}

/// Reads `@HttpCode`, `@Header`, and `@Redirect` decorations off a method.
struct MethodMeta<'a> {
    status: Option<String>,
    headers: Vec<ResponseHeaderFact>,
    redirect: Option<(String, String)>,
    redirect_node: Option<Node<'a>>,
}

fn extract_file(
    file: &ParsedFile,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let source = &file.source;
    let rel = file.source_file.relative_path.clone();

    let mut controllers: Vec<ControllerDef> = Vec::new();
    let mut dtos: Vec<DtoDef> = Vec::new();
    let mut dto_names: BTreeSet<String> = BTreeSet::new();

    for_each_node(file, |node| {
        if node.kind() != "class_declaration" {
            return;
        }
        let Some(name) = class_name(node, source) else {
            return;
        };
        let decorators = decorator_calls(node, source);
        if decorators.iter().any(|d| d.name == "Controller") {
            if let Some(controller) =
                as_controller(node, &name, &decorators, source, &rel, diagnostics)
            {
                controllers.push(controller);
            }
        } else if decorators.is_empty() && is_dto_candidate(node) {
            dto_names.insert(name.clone());
            dtos.push(DtoDef { name, node });
        }
    });

    // Named DTO schemas first so fact ids stay stable regardless of routes.
    dtos.sort_by_key(|d| d.node.start_byte());
    for dto in &dtos {
        emit_dto_schema(dto, source, &rel, &dto_names, allocator, facts);
    }

    let mut routes: Vec<RouteEntry> = Vec::new();
    for controller in &controllers {
        let mut methods: Vec<Node> = Vec::new();
        for_each_node_from(controller.class_node, |node| {
            if node.kind() == "method_definition" {
                methods.push(node);
            }
        });
        methods.sort_by_key(|m| m.start_byte());

        for method in methods {
            let Some(base_name) = method_name(method, source) else {
                continue;
            };
            let handler = format!("{}.{}", controller.name, base_name);
            let decorators = decorator_calls(method, source);
            let method_tags = api_tags(&decorators, source);
            let method_guards = use_guards(&decorators, source, &rel, diagnostics);
            let method_version = match decorator_version(&decorators, source) {
                Ok(version) => version,
                Err(offender) => {
                    diagnostics.push(dynamic_path_diagnostic(
                        &rel,
                        offender,
                        "NestJS method version is not a static string; the route was \
                         skipped.",
                    ));
                    continue;
                }
            };
            // Class-level tags apply to every route; method-level tags are
            // appended, matching @nestjs/swagger merge semantics.
            let mut tag_pairs: Vec<(String, Node)> = Vec::new();
            for (name, node) in controller.tags.iter().chain(method_tags.iter()) {
                if !tag_pairs.iter().any(|(existing, _)| existing == name) {
                    tag_pairs.push((name.clone(), *node));
                }
            }
            for decorator in decorators.iter() {
                let Some(expanded) = verb_methods(&decorator.name) else {
                    continue;
                };
                let path = match literal_path_arg(decorator.call, source) {
                    Ok(path) => path.unwrap_or_default(),
                    Err(offender) => {
                        diagnostics.push(dynamic_path_diagnostic(
                            &rel,
                            offender,
                            "NestJS dynamic (non-literal) route path is not supported; \
                             the route was skipped.",
                        ));
                        continue;
                    }
                };
                // A method-level @Version overrides the controller-level one;
                // the version segment precedes the controller prefix.
                let version = method_version.clone().or(controller.version.clone());
                let base = match &version {
                    Some(v) => join_paths(&format!("/{}", v), &controller.prefix),
                    None => controller.prefix.clone(),
                };
                let joined = join_paths(&base, &path);
                let joined = if joined.starts_with('/') {
                    joined
                } else {
                    format!("/{}", joined)
                };
                if has_wildcard_segment(&joined) {
                    diagnostics.push(Diagnostic::warning(
                        "CHARTE_RS_NESTJS_WILDCARD_ROUTE",
                        format!(
                            "NestJS wildcard route path '{}' is not supported; the \
                             route was skipped.",
                            joined
                        ),
                        Some(ADAPTER_ID.to_string()),
                        Some(SourceSpan::from_node(
                            rel.clone(),
                            decorator.call,
                            "nestjs_wildcard_route",
                        )),
                    ));
                    continue;
                }
                let full = normalize_nestjs_path(&joined);
                for http_method in expanded {
                    routes.push(RouteEntry {
                        http_method: (*http_method).to_string(),
                        path: full.clone(),
                        handler: handler.clone(),
                        router: controller.name.clone(),
                        verb_call: decorator.call,
                        method_node: method,
                        tags: tag_pairs.clone(),
                        guards: controller
                            .guards
                            .iter()
                            .chain(method_guards.iter())
                            .cloned()
                            .collect(),
                    });
                }
            }
        }
    }

    routes.sort_by(|a, b| {
        (a.verb_call.start_byte(), a.http_method.as_str())
            .cmp(&(b.verb_call.start_byte(), b.http_method.as_str()))
    });

    for route in &routes {
        let route_id = allocator.next_id("route");
        facts.push(ExtractionFact::Route(RouteFact {
            schema_version: 1,
            id: route_id.clone(),
            adapter_id: ADAPTER_ID.to_string(),
            method: route.http_method.clone(),
            path: route.path.clone(),
            handler: route.handler.clone(),
            confidence: Confidence::Exact,
            source_span: SourceSpan::from_node(rel.clone(), route.verb_call, "nestjs_route"),
            extraction_reason: "nestjs_route".to_string(),
        }));
        if let Some(comment) = attached_doc_comment(route.method_node)
            && let Some(text) = doc_comment_text(comment, source)
        {
            facts.push(ExtractionFact::Description(DescriptionFact {
                schema_version: 1,
                id: allocator.next_id("description"),
                adapter_id: ADAPTER_ID.to_string(),
                route_id: route_id.clone(),
                text,
                source_span: SourceSpan::from_node(rel.clone(), comment, "nestjs_doc_comment"),
                extraction_reason: "nestjs_doc_comment".to_string(),
            }));
        }
        for (tag, tag_node) in &route.tags {
            facts.push(ExtractionFact::Tag(TagFact {
                schema_version: 1,
                id: allocator.next_id("tag"),
                adapter_id: ADAPTER_ID.to_string(),
                route_id: route_id.clone(),
                name: tag.clone(),
                confidence: Confidence::Exact,
                source_span: SourceSpan::from_node(rel.clone(), *tag_node, "nestjs_api_tags"),
                extraction_reason: "nestjs_api_tags".to_string(),
            }));
        }
        for (order, (guard, node)) in route.guards.iter().enumerate() {
            facts.push(ExtractionFact::Middleware(MiddlewareFact {
                schema_version: 1,
                id: allocator.next_id("middleware"),
                adapter_id: ADAPTER_ID.to_string(),
                route_id: route_id.clone(),
                router: route.router.clone(),
                middleware: guard.clone(),
                order,
                confidence: Confidence::Exact,
                source_span: SourceSpan::from_node(rel.clone(), *node, "nestjs_use_guards"),
                extraction_reason: "nestjs_use_guards".to_string(),
            }));
        }
        // Security promotion by name hints is a heuristic: a guard whose name
        // suggests authentication promotes the route to an HTTP bearer
        // security requirement; all other guards stay middleware-only.
        for (guard, node) in &route.guards {
            if !guard_has_auth_hint(guard) {
                continue;
            }
            facts.push(ExtractionFact::Security(SecurityFact {
                schema_version: 1,
                id: allocator.next_id("security"),
                adapter_id: ADAPTER_ID.to_string(),
                route_id: route_id.clone(),
                scheme_name: guard.clone(),
                scheme: SecuritySchemeFact::Http {
                    scheme: "bearer".to_string(),
                    bearer_format: Some("JWT".to_string()),
                },
                metadata: None,
                confidence: Confidence::Inferred,
                source_span: SourceSpan::from_node(rel.clone(), *node, "nestjs_guard_auth_hint"),
                extraction_reason: "nestjs_guard_auth_hint".to_string(),
            }));
        }
        let meta = method_metadata(route.method_node, source, &rel, diagnostics);
        let (params, bodies, has_res) =
            analyze_parameters(route.method_node, source, &rel, &dto_names, diagnostics);

        for param in params {
            facts.push(ExtractionFact::Parameter(ParameterFact {
                schema_version: 1,
                id: allocator.next_id("parameter"),
                adapter_id: ADAPTER_ID.to_string(),
                route_id: route_id.clone(),
                handler: route.handler.clone(),
                name: param.name,
                location: param.location,
                required: param.required,
                schema: param.schema,
                confidence: param.confidence,
                source_span: param.span,
                extraction_reason: param.reason,
            }));
        }
        for body in bodies {
            facts.push(ExtractionFact::RequestBody(RequestBodyFact {
                schema_version: 1,
                id: allocator.next_id("request-body"),
                adapter_id: ADAPTER_ID.to_string(),
                route_id: route_id.clone(),
                handler: route.handler.clone(),
                media_type: body.media_type,
                schema: body.schema,
                required: body.required,
                confidence: body.confidence,
                source_span: body.span,
                extraction_reason: body.reason,
            }));
        }

        if has_res {
            // A hand-rolled @Res()/@Response() reply bypasses NestJS return-value
            // serialization, so nothing can be inferred from the signature.
            continue;
        }

        let status = meta
            .redirect
            .as_ref()
            .map(|(_, code)| code.clone())
            .or(meta.status)
            .unwrap_or_else(|| "200".to_string());

        if let Some(((url, _), node)) = meta.redirect.zip(meta.redirect_node) {
            let mut headers = meta.headers;
            headers.push(ResponseHeaderFact {
                name: "Location".to_string(),
                value: Some(url),
                source_span: SourceSpan::from_node(rel.clone(), node, "nestjs_redirect"),
            });
            facts.push(ExtractionFact::Response(ResponseFact {
                schema_version: 1,
                id: allocator.next_id("response"),
                adapter_id: ADAPTER_ID.to_string(),
                route_id,
                handler: route.handler.clone(),
                status,
                description: String::new(),
                media_type: None,
                schema: SchemaRefFact::Unknown,
                headers,
                confidence: Confidence::Exact,
                source_span: SourceSpan::from_node(rel.clone(), node, "nestjs_redirect"),
                extraction_reason: "nestjs_redirect".to_string(),
            }));
            continue;
        }

        let (media_type, schema, confidence, reason) =
            match return_info(route.method_node, source, &dto_names) {
                ReturnInfo::Void => (
                    None,
                    SchemaRefFact::Unknown,
                    Confidence::Inferred,
                    "nestjs_void_response",
                ),
                ReturnInfo::Untyped => (
                    None,
                    SchemaRefFact::Unknown,
                    Confidence::Unknown,
                    "nestjs_untyped_response",
                ),
                ReturnInfo::Typed(schema) => (
                    Some("application/json".to_string()),
                    schema,
                    Confidence::Inferred,
                    "nestjs_return_type",
                ),
            };
        facts.push(ExtractionFact::Response(ResponseFact {
            schema_version: 1,
            id: allocator.next_id("response"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id,
            handler: route.handler.clone(),
            status,
            description: String::new(),
            media_type,
            schema,
            headers: meta.headers,
            confidence,
            source_span: SourceSpan::from_node(rel.clone(), route.method_node, reason),
            extraction_reason: reason.to_string(),
        }));
    }
}

// ---------------------------------------------------------------------------
// Declaration scanning
// ---------------------------------------------------------------------------

fn as_controller<'a>(
    class_node: Node<'a>,
    name: &str,
    decorators: &[Decorator<'a>],
    source: &str,
    rel: &str,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<ControllerDef<'a>> {
    let decorator = decorators.iter().find(|d| d.name == "Controller")?;
    let prefix = match literal_path_arg(decorator.call, source) {
        Ok(prefix) => prefix.unwrap_or_default(),
        Err(offender) => {
            diagnostics.push(dynamic_path_diagnostic(
                rel,
                offender,
                "NestJS controller prefix is not a static string; routes on this \
                 controller were skipped.",
            ));
            return None;
        }
    };
    let version = match decorator_version(decorators, source) {
        Ok(version) => version,
        Err(offender) => {
            diagnostics.push(dynamic_path_diagnostic(
                rel,
                offender,
                "NestJS controller version is not a static string; routes on this \
                 controller were skipped.",
            ));
            return None;
        }
    };
    Some(ControllerDef {
        class_node,
        name: name.to_string(),
        prefix,
        tags: api_tags(decorators, source),
        version,
        guards: use_guards(decorators, source, rel, diagnostics),
    })
}

/// Collects `@UseGuards(...)` guard identifiers in argument order. Any
/// non-identifier argument (a call expression, member access, or literal)
/// cannot be named statically, so it emits `CHARTE_RS_NESTJS_UNRESOLVED_GUARD`
/// and is skipped.
fn use_guards<'a>(
    decorators: &[Decorator<'a>],
    source: &str,
    rel: &str,
    diagnostics: &mut Vec<Diagnostic>,
) -> Vec<(String, Node<'a>)> {
    let mut out: Vec<(String, Node<'a>)> = Vec::new();
    for decorator in decorators.iter().filter(|d| d.name == "UseGuards") {
        let Some(args) = decorator.args else {
            continue;
        };
        for arg in real_arguments(args) {
            if arg.kind() == "identifier" {
                out.push((node_text(source, arg).to_string(), decorator.call));
            } else {
                diagnostics.push(Diagnostic::warning(
                    "CHARTE_RS_NESTJS_UNRESOLVED_GUARD",
                    format!(
                        "NestJS @UseGuards argument '{}' is not a plain guard \
                         identifier; the guard was skipped.",
                        node_text(source, arg)
                    ),
                    Some(ADAPTER_ID.to_string()),
                    Some(SourceSpan::from_node(
                        rel.to_string(),
                        arg,
                        "nestjs_unresolved_guard",
                    )),
                ));
            }
        }
    }
    out
}

/// Heuristic: true when a guard identifier hints at authentication. Mirrors
/// the express.rs middleware promotion hints.
fn guard_has_auth_hint(guard: &str) -> bool {
    let lower = guard.to_ascii_lowercase();
    lower.contains("auth")
        || lower.contains("bearer")
        || lower.contains("apikey")
        || lower.contains("api_key")
        || lower.contains("api-key")
        || lower.contains("token")
        || lower.contains("passport")
        || lower.contains("jwt")
}

/// Collects `@ApiTags('a', 'b', ...)` names in declaration order, each paired
/// with the backing decorator call node for source spans.
fn api_tags<'a>(decorators: &[Decorator<'a>], source: &str) -> Vec<(String, Node<'a>)> {
    let mut out: Vec<(String, Node<'a>)> = Vec::new();
    for decorator in decorators.iter().filter(|d| d.name == "ApiTags") {
        let Some(args) = decorator.args else {
            continue;
        };
        for arg in real_arguments(args) {
            if let Some(name) = string_content(arg, source) {
                out.push((name, decorator.call));
            }
        }
    }
    out
}

/// Resolves a `@Version('1')` / `@Version('v1')` decorator to a normalized
/// `vN` segment. `Err(offender)` marks a dynamic (unsupported) version.
fn decorator_version<'a>(
    decorators: &[Decorator<'a>],
    source: &str,
) -> Result<Option<String>, Node<'a>> {
    let Some(decorator) = decorators.iter().find(|d| d.name == "Version") else {
        return Ok(None);
    };
    match literal_path_arg(decorator.call, source)? {
        Some(raw) => Ok(Some(normalize_version(&raw))),
        None => Ok(None),
    }
}

/// Normalizes a NestJS version value to a bare `vN` segment: `'1'` and
/// `'v1'` both become `v1`.
fn normalize_version(raw: &str) -> String {
    format!("v{}", raw.trim_start_matches(['v', 'V']))
}

fn is_dto_candidate(class_node: Node<'_>) -> bool {
    let Some(body) = child_of_kind(class_node, "class_body") else {
        return false;
    };
    named_children(body)
        .into_iter()
        .any(|c| c.kind() == "public_field_definition")
        && child_of_kind(class_node, "type_identifier").is_some()
}

fn emit_dto_schema(
    dto: &DtoDef<'_>,
    source: &str,
    rel: &str,
    dto_names: &BTreeSet<String>,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
) {
    let Some(body) = child_of_kind(dto.node, "class_body") else {
        return;
    };

    let mut properties = BTreeMap::new();
    let mut required: Vec<String> = Vec::new();
    let fields: Vec<Node> = named_children(body)
        .into_iter()
        .filter(|c| c.kind() == "public_field_definition")
        .collect();
    for field in fields {
        let Some(prop) = named_children(field)
            .into_iter()
            .find(|c| c.kind() == "property_identifier")
        else {
            continue;
        };
        let name = node_text(source, prop).to_string();
        let optional = has_optional_marker(field);
        let schema = type_annotation_of(field)
            .map(|ty| ts_type_schema(ty, source, dto_names))
            .unwrap_or(SchemaRefFact::Unknown);
        if !optional {
            required.push(name.clone());
        }
        properties.insert(
            name,
            SchemaPropertyFact {
                schema,
                required: !optional,
                source_span: SourceSpan::from_node(rel, field, "nestjs_dto_property"),
            },
        );
    }

    facts.push(ExtractionFact::Schema(SchemaFact {
        schema_version: 1,
        id: allocator.next_id("schema"),
        adapter_id: ADAPTER_ID.to_string(),
        name: dto.name.clone(),
        schema: SchemaFactShape::Object {
            properties,
            required,
        },
        confidence: Confidence::Inferred,
        source_span: SourceSpan::from_node(rel, dto.node, "nestjs_dto_class"),
        extraction_reason: "nestjs_dto_class".to_string(),
    }));
}

fn class_name(class_node: Node<'_>, source: &str) -> Option<String> {
    child_of_kind(class_node, "type_identifier").map(|c| node_text(source, c).to_string())
}

fn method_name(method_node: Node<'_>, source: &str) -> Option<String> {
    named_children(method_node)
        .into_iter()
        .find(|c| c.kind() == "property_identifier")
        .map(|c| node_text(source, c).to_string())
}

/// Collects the decorators of a class or member declaration. Exported
/// declarations carry their decorators on the wrapping `export_statement`, so
/// the parent is inspected too.
fn decorator_calls<'a>(node: Node<'a>, source: &str) -> Vec<Decorator<'a>> {
    // Parameter decorators are children of the parameter node itself.
    let mut out: Vec<Decorator<'a>> = Vec::new();
    for child in named_children(node) {
        if child.kind() == "decorator"
            && let Some(decorator) = as_decorator(child, source)
        {
            out.push(decorator);
        }
    }
    if !out.is_empty() {
        return out;
    }

    // Class-member decorators are siblings: they precede the decorated
    // declaration among the parent's children. Collect the decorator run
    // immediately before the node.
    let Some(parent) = node.parent() else {
        return out;
    };
    let mut pending: Vec<Decorator<'a>> = Vec::new();
    for child in named_children(parent) {
        if child.id() == node.id() {
            return pending;
        }
        if child.kind() == "decorator" {
            if let Some(decorator) = as_decorator(child, source) {
                pending.push(decorator);
            }
        } else {
            pending.clear();
        }
    }
    out
}

fn as_decorator<'a>(node: Node<'a>, source: &str) -> Option<Decorator<'a>> {
    let inner = named_children(node).into_iter().next()?;
    if inner.kind() != "call_expression" {
        return None;
    }
    let function = inner.child_by_field_name("function")?;
    if function.kind() != "identifier" {
        return None;
    }
    Some(Decorator {
        name: node_text(source, function).to_string(),
        call: inner,
        args: inner.child_by_field_name("arguments"),
    })
}

/// Returns the doc comment attached to a declaration: a contiguous run of
/// comments and decorators directly precedes it among its parent's children.
fn attached_doc_comment<'a>(node: Node<'a>) -> Option<Node<'a>> {
    let parent = node.parent()?;
    let children = named_children(parent);
    let index = children.iter().position(|c| c.id() == node.id())?;
    for child in children[..index].iter().rev() {
        match child.kind() {
            "decorator" => continue,
            "comment" => return Some(*child),
            _ => return None,
        }
    }
    None
}

/// Strips JSDoc / line-comment markers from a doc comment and collapses the
/// remaining non-empty lines into a single trimmed line. `None` when nothing
/// readable remains or the comment is not a `/** ... */` / `//...` doc.
fn doc_comment_text(comment: Node<'_>, source: &str) -> Option<String> {
    let raw = node_text(source, comment);
    let (body, block) = if let Some(rest) = raw.strip_prefix("/**") {
        (rest.strip_suffix("*/").unwrap_or(rest), true)
    } else if raw.starts_with("//") {
        (raw, false)
    } else {
        return None;
    };
    let mut lines: Vec<&str> = Vec::new();
    for line in body.lines() {
        let stripped = if block {
            line.trim()
                .strip_prefix('*')
                .unwrap_or(line.trim())
                .trim_start()
        } else {
            line.trim().trim_start_matches('/').trim_start()
        };
        if !stripped.is_empty() {
            lines.push(stripped);
        }
    }
    if lines.is_empty() {
        None
    } else {
        Some(lines.join(" "))
    }
}

fn verb_methods(name: &str) -> Option<&'static [&'static str]> {
    VERB_METHODS
        .iter()
        .find(|(decorator, _)| *decorator == name)
        .map(|(_, methods)| *methods)
}

/// Resolves a decorator's first argument as a static path piece: `Ok(None)`
/// when absent, `Ok(Some(text))` for string literals and substitution-free
/// template literals, `Err(offending_node)` for anything dynamic.
fn literal_path_arg<'a>(call: Node<'a>, source: &str) -> Result<Option<String>, Node<'a>> {
    let Some(args) = call.child_by_field_name("arguments") else {
        return Ok(None);
    };
    let Some(first) = first_argument(args) else {
        return Ok(None);
    };
    match first.kind() {
        "string" => Ok(string_content(first, source)),
        "template_string" if !has_template_substitution(first) => {
            Ok(template_literal(first, source))
        }
        _ => Err(first),
    }
}

fn method_metadata<'a>(
    method_node: Node<'a>,
    source: &str,
    rel: &str,
    diagnostics: &mut Vec<Diagnostic>,
) -> MethodMeta<'a> {
    let mut status = None;
    let mut headers: Vec<ResponseHeaderFact> = Vec::new();
    let mut redirect = None;
    let mut redirect_node = None;

    for decorator in decorator_calls(method_node, source) {
        match decorator.name.as_str() {
            "HttpCode" => {
                if let Some(code) = decorator.args.and_then(|a| number_arg(a, source, 0)) {
                    status = Some(code);
                }
            }
            "Header" => {
                let Some(name) = decorator.args.and_then(|a| string_arg(a, source, 0)) else {
                    continue;
                };
                headers.push(ResponseHeaderFact {
                    name,
                    value: decorator.args.and_then(|a| string_arg(a, source, 1)),
                    source_span: SourceSpan::from_node(
                        rel,
                        decorator.call,
                        "nestjs_response_header",
                    ),
                });
            }
            "Redirect" => {
                let url = decorator.args.and_then(|a| string_arg(a, source, 0));
                match url {
                    Some(url) => {
                        let code = decorator
                            .args
                            .and_then(|a| number_arg(a, source, 1))
                            .unwrap_or_else(|| "302".to_string());
                        redirect = Some((url, code));
                        redirect_node = Some(decorator.call);
                    }
                    None => {
                        if let Some(offender) = decorator.args.and_then(first_argument) {
                            diagnostics.push(dynamic_path_diagnostic(
                                rel,
                                offender,
                                "NestJS redirect target is not a static string; the \
                                 redirect was skipped.",
                            ));
                        }
                    }
                }
            }
            _ => {}
        }
    }

    MethodMeta {
        status,
        headers,
        redirect,
        redirect_node,
    }
}

// ---------------------------------------------------------------------------
// Parameter decorators
// ---------------------------------------------------------------------------

struct ParamOut {
    name: String,
    location: ParameterLocation,
    required: bool,
    schema: SchemaRefFact,
    confidence: Confidence,
    span: SourceSpan,
    reason: String,
}

struct BodyOut {
    media_type: String,
    schema: SchemaRefFact,
    required: bool,
    confidence: Confidence,
    span: SourceSpan,
    reason: String,
}

fn analyze_parameters(
    method_node: Node<'_>,
    source: &str,
    rel: &str,
    dto_names: &BTreeSet<String>,
    diagnostics: &mut Vec<Diagnostic>,
) -> (Vec<ParamOut>, Vec<BodyOut>, bool) {
    let mut params: Vec<ParamOut> = Vec::new();
    let mut bodies: Vec<BodyOut> = Vec::new();
    let mut has_res = false;

    let Some(formals) = method_node.child_by_field_name("parameters") else {
        return (params, bodies, has_res);
    };

    let parameters: Vec<Node> = named_children(formals)
        .into_iter()
        .filter(|c| matches!(c.kind(), "required_parameter" | "optional_parameter"))
        .collect();
    for parameter in parameters {
        let variable = parameter
            .child_by_field_name("pattern")
            .filter(|p| p.kind() == "identifier")
            .map(|p| node_text(source, p).to_string());
        let declared = type_annotation_of(parameter);

        for decorator in decorator_calls(parameter, source) {
            match decorator.name.as_str() {
                "Param" => {
                    let explicit = decorator.args.and_then(|a| string_arg(a, source, 0));
                    let Some(name) = explicit.clone().or_else(|| variable.clone()) else {
                        diagnostics.push(unsupported_param_diagnostic(rel, &decorator, "Param()"));
                        continue;
                    };
                    params.push(ParamOut {
                        location: ParameterLocation::Path,
                        required: true,
                        schema: param_schema(declared, source, dto_names),
                        confidence: if explicit.is_some() {
                            Confidence::Exact
                        } else {
                            Confidence::Inferred
                        },
                        span: SourceSpan::from_node(rel, decorator.call, "nestjs_path_param"),
                        name,
                        reason: "nestjs_path_param".to_string(),
                    });
                }
                "Query" => {
                    let Some(name) = decorator.args.and_then(|a| string_arg(a, source, 0)) else {
                        diagnostics.push(unsupported_param_diagnostic(rel, &decorator, "Query()"));
                        continue;
                    };
                    params.push(ParamOut {
                        location: ParameterLocation::Query,
                        required: false,
                        schema: param_schema(declared, source, dto_names),
                        confidence: Confidence::Inferred,
                        span: SourceSpan::from_node(rel, decorator.call, "nestjs_query_param"),
                        name,
                        reason: "nestjs_query_param".to_string(),
                    });
                }
                "Headers" => {
                    let Some(name) = decorator.args.and_then(|a| string_arg(a, source, 0)) else {
                        diagnostics.push(unsupported_param_diagnostic(
                            rel,
                            &decorator,
                            "Headers()",
                        ));
                        continue;
                    };
                    params.push(ParamOut {
                        location: ParameterLocation::Header,
                        required: false,
                        schema: param_schema(declared, source, dto_names),
                        confidence: Confidence::Inferred,
                        span: SourceSpan::from_node(rel, decorator.call, "nestjs_header_param"),
                        name,
                        reason: "nestjs_header_param".to_string(),
                    });
                }
                "Body" => {
                    if let Some(field) = decorator.args.and_then(|a| string_arg(a, source, 0)) {
                        bodies.push(BodyOut {
                            media_type: "application/json".to_string(),
                            schema: inline_object(
                                field,
                                param_schema(declared, source, dto_names),
                                decorator.call,
                                rel,
                            ),
                            required: true,
                            confidence: Confidence::Partial,
                            span: SourceSpan::from_node(rel, decorator.call, "nestjs_body_field"),
                            reason: "nestjs_body_field".to_string(),
                        });
                    } else {
                        let schema = declared
                            .map(|ty| ts_type_schema(ty, source, dto_names))
                            .unwrap_or(SchemaRefFact::Unknown);
                        let confidence = if matches!(schema, SchemaRefFact::Ref { .. }) {
                            Confidence::Exact
                        } else {
                            Confidence::Inferred
                        };
                        bodies.push(BodyOut {
                            media_type: "application/json".to_string(),
                            schema,
                            required: true,
                            confidence,
                            span: SourceSpan::from_node(rel, decorator.call, "nestjs_request_body"),
                            reason: "nestjs_request_body".to_string(),
                        });
                    }
                }
                "UploadedFile" | "UploadedFiles" => {
                    let files = decorator.name == "UploadedFiles";
                    let field = variable
                        .clone()
                        .unwrap_or_else(|| if files { "files" } else { "file" }.to_string());
                    let item = if files {
                        SchemaRefFact::Inline {
                            schema: SchemaFactShape::Array {
                                items: Box::new(binary_schema()),
                            },
                        }
                    } else {
                        binary_schema()
                    };
                    bodies.push(BodyOut {
                        media_type: "multipart/form-data".to_string(),
                        schema: inline_object(field, item, decorator.call, rel),
                        required: true,
                        confidence: Confidence::Partial,
                        span: SourceSpan::from_node(
                            rel,
                            decorator.call,
                            "nestjs_uploaded_file_body",
                        ),
                        reason: "nestjs_uploaded_file_body".to_string(),
                    });
                }
                "Res" | "Response" => {
                    has_res = true;
                }
                "Req" | "Request" | "Session" | "Next" | "Ip" | "HostParam" => {
                    diagnostics.push(unsupported_param_diagnostic(
                        rel,
                        &decorator,
                        &format!("{}()", decorator.name),
                    ));
                }
                // Swagger/custom decorators carry documentation metadata only.
                _ => {}
            }
        }
    }

    (params, bodies, has_res)
}

fn unsupported_param_diagnostic(rel: &str, decorator: &Decorator<'_>, label: &str) -> Diagnostic {
    Diagnostic::warning(
        "CHARTE_RS_NESTJS_UNSUPPORTED_PARAM_TARGET",
        format!(
            "NestJS @{label} parameter injection cannot be modeled as an OpenAPI input; \
             the parameter was skipped."
        ),
        Some(ADAPTER_ID.to_string()),
        Some(SourceSpan::from_node(
            rel,
            decorator.call,
            "nestjs_unsupported_param_target",
        )),
    )
}

fn dynamic_path_diagnostic(rel: &str, offender: Node<'_>, message: &str) -> Diagnostic {
    Diagnostic::warning(
        "CHARTE_RS_NESTJS_DYNAMIC_PATH",
        message.to_string(),
        Some(ADAPTER_ID.to_string()),
        Some(SourceSpan::from_node(rel, offender, "nestjs_dynamic_path")),
    )
}

fn param_schema(
    declared: Option<Node<'_>>,
    source: &str,
    dto_names: &BTreeSet<String>,
) -> SchemaRefFact {
    declared
        .map(|ty| ts_type_schema(ty, source, dto_names))
        .unwrap_or_else(primitive_string)
}

fn inline_object(field: String, schema: SchemaRefFact, node: Node<'_>, rel: &str) -> SchemaRefFact {
    let mut properties = BTreeMap::new();
    properties.insert(
        field.clone(),
        SchemaPropertyFact {
            schema,
            required: true,
            source_span: SourceSpan::from_node(rel, node, "nestjs_inline_body_field"),
        },
    );
    SchemaRefFact::Inline {
        schema: SchemaFactShape::Object {
            properties,
            required: vec![field],
        },
    }
}

fn binary_schema() -> SchemaRefFact {
    SchemaRefFact::Inline {
        schema: SchemaFactShape::Primitive {
            name: "string".to_string(),
            format: Some("binary".to_string()),
        },
    }
}

fn primitive_string() -> SchemaRefFact {
    SchemaRefFact::Inline {
        schema: SchemaFactShape::Primitive {
            name: "string".to_string(),
            format: None,
        },
    }
}

// ---------------------------------------------------------------------------
// TypeScript type mapping
// ---------------------------------------------------------------------------

enum ReturnInfo {
    /// `void`/`never`/`undefined` return: status-only response.
    Void,
    /// No return-type annotation at all.
    Untyped,
    Typed(SchemaRefFact),
}

fn return_info(method_node: Node<'_>, source: &str, dto_names: &BTreeSet<String>) -> ReturnInfo {
    let Some(annotation) = type_annotation_of(method_node) else {
        return ReturnInfo::Untyped;
    };
    let ty = unwrap_promise(annotation, source);
    if ty.kind() == "predefined_type"
        && matches!(node_text(source, ty), "void" | "never" | "undefined")
    {
        return ReturnInfo::Void;
    }
    ReturnInfo::Typed(ts_type_schema(ty, source, dto_names))
}

/// `Promise<T>` unwraps to `T`; every other generic stays opaque.
fn unwrap_promise<'a>(annotation: Node<'a>, source: &str) -> Node<'a> {
    if annotation.kind() != "generic_type" {
        return annotation;
    }
    let mut children = named_children(annotation).into_iter();
    let Some(name) = children.next() else {
        return annotation;
    };
    if name.kind() == "type_identifier"
        && node_text(source, name) == "Promise"
        && let Some(args) = children.find(|c| c.kind() == "type_arguments")
        && let Some(inner) = first_named_child(args)
    {
        return inner;
    }
    annotation
}

/// Maps a TypeScript type node onto an OpenAPI schema reference.
fn ts_type_schema(node: Node<'_>, source: &str, dto_names: &BTreeSet<String>) -> SchemaRefFact {
    match node.kind() {
        "predefined_type" => match node_text(source, node) {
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
            "boolean" => SchemaRefFact::Inline {
                schema: SchemaFactShape::Primitive {
                    name: "boolean".to_string(),
                    format: None,
                },
            },
            _ => SchemaRefFact::Unknown,
        },
        "type_identifier" => {
            let name = node_text(source, node).to_string();
            if dto_names.contains(&name) {
                SchemaRefFact::Ref { name }
            } else {
                SchemaRefFact::Unknown
            }
        }
        "array_type" => {
            let items = first_named_child(node)
                .map(|item| ts_type_schema(item, source, dto_names))
                .unwrap_or(SchemaRefFact::Unknown);
            SchemaRefFact::Inline {
                schema: SchemaFactShape::Array {
                    items: Box::new(items),
                },
            }
        }
        "union_type" => {
            let members: Vec<Node> = named_children(node)
                .into_iter()
                .filter(|c| {
                    !(c.kind() == "predefined_type"
                        && matches!(node_text(source, *c), "null" | "undefined"))
                })
                .collect();
            if members.len() == 1 {
                ts_type_schema(members[0], source, dto_names)
            } else {
                SchemaRefFact::Unknown
            }
        }
        _ => SchemaRefFact::Unknown,
    }
}

// ---------------------------------------------------------------------------
// Tree helpers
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

fn named_children<'a>(node: Node<'a>) -> Vec<Node<'a>> {
    let mut cursor = node.walk();
    node.children(&mut cursor)
        .filter(|c| c.is_named())
        .collect()
}

fn child_of_kind<'a>(node: Node<'a>, kind: &str) -> Option<Node<'a>> {
    named_children(node).into_iter().find(|c| c.kind() == kind)
}

fn first_named_child(node: Node<'_>) -> Option<Node<'_>> {
    named_children(node).into_iter().next()
}

/// The single type node inside a `: T` annotation.
fn type_annotation_of(node: Node<'_>) -> Option<Node<'_>> {
    first_named_child(child_of_kind(node, "type_annotation")?)
}

/// True when a declaration carries the optional marker (`?`).
fn has_optional_marker(node: Node<'_>) -> bool {
    (0..node.child_count() as u32).any(|i| node.child(i).is_some_and(|c| c.kind() == "?"))
}

fn string_content(node: Node<'_>, source: &str) -> Option<String> {
    if node.kind() != "string" {
        return None;
    }
    let mut out = String::new();
    for child in named_children(node) {
        if child.kind() == "string_fragment" {
            out.push_str(node_text(source, child));
        }
    }
    Some(out)
}

fn real_arguments(args: Node) -> Vec<Node> {
    named_children(args)
}

fn first_argument(args: Node) -> Option<Node> {
    real_arguments(args).into_iter().next()
}

fn argument_at(args: Node, index: usize) -> Option<Node> {
    real_arguments(args).into_iter().nth(index)
}
fn string_arg(args: Node, source: &str, index: usize) -> Option<String> {
    argument_at(args, index).and_then(|arg| string_content(arg, source))
}

fn number_arg(args: Node, source: &str, index: usize) -> Option<String> {
    let arg = argument_at(args, index)?;
    if arg.kind() == "number" {
        Some(node_text(source, arg).to_string())
    } else {
        None
    }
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
    for child in named_children(node) {
        if child.kind() == "string_fragment" {
            out.push_str(node_text(source, child));
        }
    }
    Some(out)
}

/// True when any `/`-separated path segment is a NestJS wildcard (`*splat`,
/// legacy `*`, or any other `*`-prefixed token).
fn has_wildcard_segment(path: &str) -> bool {
    path.split('/').any(|segment| segment.starts_with('*'))
}

/// Rewrites NestJS `:name` path tokens into OpenAPI `{name}` templates.
fn normalize_nestjs_path(path: &str) -> String {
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
        path
    } else {
        &format!("/{}", path)
    };
    format!("{}{}", b, p)
}
