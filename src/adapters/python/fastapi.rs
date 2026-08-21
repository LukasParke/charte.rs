use std::collections::{BTreeMap, BTreeSet};

use tree_sitter::Node;

use crate::{
    adapters::{AdapterContext, FactIdAllocator, FrameworkAdapter},
    diagnostics::Diagnostic,
    facts::{
        Confidence, DescriptionFact, ExtractionFact, MiddlewareFact, ParameterFact,
        ParameterLocation, RequestBodyFact, ResponseFact, RouteFact, SchemaFact, SchemaFactShape,
        SchemaPropertyFact, SchemaRefFact, SecurityFact, SecuritySchemeFact, SourceSpan, TagFact,
        node_text,
    },
    parser::ParsedFile,
    workspace::Language,
};

const ADAPTER_ID: &str = "python/fastapi";

/// HTTP method decorator names: `@app.get`, `@router.post`, ...
const HTTP_DECORATORS: &[&str] = &["get", "post", "put", "patch", "delete", "options", "head"];

/// FastAPI parameter marker calls that pin a parameter's location.
const PARAM_MARKERS: &[&str] = &["Path", "Query", "Header", "Cookie", "Body", "Form", "File"];

/// `response_class` / returned response classes mapped to media types.
const RESPONSE_CLASSES: &[(&str, &str)] = &[
    ("JSONResponse", "application/json"),
    ("ORJSONResponse", "application/json"),
    ("PlainTextResponse", "text/plain"),
    ("Response", "text/plain"),
    ("HTMLResponse", "text/html"),
    ("StreamingResponse", "application/octet-stream"),
];

pub struct FastapiAdapter;

impl FrameworkAdapter for FastapiAdapter {
    fn id(&self) -> &'static str {
        ADAPTER_ID
    }
    fn language(&self) -> Language {
        Language::Python
    }
    fn framework(&self) -> &'static str {
        "fastapi"
    }

    fn matches(&self, context: &AdapterContext<'_>) -> bool {
        context
            .parsed_files
            .iter()
            .any(|f| f.source_file.language == Language::Python && uses_fastapi(&f.source))
    }

    fn extract(
        &self,
        context: &AdapterContext<'_>,
        facts: &mut Vec<ExtractionFact>,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        let files: Vec<&ParsedFile> = context
            .parsed_files
            .iter()
            .filter(|f| f.source_file.language == Language::Python && uses_fastapi(&f.source))
            .collect();

        let models = collect_models(&files);
        let routers = build_router_table(&files);
        let schemes = collect_security_schemes(&files);
        let mut allocator = FactIdAllocator::new(facts.len());

        for file in &files {
            extract_schemas(file, &models, &mut allocator, facts);
        }
        for file in &files {
            extract_routes(
                file,
                &routers,
                &models,
                &schemes,
                &mut allocator,
                facts,
                diagnostics,
            );
        }
    }
}

fn uses_fastapi(source: &str) -> bool {
    source.contains("from fastapi") || source.contains("import fastapi")
}

// ---------------------------------------------------------------------------
// Router table (APIRouter/FastAPI variables + include_router composition)
// ---------------------------------------------------------------------------

/// An extra response declared via `responses={...}` on a router or decorator.
#[derive(Clone)]
struct ExtraResponse {
    status: String,
    description: String,
    model: Option<String>,
}

/// A dependency entry (`Depends(...)`) with its source evidence.
#[derive(Clone)]
struct DepEntry {
    name: String,
    span: SourceSpan,
}

#[derive(Default)]
struct RouterInfo {
    prefix: String,
    tags: Vec<String>,
    responses: Vec<ExtraResponse>,
    deps: Vec<DepEntry>,
}

struct Mount {
    target: String,
    source: String,
    prefix: String,
    tags: Vec<String>,
    responses: Vec<ExtraResponse>,
    deps: Vec<DepEntry>,
}

/// Effective router state after include_router composition.
#[derive(Default)]
struct EffectiveRouter {
    prefix: String,
    tags: Vec<String>,
    responses: Vec<ExtraResponse>,
    deps: Vec<DepEntry>,
}

fn build_router_table(files: &[&ParsedFile]) -> BTreeMap<String, EffectiveRouter> {
    let mut own: BTreeMap<String, RouterInfo> = BTreeMap::new();
    let mut mounts: Vec<Mount> = Vec::new();

    for file in files {
        let source = &file.source;
        let rel = file.source_file.relative_path.clone();
        for_each_node(file, |node| match node.kind() {
            "assignment" => {
                let Some(left) = node.child_by_field_name("left") else {
                    return;
                };
                if left.kind() != "identifier" {
                    return;
                }
                let Some(right) = node.child_by_field_name("right") else {
                    return;
                };
                if right.kind() != "call" {
                    return;
                }
                let Some(name) = call_function_name(right, source) else {
                    return;
                };
                if name != "APIRouter" && name != "FastAPI" {
                    return;
                }
                let var = node_text(source, left).to_string();
                own.entry(var)
                    .or_default()
                    .apply_kwargs(right, source, rel.clone());
            }
            "call" => {
                let Some(fn_node) = node.child_by_field_name("function") else {
                    return;
                };
                if fn_node.kind() != "attribute" {
                    return;
                }
                let Some(attr) = fn_node.child_by_field_name("attribute") else {
                    return;
                };
                if node_text(source, attr) != "include_router" {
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
                let Some(first) = positional_arguments(args).first().copied() else {
                    return;
                };
                if first.kind() != "identifier" {
                    return;
                }
                mounts.push(Mount {
                    target: node_text(source, object).to_string(),
                    source: node_text(source, first).to_string(),
                    prefix: keyword_argument(args, source, "prefix")
                        .and_then(|v| plain_string(v, source))
                        .unwrap_or_default(),
                    tags: keyword_argument(args, source, "tags")
                        .map(|v| string_list(v, source))
                        .unwrap_or_default(),
                    responses: keyword_argument(args, source, "responses")
                        .map(|v| extra_responses(v, source))
                        .unwrap_or_default(),
                    deps: keyword_argument(args, source, "dependencies")
                        .map(|v| dependency_entries(v, source, rel.clone()))
                        .unwrap_or_default(),
                });
            }
            _ => {}
        });
    }

    // Seed effective state with each router's own declarations.
    let mut effective: BTreeMap<String, EffectiveRouter> = BTreeMap::new();
    for (var, info) in &own {
        let entry = effective.entry(var.clone()).or_default();
        entry.prefix = info.prefix.clone();
        entry.tags = info.tags.clone();
        entry.responses = info.responses.clone();
        entry.deps = info.deps.clone();
    }

    // Compose prefixes/tags/responses/dependencies through include chains until
    // stable. Mounts are visited in source order for deterministic results.
    for _ in 0..16 {
        let mut changed = false;
        for mount in &mounts {
            let Some(source_eff) = effective.get(&mount.source) else {
                continue;
            };
            // `app.include_router(router, prefix=...)`: the router's routes
            // live under <target-prefix>/<mount-prefix>/<router-own-prefix>.
            // Composing from the router's OWN prefix (not its already-
            // composed effective prefix) keeps the fixed point convergent.
            let own_prefix = own
                .get(&mount.source)
                .map(|info| info.prefix.clone())
                .unwrap_or_default();
            let target_prefix = effective
                .get(&mount.target)
                .map(|entry| entry.prefix.clone())
                .unwrap_or_default();
            let composed_prefix =
                join_paths(&join_paths(&target_prefix, &mount.prefix), &own_prefix);
            let mut next_tags = Vec::new();
            push_unique(
                &mut next_tags,
                &effective
                    .get(&mount.source)
                    .map(|e| e.tags.clone())
                    .unwrap_or_default(),
            );
            push_unique(&mut next_tags, &source_eff.tags);
            push_unique(&mut next_tags, &mount.tags);
            push_unique(
                &mut next_tags,
                &effective
                    .get(&mount.target)
                    .map(|e| e.tags.clone())
                    .unwrap_or_default(),
            );

            let mut next_deps: Vec<DepEntry> = effective
                .get(&mount.source)
                .map(|e| e.deps.clone())
                .unwrap_or_default();
            push_unique_deps(&mut next_deps, &source_eff.deps);
            push_unique_deps(&mut next_deps, &mount.deps);
            push_unique_deps(
                &mut next_deps,
                &effective
                    .get(&mount.target)
                    .map(|e| e.deps.clone())
                    .unwrap_or_default(),
            );

            let mut next_responses: Vec<ExtraResponse> = effective
                .get(&mount.source)
                .map(|e| e.responses.clone())
                .unwrap_or_default();
            push_unique_responses(&mut next_responses, &source_eff.responses);
            push_unique_responses(&mut next_responses, &mount.responses);
            push_unique_responses(
                &mut next_responses,
                &effective
                    .get(&mount.target)
                    .map(|e| e.responses.clone())
                    .unwrap_or_default(),
            );

            if let Some(entry) = effective.get_mut(&mount.source) {
                if entry.prefix != composed_prefix
                    || entry.tags != next_tags
                    || entry.deps.len() != next_deps.len()
                    || entry.responses.len() != next_responses.len()
                {
                    changed = true;
                }
                entry.prefix = composed_prefix;
                entry.tags = next_tags;
                entry.deps = next_deps;
                entry.responses = next_responses;
            } else {
                changed = true;
                let entry = effective.entry(mount.source.clone()).or_default();
                entry.prefix = composed_prefix;
                entry.tags = next_tags;
                entry.deps = next_deps;
                entry.responses = next_responses;
            }
        }
        if !changed {
            break;
        }
    }

    effective
}

impl RouterInfo {
    fn apply_kwargs(&mut self, call: Node<'_>, source: &str, rel: String) {
        let Some(args) = call.child_by_field_name("arguments") else {
            return;
        };
        if let Some(prefix) =
            keyword_argument(args, source, "prefix").and_then(|v| plain_string(v, source))
        {
            self.prefix = prefix;
        }
        if let Some(tags) = keyword_argument(args, source, "tags") {
            self.tags = string_list(tags, source);
        }
        if let Some(responses) = keyword_argument(args, source, "responses") {
            self.responses = extra_responses(responses, source);
        }
        if let Some(deps) = keyword_argument(args, source, "dependencies") {
            self.deps = dependency_entries(deps, source, rel);
        }
    }
}

fn push_unique(target: &mut Vec<String>, items: &[String]) {
    for item in items {
        if !target.contains(item) {
            target.push(item.clone());
        }
    }
}

fn push_unique_deps(target: &mut Vec<DepEntry>, items: &[DepEntry]) {
    for item in items {
        if !target
            .iter()
            .any(|existing| existing.name == item.name && existing.span == item.span)
        {
            target.push(item.clone());
        }
    }
}

fn push_unique_responses(target: &mut Vec<ExtraResponse>, items: &[ExtraResponse]) {
    for item in items {
        if !target.iter().any(|existing| {
            existing.status == item.status
                && existing.description == item.description
                && existing.model == item.model
        }) {
            target.push(item.clone());
        }
    }
}

fn extra_responses(node: Node<'_>, source: &str) -> Vec<ExtraResponse> {
    let Some(dict) = as_dictionary(node) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for pair in dictionary_pairs(dict, source) {
        let Some(status) = literal_text(pair.key, source) else {
            continue;
        };
        let Some(value) = pair.value else {
            continue;
        };
        let mut description = String::new();
        let mut model = None;
        if let Some(value_dict) = as_dictionary(value) {
            for inner in dictionary_pairs(value_dict, source) {
                match inner.key_text.as_str() {
                    "description" => {
                        if let Some(value) = inner.value
                            && let Some(text) = plain_string(value, source)
                        {
                            description = text;
                        }
                    }
                    "model" => {
                        if let Some(value) = inner.value {
                            model = Some(type_name_text(value, source));
                        }
                    }
                    _ => {}
                }
            }
        }
        out.push(ExtraResponse {
            status,
            description,
            model,
        });
    }
    out.sort_by(|a, b| a.status.cmp(&b.status));
    out.dedup_by(|a, b| a.status == b.status);
    out
}

fn dependency_entries(node: Node<'_>, source: &str, rel: String) -> Vec<DepEntry> {
    let Some(list) = as_list(node) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for element in list_elements(list) {
        if let Some(name) = depends_name(element, source) {
            out.push(DepEntry {
                name,
                span: SourceSpan::from_node(rel.clone(), element, "fastapi_dependency"),
            });
        }
    }
    out
}

/// Name of the function passed to `Depends(...)`; falls back to the full call text.
fn depends_name(node: Node<'_>, source: &str) -> Option<String> {
    if node.kind() != "call" {
        return None;
    }
    let name = call_function_name(node, source)?;
    if name != "Depends" {
        return None;
    }
    let args = node.child_by_field_name("arguments")?;
    let first = positional_arguments(args).first().copied()?;
    Some(match first.kind() {
        "identifier" | "attribute" => node_text(source, first).to_string(),
        _ => node_text(source, first).to_string(),
    })
}

// ---------------------------------------------------------------------------
// fastapi.security scheme instances
// ---------------------------------------------------------------------------

/// A module-level fastapi.security scheme instance (`oauth2_scheme =
/// OAuth2PasswordBearer(tokenUrl="...")`), keyed by its variable name.
#[derive(Clone)]
struct SchemeInfo {
    scheme: SecuritySchemeFact,
}

/// Collects `var = <SecurityType>(...)` assignments across all files.
/// OAuth2*/HTTPBearer map to an HTTP bearer scheme, HTTPBasic to HTTP basic,
/// and APIKeyHeader to an apiKey header scheme (explicit `name=` argument,
/// falling back to the variable name).
fn collect_security_schemes(files: &[&ParsedFile]) -> BTreeMap<String, SchemeInfo> {
    let mut out: BTreeMap<String, SchemeInfo> = BTreeMap::new();
    for file in files {
        let source = &file.source;
        for_each_node(file, |node| {
            if node.kind() != "assignment" {
                return;
            }
            let Some(left) = node.child_by_field_name("left") else {
                return;
            };
            if left.kind() != "identifier" {
                return;
            }
            let Some(right) = node.child_by_field_name("right") else {
                return;
            };
            if right.kind() != "call" {
                return;
            }
            let Some(type_name) = call_function_name(right, source) else {
                return;
            };
            let var = node_text(source, left).to_string();
            let scheme = match type_name.as_str() {
                "OAuth2PasswordBearer" | "OAuth2AuthorizationCodeBearer" | "HTTPBearer" => {
                    SecuritySchemeFact::Http {
                        scheme: "bearer".to_string(),
                        bearer_format: None,
                    }
                }
                "HTTPBasic" => SecuritySchemeFact::Http {
                    scheme: "basic".to_string(),
                    bearer_format: None,
                },
                "APIKeyHeader" => SecuritySchemeFact::ApiKey {
                    name: right
                        .child_by_field_name("arguments")
                        .and_then(|args| keyword_argument(args, source, "name"))
                        .and_then(|v| plain_string(v, source))
                        .unwrap_or_else(|| var.clone()),
                    location: ParameterLocation::Header,
                },
                _ => return,
            };
            out.insert(var, SchemeInfo { scheme });
        });
    }
    out
}

/// Resolves a handler parameter's dependency to a declared fastapi.security
/// scheme variable. Recognized forms: `= Depends(oauth2_scheme)`,
/// `= Depends(Security(oauth2_scheme))`, and `= Security(oauth2_scheme)`.
fn security_dependency(
    param: Node<'_>,
    source: &str,
    schemes: &BTreeMap<String, SchemeInfo>,
) -> Option<(String, SecuritySchemeFact)> {
    let mut found = None;
    for_each_node_from(param, |node| {
        if found.is_some() || node.kind() != "call" {
            return;
        }
        let Some(name) = call_function_name(node, source) else {
            return;
        };
        if name != "Depends" && name != "Security" {
            return;
        }
        if let Some(hit) = resolve_security_target(node, source, schemes) {
            found = Some(hit);
        }
    });
    found
}

/// Resolves the first positional argument of a `Depends(...)`/`Security(...)`
/// call to a declared scheme variable, unwrapping a nested `Security(...)`.
fn resolve_security_target(
    call: Node<'_>,
    source: &str,
    schemes: &BTreeMap<String, SchemeInfo>,
) -> Option<(String, SecuritySchemeFact)> {
    let args = call.child_by_field_name("arguments")?;
    let mut first = positional_arguments(args).first().copied()?;
    // Unwrap the `Security(...)` wrapper inside `Depends(...)`.
    if first.kind() == "call" && call_function_name(first, source).as_deref() == Some("Security") {
        let inner_args = first.child_by_field_name("arguments")?;
        first = positional_arguments(inner_args).first().copied()?;
    }
    if first.kind() != "identifier" {
        return None;
    }
    let var = node_text(source, first);
    schemes
        .get(var)
        .map(|info| (var.to_string(), info.scheme.clone()))
}

// ---------------------------------------------------------------------------
// Pydantic models -> schema facts
// ---------------------------------------------------------------------------

fn collect_models(files: &[&ParsedFile]) -> BTreeSet<String> {
    let mut models = BTreeSet::new();
    for file in files {
        let source = &file.source;
        for_each_node(file, |node| {
            if node.kind() != "class_definition" {
                return;
            }
            let Some(superclasses) = node.child_by_field_name("superclasses") else {
                return;
            };
            let is_model = superclasses
                .children(&mut superclasses.walk())
                .any(|child| child.is_named() && node_text(source, child) == "BaseModel");
            if !is_model {
                return;
            }
            if let Some(name) = node
                .child_by_field_name("name")
                .filter(|n| n.kind() == "identifier")
            {
                models.insert(node_text(source, name).to_string());
            }
        });
    }
    models
}

fn extract_schemas(
    file: &ParsedFile,
    models: &BTreeSet<String>,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
) {
    let source = &file.source;
    let rel = file.source_file.relative_path.clone();

    let mut classes: Vec<Node> = Vec::new();
    for_each_node(file, |node| {
        if node.kind() != "class_definition" {
            return;
        }
        let Some(superclasses) = node.child_by_field_name("superclasses") else {
            return;
        };
        let is_model = superclasses
            .children(&mut superclasses.walk())
            .any(|child| child.is_named() && node_text(source, child) == "BaseModel");
        if is_model {
            classes.push(node);
        }
    });
    classes.sort_by_key(|c| c.start_byte());

    for class in classes {
        let Some(name_node) = class.child_by_field_name("name") else {
            continue;
        };
        let Some(body) = class.child_by_field_name("body") else {
            continue;
        };

        let mut properties = BTreeMap::<String, SchemaPropertyFact>::new();
        let mut required = Vec::new();

        for statement in block_statements(body) {
            let Some(assignment) = statement_as_assignment(statement) else {
                continue;
            };
            let Some(left) = assignment.child_by_field_name("left") else {
                continue;
            };
            if left.kind() != "identifier" {
                continue;
            }
            let field_name = node_text(source, left).to_string();
            let type_node = assignment
                .child_by_field_name("type")
                .map(|t| unwrap_type(t));
            let default = assignment.child_by_field_name("right");

            let Some(type_node) = type_node else {
                continue;
            };

            // Field(...) constraints come either from an Annotated metadata call
            // or from the default-value expression.
            let mut constraints = BTreeMap::new();
            if let Some((_, meta)) = annotated_metadata(type_node, source)
                && let Some(meta_call) = meta
            {
                constraints.extend(constraints_from_call(meta_call, source));
            }
            if let Some(default) = default
                && default.kind() == "call"
                && let Some(default_name) = call_function_name(default, source)
                && default_name == "Field"
            {
                constraints.extend(constraints_from_call(default, source));
            }

            let mut schema = schema_from_type(type_node, source, models);
            if !constraints.is_empty() {
                schema = SchemaRefFact::Inline {
                    schema: SchemaFactShape::Constrained {
                        schema: Box::new(match schema {
                            SchemaRefFact::Inline { schema } => schema,
                            SchemaRefFact::Ref { name } => {
                                SchemaFactShape::Primitive { name, format: None }
                            }
                            SchemaRefFact::Unknown => SchemaFactShape::Primitive {
                                name: "string".to_string(),
                                format: None,
                            },
                        }),
                        constraints,
                    },
                };
            }

            let is_required = match default {
                None => true,
                Some(default) => match default.kind() {
                    "ellipsis" => true,
                    "call" => {
                        call_function_name(default, source)
                            .map(|name| name == "Field")
                            .unwrap_or(false)
                            && keyword_argument(default, source, "default").is_none()
                    }
                    _ => false,
                },
            };
            if is_required {
                required.push(field_name.clone());
            }

            properties.insert(
                field_name,
                SchemaPropertyFact {
                    schema,
                    required: is_required,
                    source_span: SourceSpan::from_node(
                        rel.clone(),
                        assignment,
                        "pydantic_model_field",
                    ),
                },
            );
        }

        facts.push(ExtractionFact::Schema(SchemaFact {
            schema_version: 1,
            id: allocator.next_id("schema"),
            adapter_id: ADAPTER_ID.to_string(),
            name: node_text(source, name_node).to_string(),
            schema: SchemaFactShape::Object {
                properties,
                required,
            },
            confidence: Confidence::Exact,
            source_span: SourceSpan::from_node(rel.clone(), class, "pydantic_base_model"),
            extraction_reason: "pydantic_base_model".to_string(),
        }));
    }
}

// ---------------------------------------------------------------------------
// Route detection + emission
// ---------------------------------------------------------------------------

struct DetectedRoute<'a> {
    methods: Vec<String>,
    raw_path: String,
    router_var: String,
    handler: String,
    func: Node<'a>,
    decl: Node<'a>,
    response_model: Option<Node<'a>>,
    status_code: Option<String>,
    summary: Option<String>,
    description: Option<String>,
    response_description: Option<String>,
    response_class_media: Option<&'static str>,
    deprecated: bool,
    tags: Vec<String>,
    extra_responses: Vec<ExtraResponse>,
    dependencies: Vec<DepEntry>,
}

enum PathClass {
    Literal(String),
    Dynamic,
}

fn extract_routes(
    file: &ParsedFile,
    routers: &BTreeMap<String, EffectiveRouter>,
    models: &BTreeSet<String>,
    schemes: &BTreeMap<String, SchemeInfo>,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let source = &file.source;
    let rel = file.source_file.relative_path.clone();

    let mut routes: Vec<DetectedRoute> = Vec::new();
    for_each_node(file, |node| {
        if node.kind() != "decorated_definition" {
            return;
        }
        let Some(func) = node.child_by_field_name("definition") else {
            return;
        };
        if func.kind() != "function_definition" {
            return;
        }
        let cursor = node.walk();
        for child in node.children(&mut cursor.clone()) {
            if child.kind() != "decorator" {
                continue;
            }
            let call = match child.named_child(0) {
                Some(c) if c.kind() == "call" => c,
                _ => continue,
            };
            let Some(fn_node) = call.child_by_field_name("function") else {
                continue;
            };
            if fn_node.kind() != "attribute" {
                continue;
            }
            let Some(object) = fn_node.child_by_field_name("object") else {
                continue;
            };
            if object.kind() != "identifier" {
                continue;
            }
            let router_var = node_text(source, object).to_string();
            let Some(attr) = fn_node.child_by_field_name("attribute") else {
                continue;
            };
            let attr_name = node_text(source, attr).to_string();

            let methods: Vec<String> = if HTTP_DECORATORS.contains(&attr_name.as_str()) {
                vec![attr_name.clone()]
            } else if attr_name == "api_route" {
                let Some(args) = call.child_by_field_name("arguments") else {
                    continue;
                };
                keyword_argument(args, source, "methods")
                    .map(|methods| {
                        string_list(methods, source)
                            .into_iter()
                            .map(|m| m.to_ascii_lowercase())
                            .collect()
                    })
                    .unwrap_or_default()
            } else {
                continue;
            };
            if methods.is_empty() {
                continue;
            }

            let Some(args) = call.child_by_field_name("arguments") else {
                continue;
            };
            let Some(path_node) = positional_arguments(args).first().copied() else {
                continue;
            };
            let raw_path = match route_path(path_node, source) {
                PathClass::Literal(path) => path,
                PathClass::Dynamic => {
                    diagnostics.push(Diagnostic::warning(
                        "CHARTE_RS_FASTAPI_DYNAMIC_PATH",
                        "FastAPI dynamic (non-literal) route path is not supported; \
                         the route was skipped.",
                        Some(ADAPTER_ID.to_string()),
                        Some(SourceSpan::from_node(
                            rel.clone(),
                            path_node,
                            "fastapi_dynamic_route",
                        )),
                    ));
                    continue;
                }
            };

            let Some(handler_node) = func.child_by_field_name("name") else {
                continue;
            };
            let info = routers.get(&router_var);

            let mut tags = info.map(|i| i.tags.clone()).unwrap_or_default();
            if let Some(decorator_tags) =
                keyword_argument(args, source, "tags").map(|v| string_list(v, source))
            {
                push_unique(&mut tags, &decorator_tags);
            }

            let mut extras = info.map(|i| i.responses.clone()).unwrap_or_default();
            if let Some(responses) = keyword_argument(args, source, "responses") {
                extras.extend(extra_responses(responses, source));
            }

            let mut dependencies = info.map(|i| i.deps.clone()).unwrap_or_default();
            if let Some(deps) = keyword_argument(args, source, "dependencies") {
                dependencies.extend(dependency_entries(deps, source, rel.clone()));
            }

            routes.push(DetectedRoute {
                methods,
                raw_path,
                router_var,
                handler: node_text(source, handler_node).to_string(),
                func,
                decl: call,
                response_model: keyword_argument(args, source, "response_model"),
                status_code: keyword_argument(args, source, "status_code")
                    .and_then(|v| literal_text(v, source)),
                summary: keyword_argument(args, source, "summary")
                    .and_then(|v| plain_string(v, source)),
                description: keyword_argument(args, source, "description")
                    .and_then(|v| plain_string(v, source)),
                response_description: keyword_argument(args, source, "response_description")
                    .and_then(|v| plain_string(v, source)),
                response_class_media: keyword_argument(args, source, "response_class")
                    .and_then(|v| response_class_media(v, source)),
                deprecated: keyword_argument(args, source, "deprecated")
                    .and_then(|v| is_true_literal(v))
                    .unwrap_or(false),
                tags,
                extra_responses: extras,
                dependencies,
            });
        }
    });
    routes.sort_by_key(|r| r.decl.start_byte());

    for route in routes {
        emit_route(file, &route, routers, models, schemes, allocator, facts);
    }
}

fn route_path(node: Node<'_>, source: &str) -> PathClass {
    match node.kind() {
        "string" | "concatenated_string" => {
            if has_interpolation(node) {
                PathClass::Dynamic
            } else {
                match plain_string(node, source) {
                    Some(path) => PathClass::Literal(path),
                    None => PathClass::Dynamic,
                }
            }
        }
        _ => PathClass::Dynamic,
    }
}

fn emit_route(
    file: &ParsedFile,
    route: &DetectedRoute,
    routers: &BTreeMap<String, EffectiveRouter>,
    models: &BTreeSet<String>,
    schemes: &BTreeMap<String, SchemeInfo>,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
) {
    let _source = &file.source;
    let rel = file.source_file.relative_path.clone();

    let app_is_router = routers.contains_key(&route.router_var);
    let mut full_path = route.raw_path.clone();
    if let Some(info) = routers.get(&route.router_var) {
        full_path = join_paths(&info.prefix, &full_path);
    }
    let _ = app_is_router;

    let mut reason = String::from("fastapi_route");
    if !route.tags.is_empty() {
        reason.push_str(&format!("; tags={}", route.tags.join(",")));
    }
    if let Some(summary) = &route.summary {
        reason.push_str(&format!("; summary={summary}"));
    }
    if let Some(description) = &route.description {
        reason.push_str(&format!("; description={description}"));
    }
    if route.deprecated {
        reason.push_str("; deprecated");
    }

    for method in &route.methods {
        let id = allocator.next_id("route");
        facts.push(ExtractionFact::Route(RouteFact {
            schema_version: 1,
            id: id.clone(),
            adapter_id: ADAPTER_ID.to_string(),
            method: method.clone(),
            path: full_path.clone(),
            handler: route.handler.clone(),
            confidence: Confidence::Exact,
            source_span: SourceSpan::from_node(rel.clone(), route.decl, "fastapi_route"),
            extraction_reason: reason.clone(),
        }));

        if route.description.is_none()
            && let Some((doc, text)) = handler_docstring(route.func, _source)
        {
            facts.push(ExtractionFact::Description(DescriptionFact {
                schema_version: 1,
                id: allocator.next_id("description"),
                adapter_id: ADAPTER_ID.to_string(),
                route_id: id.clone(),
                text,
                source_span: SourceSpan::from_node(rel.clone(), doc, "fastapi_doc_comment"),
                extraction_reason: "fastapi_doc_comment".to_string(),
            }));
        }

        for tag in &route.tags {
            facts.push(ExtractionFact::Tag(TagFact {
                schema_version: 1,
                id: allocator.next_id("tag"),
                adapter_id: ADAPTER_ID.to_string(),
                route_id: id.clone(),
                name: tag.clone(),
                confidence: Confidence::Exact,
                source_span: SourceSpan::from_node(rel.clone(), route.decl, "fastapi_tags"),
                extraction_reason: "fastapi_tags".to_string(),
            }));
        }
        emit_parameters_and_bodies(
            file, route, &id, &full_path, models, schemes, allocator, facts,
        );
        emit_dependencies(route, &id, allocator, facts);
        emit_responses(file, route, &id, models, allocator, facts);
    }
}

// ---------------------------------------------------------------------------
// Parameters and request bodies
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum ParamLocation {
    Path,
    Query,
    Header,
    Cookie,
    Body,
    Form,
    File,
}

impl ParamLocation {
    fn from_marker(marker: &str) -> Self {
        match marker {
            "Path" => ParamLocation::Path,
            "Header" => ParamLocation::Header,
            "Cookie" => ParamLocation::Cookie,
            "Body" => ParamLocation::Body,
            "Form" => ParamLocation::Form,
            "File" => ParamLocation::File,
            _ => ParamLocation::Query,
        }
    }

    fn fact_location(self) -> ParameterLocation {
        match self {
            ParamLocation::Path => ParameterLocation::Path,
            ParamLocation::Query => ParameterLocation::Query,
            ParamLocation::Header => ParameterLocation::Header,
            ParamLocation::Cookie => ParameterLocation::Cookie,
            ParamLocation::Form | ParamLocation::File | ParamLocation::Body => {
                ParameterLocation::Form
            }
        }
    }
}

struct BodyEntry<'a> {
    name: String,
    schema: SchemaRefFact,
    required: bool,
    node: Node<'a>,
}

#[allow(clippy::too_many_arguments)]
fn emit_parameters_and_bodies(
    file: &ParsedFile,
    route: &DetectedRoute,
    route_id: &str,
    full_path: &str,
    models: &BTreeSet<String>,
    schemes: &BTreeMap<String, SchemeInfo>,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
) {
    let source = &file.source;
    let rel = file.source_file.relative_path.clone();
    let path_tokens = path_tokens(full_path);

    let Some(parameters) = route.func.child_by_field_name("parameters") else {
        return;
    };

    let mut body_groups: BTreeMap<&'static str, Vec<BodyEntry<'_>>> = BTreeMap::new();

    for param in named_children(parameters) {
        let (name_node, type_node, default_node) = match param.kind() {
            "typed_parameter" | "typed_default_parameter" => {
                // `typed_parameter` (no default) has no `name` field in
                // tree-sitter-python; the identifier is its first named child.
                let name = param
                    .child_by_field_name("name")
                    .or_else(|| named_children(param).next());
                let ty = param.child_by_field_name("type").map(unwrap_type);
                let default = param.child_by_field_name("value");
                (name, ty, default)
            }
            "default_parameter" => (
                param.child_by_field_name("name"),
                None,
                param.child_by_field_name("value"),
            ),
            "identifier" => (Some(param), None, None),
            _ => continue,
        };
        let Some(name_node) = name_node else {
            continue;
        };
        let name = node_text(source, name_node).to_string();
        if name == "self" || name == "cls" {
            continue;
        }

        // A dependency resolved to a declared fastapi.security scheme
        // (`= Depends(oauth2_scheme)`, `= Depends(Security(...))`,
        // `= Security(...)`) is a security requirement, not API surface.
        if let Some((scheme_var, scheme)) = security_dependency(param, source, schemes) {
            facts.push(ExtractionFact::Security(SecurityFact {
                schema_version: 1,
                id: allocator.next_id("security"),
                adapter_id: ADAPTER_ID.to_string(),
                route_id: route_id.to_string(),
                scheme_name: scheme_var,
                scheme,
                metadata: None,
                confidence: Confidence::Exact,
                source_span: SourceSpan::from_node(
                    rel.clone(),
                    param,
                    "fastapi_security_dependency",
                ),
                extraction_reason: "fastapi_security_dependency".to_string(),
            }));
            continue;
        }

        // Remaining Depends(...) parameters are injection wiring, not API
        // surface.
        if contains_depends(param, source) {
            continue;
        }

        // Explicit location marker: Annotated[T, Query(...)] or `= Query(...)`.
        let mut marker: Option<(ParamLocation, Node)> = None;
        let mut constraints = BTreeMap::new();
        if let Some(type_node) = type_node
            && let Some((base, metadata)) = annotated_metadata(type_node, source)
        {
            let _ = base;
            if let Some(meta_call) = metadata
                && let Some(meta_name) = call_function_name(meta_call, source)
                && PARAM_MARKERS.contains(&meta_name.as_str())
            {
                marker = Some((ParamLocation::from_marker(&meta_name), meta_call));
                constraints = constraints_from_call(meta_call, source);
            }
        }
        if marker.is_none()
            && let Some(default) = default_node
            && default.kind() == "call"
            && let Some(default_name) = call_function_name(default, source)
            && PARAM_MARKERS.contains(&default_name.as_str())
        {
            marker = Some((ParamLocation::from_marker(&default_name), default));
            constraints = constraints_from_call(default, source);
        }

        let has_default = default_node.is_some()
            && default_node
                .map(|d| d.kind() != "ellipsis")
                .unwrap_or(false);
        let required = !has_default;

        let core_type = type_node.unwrap_or(param);
        let location = match marker {
            Some((location, _)) => location,
            None => {
                if path_tokens.contains(&name) {
                    ParamLocation::Path
                } else if is_model_type(core_type, source, models) {
                    ParamLocation::Body
                } else {
                    ParamLocation::Query
                }
            }
        };

        let mut schema = schema_from_type(core_type, source, models);
        if location == ParamLocation::File && matches!(schema, SchemaRefFact::Unknown) {
            schema = binary_schema_ref();
        }
        if !constraints.is_empty() {
            schema = constrained(schema, constraints);
        }

        match location {
            ParamLocation::Path
            | ParamLocation::Query
            | ParamLocation::Header
            | ParamLocation::Cookie => {
                let reason = match location {
                    ParamLocation::Path => "fastapi_path_parameter",
                    ParamLocation::Query => "fastapi_query_parameter",
                    ParamLocation::Header => "fastapi_header_parameter",
                    ParamLocation::Cookie => "fastapi_cookie_parameter",
                    _ => unreachable!(),
                };
                facts.push(ExtractionFact::Parameter(ParameterFact {
                    schema_version: 1,
                    id: allocator.next_id("parameter"),
                    adapter_id: ADAPTER_ID.to_string(),
                    route_id: route_id.to_string(),
                    handler: route.handler.clone(),
                    name,
                    location: location.fact_location(),
                    required: if location == ParamLocation::Path {
                        true
                    } else {
                        required
                    },
                    schema,
                    confidence: if marker.is_some() {
                        Confidence::Exact
                    } else {
                        Confidence::Inferred
                    },
                    source_span: SourceSpan::from_node(rel.clone(), param, reason),
                    extraction_reason: reason.to_string(),
                }));
            }
            ParamLocation::Body => {
                body_groups
                    .entry("application/json")
                    .or_default()
                    .push(BodyEntry {
                        name,
                        schema,
                        required,
                        node: param,
                    });
            }
            ParamLocation::Form | ParamLocation::File => {
                body_groups
                    .entry("multipart/form-data")
                    .or_default()
                    .push(BodyEntry {
                        name,
                        schema,
                        required,
                        node: param,
                    });
            }
        }
    }

    for (media_type, entries) in body_groups {
        let (schema, required, span_node) = if entries.len() == 1 {
            let only = &entries[0];
            (only.schema.clone(), only.required, only.node)
        } else {
            let mut properties = BTreeMap::new();
            let mut required_fields = Vec::new();
            for entry in &entries {
                properties.insert(
                    entry.name.clone(),
                    SchemaPropertyFact {
                        schema: entry.schema.clone(),
                        required: entry.required,
                        source_span: SourceSpan::from_node(
                            rel.clone(),
                            entry.node,
                            "fastapi_body_field",
                        ),
                    },
                );
                if entry.required {
                    required_fields.push(entry.name.clone());
                }
            }
            (
                SchemaRefFact::Inline {
                    schema: SchemaFactShape::Object {
                        properties,
                        required: required_fields,
                    },
                },
                entries.iter().any(|entry| entry.required),
                entries[0].node,
            )
        };
        let reason = if media_type == "application/json" {
            "fastapi_request_body"
        } else {
            "fastapi_form_request_body"
        };
        facts.push(ExtractionFact::RequestBody(RequestBodyFact {
            schema_version: 1,
            id: allocator.next_id("request-body"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            handler: route.handler.clone(),
            media_type: media_type.to_string(),
            schema,
            required,
            confidence: Confidence::Exact,
            source_span: SourceSpan::from_node(rel.clone(), span_node, reason),
            extraction_reason: reason.to_string(),
        }));
    }
}

fn contains_depends(node: Node<'_>, source: &str) -> bool {
    let mut found = false;
    for_each_node_from(node, |inner| {
        if inner.kind() == "call"
            && let Some(name) = call_function_name(inner, source)
            && name == "Depends"
        {
            found = true;
        }
    });
    found
}

fn emit_dependencies(
    route: &DetectedRoute,
    route_id: &str,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
) {
    for (order, dep) in route.dependencies.iter().enumerate() {
        facts.push(ExtractionFact::Middleware(MiddlewareFact {
            schema_version: 1,
            id: allocator.next_id("middleware"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            router: route.router_var.clone(),
            middleware: dep.name.clone(),
            order,
            confidence: Confidence::Exact,
            source_span: dep.span.clone(),
            extraction_reason: "fastapi_dependency".to_string(),
        }));
    }
}

// ---------------------------------------------------------------------------
// Responses
// ---------------------------------------------------------------------------

struct ReturnEvidence {
    status: Option<String>,
    media_type: &'static str,
    schema: SchemaRefFact,
    confidence: Confidence,
}

fn emit_responses(
    file: &ParsedFile,
    route: &DetectedRoute,
    route_id: &str,
    models: &BTreeSet<String>,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
) {
    let source = &file.source;
    let rel = file.source_file.relative_path.clone();

    let primary_status = route
        .status_code
        .clone()
        .unwrap_or_else(|| "200".to_string());
    let description = route.response_description.clone().unwrap_or_default();

    if let Some(response_model) = route.response_model {
        let schema = schema_from_type(unwrap_type(response_model), source, models);
        facts.push(ExtractionFact::Response(ResponseFact {
            schema_version: 1,
            id: allocator.next_id("response"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            handler: route.handler.clone(),
            status: primary_status,
            description,
            media_type: Some("application/json".to_string()),
            schema,
            headers: Vec::new(),
            confidence: Confidence::Exact,
            source_span: SourceSpan::from_node(
                rel.clone(),
                response_model,
                "fastapi_response_model",
            ),
            extraction_reason: "fastapi_response_model".to_string(),
        }));
    } else {
        let mut emitted = false;
        if let Some(body) = route.func.child_by_field_name("body") {
            for_each_node_from(body, |node| {
                if node.kind() != "return_statement" {
                    return;
                }
                let Some(value) = return_value(node) else {
                    return;
                };
                let Some(evidence) =
                    evaluate_return(value, source, models, route.response_class_media)
                else {
                    return;
                };
                emitted = true;
                facts.push(ExtractionFact::Response(ResponseFact {
                    schema_version: 1,
                    id: allocator.next_id("response"),
                    adapter_id: ADAPTER_ID.to_string(),
                    route_id: route_id.to_string(),
                    handler: route.handler.clone(),
                    status: evidence
                        .status
                        .or_else(|| route.status_code.clone())
                        .unwrap_or_else(|| "200".to_string()),
                    description: description.clone(),
                    media_type: Some(evidence.media_type.to_string()),
                    schema: evidence.schema,
                    headers: Vec::new(),
                    confidence: evidence.confidence,
                    source_span: SourceSpan::from_node(rel.clone(), node, "fastapi_return_value"),
                    extraction_reason: "fastapi_return_value".to_string(),
                }));
            });
        }
        if !emitted && let Some(media) = route.response_class_media {
            facts.push(ExtractionFact::Response(ResponseFact {
                schema_version: 1,
                id: allocator.next_id("response"),
                adapter_id: ADAPTER_ID.to_string(),
                route_id: route_id.to_string(),
                handler: route.handler.clone(),
                status: primary_status,
                description,
                media_type: Some(media.to_string()),
                schema: SchemaRefFact::Unknown,
                headers: Vec::new(),
                confidence: Confidence::Inferred,
                source_span: SourceSpan::from_node(
                    rel.clone(),
                    route.decl,
                    "fastapi_response_class",
                ),
                extraction_reason: "fastapi_response_class".to_string(),
            }));
        }
    }

    for extra in &route.extra_responses {
        let schema = match &extra.model {
            Some(model) => SchemaRefFact::Ref {
                name: model.clone(),
            },
            None => SchemaRefFact::Unknown,
        };
        facts.push(ExtractionFact::Response(ResponseFact {
            schema_version: 1,
            id: allocator.next_id("response"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            handler: route.handler.clone(),
            status: extra.status.clone(),
            description: extra.description.clone(),
            media_type: extra.model.as_ref().map(|_| "application/json".to_string()),
            schema,
            headers: Vec::new(),
            confidence: Confidence::Inferred,
            source_span: SourceSpan::from_node(rel.clone(), route.decl, "fastapi_extra_response"),
            extraction_reason: "fastapi_extra_response".to_string(),
        }));
    }
}

fn return_value(statement: Node<'_>) -> Option<Node<'_>> {
    statement
        .children(&mut statement.walk())
        .find(|child| child.is_named() && child.kind() != "comment")
}

fn evaluate_return<'a>(
    value: Node<'a>,
    source: &str,
    models: &BTreeSet<String>,
    response_class_media: Option<&'static str>,
) -> Option<ReturnEvidence> {
    match value.kind() {
        "call" => {
            let name = call_function_name(value, source)?;
            if let Some((_, media)) = RESPONSE_CLASSES.iter().find(|(c, _)| *c == name) {
                let args = value.child_by_field_name("arguments")?;
                let first = positional_arguments(args).first().copied();
                let schema = first
                    .map(|arg| literal_schema(arg, source, models))
                    .unwrap_or(SchemaRefFact::Unknown);
                let status = keyword_argument(args, source, "status_code")
                    .and_then(|status| literal_text(status, source));
                return Some(ReturnEvidence {
                    status,
                    media_type: media,
                    schema,
                    confidence: Confidence::Partial,
                });
            }
            if models.contains(&name) {
                return Some(ReturnEvidence {
                    status: None,
                    media_type: "application/json",
                    schema: SchemaRefFact::Ref { name },
                    confidence: Confidence::Inferred,
                });
            }
            None
        }
        "string" if !has_interpolation(value) => Some(ReturnEvidence {
            status: None,
            media_type: response_class_media.unwrap_or("text/plain"),
            schema: SchemaRefFact::Inline {
                schema: SchemaFactShape::Primitive {
                    name: "string".to_string(),
                    format: None,
                },
            },
            confidence: Confidence::Partial,
        }),
        "list" => Some(ReturnEvidence {
            status: None,
            media_type: "application/json",
            schema: SchemaRefFact::Inline {
                schema: SchemaFactShape::Array {
                    items: Box::new(literal_schema(value, source, models)),
                },
            },
            confidence: Confidence::Partial,
        }),
        "dictionary" | "integer" | "float" | "true" | "false" => Some(ReturnEvidence {
            status: None,
            media_type: "application/json",
            schema: literal_schema(value, source, models),
            confidence: Confidence::Partial,
        }),
        _ => None,
    }
}

/// Inline schema inferred from a Python literal expression (low confidence).
fn literal_schema(node: Node<'_>, source: &str, models: &BTreeSet<String>) -> SchemaRefFact {
    match node.kind() {
        "dictionary" => {
            let mut properties = BTreeMap::new();
            let mut required = Vec::new();
            for pair in dictionary_pairs(node, source) {
                let Some(value) = pair.value else {
                    continue;
                };
                let key = pair.key_text.clone();
                properties.insert(
                    key.clone(),
                    SchemaPropertyFact {
                        schema: literal_schema(value, source, models),
                        required: true,
                        source_span: SourceSpan::from_node(String::new(), node, "literal_property"),
                    },
                );
                required.push(key);
            }
            SchemaRefFact::Inline {
                schema: SchemaFactShape::Object {
                    properties,
                    required,
                },
            }
        }
        "list" => {
            let items = list_elements(node)
                .next()
                .map(|element| literal_schema(element, source, models))
                .unwrap_or(SchemaRefFact::Unknown);
            SchemaRefFact::Inline {
                schema: SchemaFactShape::Array {
                    items: Box::new(items),
                },
            }
        }
        "string" => primitive_ref("string", None),
        "integer" => primitive_ref("integer", None),
        "float" => primitive_ref("number", None),
        "true" | "false" => primitive_ref("boolean", None),
        "call" => match call_function_name(node, source) {
            Some(name) if models.contains(&name) => SchemaRefFact::Ref { name },
            _ => SchemaRefFact::Unknown,
        },
        _ => SchemaRefFact::Unknown,
    }
}

// ---------------------------------------------------------------------------
// Type expressions -> schemas
// ---------------------------------------------------------------------------

fn unwrap_type(node: Node<'_>) -> Node<'_> {
    if node.kind() == "type" {
        node.named_child(0).unwrap_or(node)
    } else {
        node
    }
}

fn schema_from_type(node: Node<'_>, source: &str, models: &BTreeSet<String>) -> SchemaRefFact {
    let node = unwrap_type(node);
    match node.kind() {
        "identifier" => primitive_or_model(node_text(source, node), models),
        "attribute" => {
            let tail = node.named_child(node.named_child_count().saturating_sub(1) as u32);
            match tail {
                Some(tail) => primitive_or_model(node_text(source, tail), models),
                None => SchemaRefFact::Unknown,
            }
        }
        "generic_type" | "subscript" => generic_schema(node, source, models),
        "binary_operator" => {
            let children: Vec<Node> = named_children(node).collect();
            if children.len() == 2 {
                let left = children[0];
                let right = children[1];
                let left_none = left.kind() == "none";
                let right_none = right.kind() == "none";
                if left_none && right_none {
                    return SchemaRefFact::Unknown;
                }
                if left_none || right_none {
                    let inner = if left_none { right } else { left };
                    return SchemaRefFact::Inline {
                        schema: SchemaFactShape::Nullable {
                            schema: Box::new(schema_from_type(inner, source, models)),
                        },
                    };
                }
                return SchemaRefFact::Inline {
                    schema: SchemaFactShape::AnyOf {
                        variants: vec![
                            schema_from_type(left, source, models),
                            schema_from_type(right, source, models),
                        ],
                    },
                };
            }
            SchemaRefFact::Unknown
        }
        _ => SchemaRefFact::Unknown,
    }
}

fn generic_schema(node: Node<'_>, source: &str, models: &BTreeSet<String>) -> SchemaRefFact {
    let (base_name, args): (String, Vec<Node>) = if node.kind() == "generic_type" {
        let base = node.child_by_field_name("name"); // not guaranteed; fall back below
        let base = base
            .or_else(|| named_children(node).next())
            .map(|b| type_name_text(b, source))
            .unwrap_or_default();
        let args = named_children(node)
            .find(|c| c.kind() == "type_parameter")
            .map(|tp| named_children(tp).collect())
            .unwrap_or_default();
        (base, args)
    } else {
        let value = node.child_by_field_name("value");
        let base = value.map(|v| type_name_text(v, source)).unwrap_or_default();
        let _args: Vec<Node> = named_children(node)
            .skip(1)
            .filter(|c| c.kind() != "subscript" || value.is_none_or(|v| c.id() != v.id()))
            .collect();
        // For `subscript`, every named child except the base value is an argument.
        let args: Vec<Node> = named_children(node).skip(1).collect();
        (base, args)
    };

    match base_name.as_str() {
        "list" | "List" | "set" | "Set" | "frozenset" | "Sequence" | "Iterable" => {
            let items = args
                .first()
                .map(|arg| schema_from_type(*arg, source, models))
                .unwrap_or(SchemaRefFact::Unknown);
            SchemaRefFact::Inline {
                schema: SchemaFactShape::Array {
                    items: Box::new(items),
                },
            }
        }
        "dict" | "Dict" | "Mapping" => {
            let additional = args
                .get(1)
                .map(|arg| schema_from_type(*arg, source, models))
                .unwrap_or(SchemaRefFact::Unknown);
            SchemaRefFact::Inline {
                schema: SchemaFactShape::Map {
                    additional_properties: Box::new(additional),
                },
            }
        }
        "Optional" => {
            let inner = args
                .first()
                .map(|arg| schema_from_type(*arg, source, models))
                .unwrap_or(SchemaRefFact::Unknown);
            SchemaRefFact::Inline {
                schema: SchemaFactShape::Nullable {
                    schema: Box::new(inner),
                },
            }
        }
        "Union" => {
            let variants: Vec<SchemaRefFact> = args
                .iter()
                .filter(|arg| arg.kind() != "none")
                .map(|arg| schema_from_type(*arg, source, models))
                .collect();
            let has_none = args.iter().any(|arg| arg.kind() == "none");
            if has_none && variants.len() == 1 {
                SchemaRefFact::Inline {
                    schema: SchemaFactShape::Nullable {
                        schema: Box::new(
                            variants
                                .into_iter()
                                .next()
                                .unwrap_or(SchemaRefFact::Unknown),
                        ),
                    },
                }
            } else if variants.len() >= 2 {
                SchemaRefFact::Inline {
                    schema: SchemaFactShape::AnyOf { variants },
                }
            } else {
                variants
                    .into_iter()
                    .next()
                    .unwrap_or(SchemaRefFact::Unknown)
            }
        }
        "Annotated" => args
            .first()
            .map(|arg| schema_from_type(*arg, source, models))
            .unwrap_or(SchemaRefFact::Unknown),
        "Literal" => {
            let values: Vec<String> = args
                .iter()
                .filter_map(|arg| literal_text(*arg, source))
                .collect();
            let base = args
                .first()
                .map(|arg| match arg.kind() {
                    "string" => primitive_ref("string", None),
                    "integer" => primitive_ref("integer", None),
                    _ => primitive_ref("string", None),
                })
                .unwrap_or_else(|| primitive_ref("string", None));
            SchemaRefFact::Inline {
                schema: SchemaFactShape::Enum {
                    base: Box::new(match base {
                        SchemaRefFact::Inline { schema } => schema,
                        _ => SchemaFactShape::Primitive {
                            name: "string".to_string(),
                            format: None,
                        },
                    }),
                    values,
                },
            }
        }
        _ => primitive_or_model(&base_name, models),
    }
}

fn primitive_or_model(name: &str, models: &BTreeSet<String>) -> SchemaRefFact {
    match name {
        "str" => primitive_ref("string", None),
        "int" => primitive_ref("integer", None),
        "float" => primitive_ref("number", None),
        "bool" => primitive_ref("boolean", None),
        "Decimal" => primitive_ref("number", None),
        "bytes" => primitive_ref("string", Some("binary")),
        "datetime" => primitive_ref("string", Some("date-time")),
        "date" => primitive_ref("string", Some("date")),
        "time" => primitive_ref("string", Some("time")),
        "uuid" | "UUID" => primitive_ref("string", Some("uuid")),
        "UploadFile" => primitive_ref("string", Some("binary")),
        "dict" | "Dict" => SchemaRefFact::Inline {
            schema: SchemaFactShape::Map {
                additional_properties: Box::new(SchemaRefFact::Unknown),
            },
        },
        "list" | "List" => SchemaRefFact::Inline {
            schema: SchemaFactShape::Array {
                items: Box::new(SchemaRefFact::Unknown),
            },
        },
        "None" | "none" => SchemaRefFact::Unknown,
        other => {
            if models.contains(other) {
                SchemaRefFact::Ref {
                    name: other.to_string(),
                }
            } else {
                SchemaRefFact::Unknown
            }
        }
    }
}

fn is_model_type(node: Node<'_>, source: &str, models: &BTreeSet<String>) -> bool {
    match unwrap_type(node).kind() {
        "identifier" => models.contains(node_text(source, unwrap_type(node))),
        _ => false,
    }
}

/// Splits `Annotated[T, Meta(...)]` into `(T, Some(Meta-call))` when exactly one
/// metadata call is present.
fn annotated_metadata<'a>(node: Node<'a>, source: &str) -> Option<(Node<'a>, Option<Node<'a>>)> {
    let node = unwrap_type(node);
    if node.kind() != "generic_type" && node.kind() != "subscript" {
        return None;
    }
    let base = named_children(node).next()?;
    if type_name_text(base, source) != "Annotated" {
        return None;
    }
    let mut args: Vec<Node> = named_children(node).skip(1).collect();
    // tree-sitter-python 0.25 wraps generic arguments in a `type_parameter`
    // node; descend into it to reach the individual argument types.
    if args.len() == 1 && args[0].kind() == "type_parameter" {
        args = named_children(args[0]).map(unwrap_type).collect();
    }
    let base_type = args.first().copied()?;
    let meta_call = args.iter().find(|arg| arg.kind() == "call").copied();
    Some((base_type, meta_call))
}

fn constraints_from_call(call: Node<'_>, source: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Some(args) = call.child_by_field_name("arguments") else {
        return out;
    };
    for kw in keyword_arguments(args, source) {
        if matches!(
            kw.name.as_str(),
            "default" | "description" | "embed" | "alias"
        ) {
            continue;
        }
        if let Some(text) = literal_text(kw.value, source) {
            let key = match kw.name.as_str() {
                "gt" => "exclusiveMinimum",
                "ge" => "minimum",
                "lt" => "exclusiveMaximum",
                "le" => "maximum",
                "min_length" => "minLength",
                "max_length" => "maxLength",
                "regex" => "pattern",
                other => other,
            };
            out.insert(key.to_string(), text);
        }
    }
    out
}

fn constrained(schema: SchemaRefFact, constraints: BTreeMap<String, String>) -> SchemaRefFact {
    let inner = match schema {
        SchemaRefFact::Inline { schema } => schema,
        other => match other {
            SchemaRefFact::Ref { name } => SchemaFactShape::Primitive { name, format: None },
            SchemaRefFact::Unknown => SchemaFactShape::Primitive {
                name: "string".to_string(),
                format: None,
            },
            _ => SchemaFactShape::Primitive {
                name: "string".to_string(),
                format: None,
            },
        },
    };
    SchemaRefFact::Inline {
        schema: SchemaFactShape::Constrained {
            schema: Box::new(inner),
            constraints,
        },
    }
}

fn binary_schema_ref() -> SchemaRefFact {
    primitive_ref("string", Some("binary"))
}

fn primitive_ref(name: &str, format: Option<&str>) -> SchemaRefFact {
    SchemaRefFact::Inline {
        schema: SchemaFactShape::Primitive {
            name: name.to_string(),
            format: format.map(str::to_string),
        },
    }
}

// ---------------------------------------------------------------------------
// Tree + syntax helpers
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
    while let Some(current) = stack.pop() {
        f(current);
        let count = current.child_count() as u32;
        for i in (0..count).rev() {
            if let Some(child) = current.child(i) {
                stack.push(child);
            }
        }
    }
}

fn named_children<'a>(node: Node<'a>) -> impl Iterator<Item = Node<'a>> {
    let mut cursor = node.walk();
    let children: Vec<Node<'a>> = node
        .children(&mut cursor)
        .filter(|child| child.is_named())
        .collect();
    children.into_iter()
}

/// Media type carried by a `response_class=` value (`JSONResponse` ->
/// `application/json`), via the module's response-class table.
fn response_class_media(node: Node<'_>, source: &str) -> Option<&'static str> {
    let name = type_name_text(node, source);
    RESPONSE_CLASSES
        .iter()
        .find(|(class, _)| *class == name)
        .map(|(_, media)| *media)
}

fn call_function_name(call: Node<'_>, source: &str) -> Option<String> {
    let fn_node = call.child_by_field_name("function")?;
    Some(type_name_text(fn_node, source))
}

/// Dotted/base name of a callable or type reference: `app.get` -> `get`,
/// `pydantic.BaseModel` -> `BaseModel`, `Model` -> `Model`.
fn type_name_text(node: Node<'_>, source: &str) -> String {
    match node.kind() {
        "attribute" => {
            let attr = node.child_by_field_name("attribute");
            match attr {
                Some(attr) => node_text(source, attr).to_string(),
                None => node_text(source, node).to_string(),
            }
        }
        "generic_type" | "subscript" => named_children(node)
            .next()
            .map(|base| type_name_text(base, source))
            .unwrap_or_default(),
        "type" => type_name_text(unwrap_type(node), source),
        _ => node_text(source, node).to_string(),
    }
}

/// Iterates the named elements of a list node.
fn list_elements<'a>(list: Node<'a>) -> impl Iterator<Item = Node<'a>> {
    named_children(list)
}

struct KeywordArg<'a> {
    name: String,
    value: Node<'a>,
}

fn keyword_arguments<'a>(args: Node<'a>, source: &str) -> Vec<KeywordArg<'a>> {
    let mut out = Vec::new();
    for child in args.children(&mut args.walk()) {
        if child.kind() != "keyword_argument" {
            continue;
        }
        let Some(name) = child.child_by_field_name("name") else {
            continue;
        };
        let Some(value) = child.child_by_field_name("value") else {
            continue;
        };
        out.push(KeywordArg {
            name: node_text(source, name).to_string(),
            value,
        });
    }
    out
}

fn keyword_argument<'a>(args: Node<'a>, source: &str, name: &str) -> Option<Node<'a>> {
    for child in args.children(&mut args.walk()) {
        if child.kind() != "keyword_argument" {
            continue;
        }
        let Some(kw_name) = child.child_by_field_name("name") else {
            continue;
        };
        if kw_name.kind() == "identifier" && node_text(source, kw_name) == name {
            return child.child_by_field_name("value");
        }
    }
    None
}

fn positional_arguments(args: Node<'_>) -> Vec<Node<'_>> {
    args.children(&mut args.walk())
        .filter(|child| {
            child.is_named()
                && child.kind() != "keyword_argument"
                && child.kind() != "list_splat_pattern"
                && child.kind() != "dictionary_splat_pattern"
        })
        .collect()
}

fn as_list(node: Node<'_>) -> Option<Node<'_>> {
    if node.kind() == "list" {
        Some(node)
    } else {
        None
    }
}

fn as_dictionary(node: Node<'_>) -> Option<Node<'_>> {
    if node.kind() == "dictionary" {
        Some(node)
    } else {
        None
    }
}

struct DictPair<'a> {
    key_text: String,
    #[allow(dead_code)]
    key: Node<'a>,
    value: Option<Node<'a>>,
}

fn dictionary_pairs<'a>(dict: Node<'a>, source: &str) -> Vec<DictPair<'a>> {
    let mut out = Vec::new();
    for child in dict.children(&mut dict.walk()) {
        if child.kind() != "pair" {
            continue;
        }
        let Some(key) = child.child_by_field_name("key") else {
            continue;
        };
        let value = child.child_by_field_name("value");
        out.push(DictPair {
            key_text: node_text(source, key).to_string(),
            key,
            value,
        });
    }
    out
}

fn block_statements<'a>(block: Node<'a>) -> impl Iterator<Item = Node<'a>> {
    named_children(block)
}

fn statement_as_assignment<'a>(statement: Node<'a>) -> Option<Node<'a>> {
    if statement.kind() == "assignment" {
        return Some(statement);
    }
    if statement.kind() == "expression_statement" {
        return statement
            .children(&mut statement.walk())
            .find(|child| child.kind() == "assignment");
    }
    None
}

/// Docstring of a handler function: the first body statement when it is a
/// plain string expression, dedented. Returns the string node (for the source
/// span) and the cleaned text.
fn handler_docstring<'a>(func: Node<'a>, source: &str) -> Option<(Node<'a>, String)> {
    let body = func.child_by_field_name("body")?;
    let statement = body.named_child(0)?;
    if statement.kind() != "expression_statement" {
        return None;
    }
    let expr = statement.named_child(0)?;
    if expr.kind() != "string" || has_interpolation(expr) {
        return None;
    }
    let text = dedent(plain_string(expr, source)?)?;
    Some((expr, text))
}

/// Removes common leading indentation and outer blank lines from a docstring.
fn dedent(text: String) -> Option<String> {
    let lines: Vec<&str> = text.lines().collect();
    // Docstrings usually open on the same line as the quotes, so the first
    // line carries no indent of its own; the common indent therefore comes
    // from continuation lines only (`inspect.cleandoc` semantics).
    let body = lines.get(1..).unwrap_or(&lines);
    let indent = body
        .iter()
        .filter(|line| !line.trim().is_empty())
        .map(|line| line.len() - line.trim_start().len())
        .min()
        .unwrap_or(0);
    let trimmed: Vec<String> = lines
        .iter()
        .enumerate()
        .map(|(i, line)| {
            let strip = if i == 0 && lines.len() > 1 {
                0
            } else {
                indent.min(line.len())
            };
            line[strip..].trim_end().to_string()
        })
        .collect();
    let start = trimmed.iter().position(|line| !line.is_empty())?;
    let end = trimmed.iter().rposition(|line| !line.is_empty())?;
    let joined = trimmed[start..=end].join("\n");
    if joined.is_empty() {
        None
    } else {
        Some(joined)
    }
}

fn plain_string(node: Node<'_>, source: &str) -> Option<String> {
    match node.kind() {
        "string" | "concatenated_string" => {
            if has_interpolation(node) {
                return None;
            }
            let mut out = String::new();
            for_each_node_from(node, |child| {
                if child.kind() == "string_content" {
                    out.push_str(node_text(source, child));
                }
            });
            Some(out)
        }
        _ => None,
    }
}

fn has_interpolation(node: Node<'_>) -> bool {
    let mut found = false;
    for_each_node_from(node, |child| {
        if child.kind() == "interpolation" {
            found = true;
        }
    });
    found
}

fn is_true_literal(node: Node<'_>) -> Option<bool> {
    match node.kind() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

/// Literal scalar text: strings unquoted, numbers/booleans verbatim.
fn literal_text(node: Node<'_>, source: &str) -> Option<String> {
    match node.kind() {
        "string" => plain_string(node, source),
        "integer" | "float" | "true" | "false" => Some(node_text(source, node).to_string()),
        "unary_operator" => Some(node_text(source, node).replace(' ', "")),
        _ => None,
    }
}

fn string_list(node: Node<'_>, source: &str) -> Vec<String> {
    as_list(node)
        .map(|list| {
            list_elements(list)
                .filter_map(|element| plain_string(element, source))
                .collect()
        })
        .unwrap_or_default()
}

fn path_tokens(path: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut chars = path.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '{' {
            let mut name = String::new();
            while let Some(&c) = chars.peek() {
                if c == '}' {
                    chars.next();
                    break;
                }
                name.push(c);
                chars.next();
            }
            if !name.is_empty() {
                tokens.push(name);
            }
        }
    }
    tokens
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
