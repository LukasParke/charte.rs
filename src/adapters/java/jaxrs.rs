use std::collections::{BTreeMap, BTreeSet};

use tree_sitter::Node;

use crate::{
    adapters::{AdapterContext, FactIdAllocator, FrameworkAdapter},
    diagnostics::Diagnostic,
    facts::{
        Confidence, DescriptionFact, ExtractionFact, MiddlewareFact, ParameterFact,
        ParameterLocation, RequestBodyFact, ResponseFact, ResponseHeaderFact, RouteConstraintFact,
        RouteConstraintKind, RouteFact, SchemaFact, SchemaFactShape, SchemaPropertyFact,
        SchemaRefFact, SecurityFact, SecuritySchemeFact, SourceSpan, TagFact, node_text,
    },
    parser::ParsedFile,
    workspace::Language,
};

const ADAPTER_ID: &str = "java/jaxrs";
const DEFAULT_JSON: &str = "application/json";
const FORM_URLENCODED: &str = "application/x-www-form-urlencoded";
const PLAIN_TEXT: &str = "text/plain";

/// JAX-RS HTTP method binding annotations, uppercase as written in source.
const HTTP_METHOD_ANNOTATIONS: &[&str] =
    &["GET", "POST", "PUT", "DELETE", "PATCH", "HEAD", "OPTIONS"];

/// `jakarta.ws.rs.core.Response.Status` enum constants mapped to HTTP codes.
const RESPONSE_STATUS_CONSTANTS: &[(&str, &str)] = &[
    ("OK", "200"),
    ("CREATED", "201"),
    ("ACCEPTED", "202"),
    ("NO_CONTENT", "204"),
    ("RESET_CONTENT", "205"),
    ("PARTIAL_CONTENT", "206"),
    ("MOVED_PERMANENTLY", "301"),
    ("FOUND", "302"),
    ("SEE_OTHER", "303"),
    ("NOT_MODIFIED", "304"),
    ("TEMPORARY_REDIRECT", "307"),
    ("BAD_REQUEST", "400"),
    ("UNAUTHORIZED", "401"),
    ("PAYMENT_REQUIRED", "402"),
    ("FORBIDDEN", "403"),
    ("NOT_FOUND", "404"),
    ("METHOD_NOT_ALLOWED", "405"),
    ("NOT_ACCEPTABLE", "406"),
    ("REQUEST_TIMEOUT", "408"),
    ("CONFLICT", "409"),
    ("GONE", "410"),
    ("LENGTH_REQUIRED", "411"),
    ("PRECONDITION_FAILED", "412"),
    ("UNSUPPORTED_MEDIA_TYPE", "415"),
    ("TOO_MANY_REQUESTS", "429"),
    ("INTERNAL_SERVER_ERROR", "500"),
    ("NOT_IMPLEMENTED", "501"),
    ("BAD_GATEWAY", "502"),
    ("SERVICE_UNAVAILABLE", "503"),
    ("GATEWAY_TIMEOUT", "504"),
];

/// `Response` factory methods (besides `status`) mapped to HTTP status codes.
/// `created` additionally contributes a `Location` response header and never
/// carries an entity; `noContent` never carries an entity either.
const RESPONSE_FACTORIES: &[(&str, &str)] = &[
    ("accepted", "202"),
    ("movedPermanently", "301"),
    ("found", "302"),
    ("seeOther", "303"),
    ("notModified", "304"),
    ("temporaryRedirect", "307"),
    ("badRequest", "400"),
    ("unauthorized", "401"),
    ("forbidden", "403"),
    ("notFound", "404"),
    ("methodNotAllowed", "405"),
    ("notAcceptable", "406"),
    ("requestTimeout", "408"),
    ("conflict", "409"),
    ("gone", "410"),
    ("lengthRequired", "411"),
    ("preconditionFailed", "412"),
    ("unsupportedMediaType", "415"),
    ("tooManyRequests", "429"),
    ("serverError", "500"),
    ("internalServerError", "500"),
    ("notImplemented", "501"),
    ("badGateway", "502"),
    ("serviceUnavailable", "503"),
    ("gatewayTimeout", "504"),
];

/// Well-known `jakarta.ws.rs.core.MediaType` constant names mapped to media
/// type strings (matched on the trailing identifier).
const MEDIA_TYPE_CONSTANTS: &[(&str, &str)] = &[
    ("APPLICATION_JSON", DEFAULT_JSON),
    ("APPLICATION_FORM_URLENCODED", FORM_URLENCODED),
    ("MULTIPART_FORM_DATA", "multipart/form-data"),
    ("APPLICATION_OCTET_STREAM", "application/octet-stream"),
    ("APPLICATION_XML", "application/xml"),
    ("APPLICATION_ATOM_XML", "application/atom+xml"),
    ("APPLICATION_SVG_XML", "application/svg+xml"),
    ("APPLICATION_XHTML_XML", "application/xhtml+xml"),
    ("SERVER_SENT_EVENTS", "text/event-stream"),
    ("TEXT_PLAIN", PLAIN_TEXT),
    ("TEXT_HTML", "text/html"),
    ("TEXT_XML", "text/xml"),
    ("WILDCARD", "*/*"),
];

/// Common Java types mapped to OpenAPI primitives (`name`, `format`).
const NAMED_PRIMITIVES: &[(&str, &str, Option<&str>)] = &[
    ("String", "string", None),
    ("CharSequence", "string", None),
    ("Character", "string", None),
    ("Integer", "integer", Some("int32")),
    ("Short", "integer", Some("int32")),
    ("Byte", "integer", Some("int32")),
    ("Long", "integer", Some("int64")),
    ("BigInteger", "integer", None),
    ("Number", "number", None),
    ("Double", "number", Some("double")),
    ("Float", "number", Some("float")),
    ("BigDecimal", "number", None),
    ("Boolean", "boolean", None),
    ("LocalDate", "string", Some("date")),
    ("LocalDateTime", "string", Some("date-time")),
    ("Instant", "string", Some("date-time")),
    ("OffsetDateTime", "string", Some("date-time")),
    ("ZonedDateTime", "string", Some("date-time")),
    ("Duration", "string", None),
    ("UUID", "string", Some("uuid")),
    ("URI", "string", Some("uri")),
    ("URL", "string", Some("uri")),
];

/// Generic base names treated as JSON arrays of their first type argument.
const COLLECTION_LIKE: &[&str] = &[
    "List",
    "ArrayList",
    "LinkedList",
    "Set",
    "HashSet",
    "SortedSet",
    "Collection",
    "Queue",
    "Deque",
    "Iterable",
    "Stream",
];

pub struct JaxrsAdapter;

impl FrameworkAdapter for JaxrsAdapter {
    fn id(&self) -> &'static str {
        ADAPTER_ID
    }
    fn language(&self) -> Language {
        Language::Java
    }
    fn framework(&self) -> &'static str {
        "jaxrs"
    }

    fn matches(&self, context: &AdapterContext<'_>) -> bool {
        context
            .parsed_files
            .iter()
            .any(|f| f.source_file.language == Language::Java && uses_jaxrs(&f.source))
    }

    fn extract(
        &self,
        context: &AdapterContext<'_>,
        facts: &mut Vec<ExtractionFact>,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        let mut java_files: Vec<&ParsedFile> = context
            .parsed_files
            .iter()
            .filter(|f| f.source_file.language == Language::Java)
            .collect();
        java_files.sort_by(|a, b| {
            a.source_file
                .relative_path
                .cmp(&b.source_file.relative_path)
        });

        let types = build_type_index(&java_files);
        let filters = collect_provider_filters(&java_files);
        let mut allocator = FactIdAllocator::new(facts.len());
        let mut referenced: BTreeSet<String> = BTreeSet::new();

        for file in &java_files {
            if !uses_jaxrs(&file.source) {
                continue;
            }
            extract_file(
                file,
                &types,
                &filters,
                &mut allocator,
                facts,
                diagnostics,
                &mut referenced,
            );
        }

        emit_referenced_schemas(&types, &referenced, &mut allocator, facts);
    }
}

fn uses_jaxrs(source: &str) -> bool {
    source.contains("jakarta.ws.rs") || source.contains("javax.ws.rs")
}

/// The `modifiers` child of a declaration (it is a named child, not a field).
fn modifiers_of(declaration: Node<'_>) -> Option<Node<'_>> {
    declaration
        .children(&mut declaration.walk())
        .find(|child| child.kind() == "modifiers")
}

// ---------------------------------------------------------------------------
// Tree walk helpers
// ---------------------------------------------------------------------------

fn for_each_node<'a>(file: &'a ParsedFile, mut f: impl FnMut(Node<'a>)) {
    let mut stack = vec![file.tree.root_node()];
    while let Some(node) = stack.pop() {
        f(node);
        let count = node.child_count();
        for i in (0..count).rev() {
            if let Some(child) = node.child(i as u32) {
                stack.push(child);
            }
        }
    }
}

fn for_each_node_from<'a>(node: Node<'a>, mut f: impl FnMut(Node<'a>)) {
    let mut stack = vec![node];
    while let Some(current) = stack.pop() {
        f(current);
        let count = current.child_count();
        for i in (0..count).rev() {
            if let Some(child) = current.child(i as u32) {
                stack.push(child);
            }
        }
    }
}

fn named_children(node: Node<'_>) -> Vec<Node<'_>> {
    let mut cursor = node.walk();
    node.children(&mut cursor)
        .filter(|c| c.is_named())
        .collect()
}

// ---------------------------------------------------------------------------
// Annotation helpers
// ---------------------------------------------------------------------------

/// Trailing simple name of an annotation (`@Path`, fully qualified or not).
fn annotation_name<'a>(annotation: Node<'a>, source: &'a str) -> &'a str {
    let mut name = "";
    let mut cursor = annotation.walk();
    for child in annotation.children(&mut cursor) {
        if child.kind() == "identifier" {
            name = node_text(source, child);
        }
    }
    name
}

fn find_annotation<'a>(modifiers: Option<Node<'a>>, name: &str, source: &str) -> Option<Node<'a>> {
    let modifiers = modifiers?;
    named_children(modifiers).into_iter().find(|child| {
        matches!(child.kind(), "annotation" | "marker_annotation")
            && annotation_name(*child, source) == name
    })
}

/// First argument of an annotation, unwrapping `{...}` array initializers.
fn annotation_argument<'a>(annotation: Node<'a>) -> Option<Node<'a>> {
    let arguments = named_children(annotation)
        .into_iter()
        .find(|child| child.kind() == "annotation_argument_list")?;
    let argument = named_children(arguments).into_iter().next()?;
    if argument.kind() == "element_value_array_initializer" {
        return named_children(argument).into_iter().next();
    }
    Some(argument)
}

fn annotation_plain_value(annotation: Node<'_>, source: &str) -> Option<String> {
    string_literal_text(annotation_argument(annotation)?, source)
}

fn string_literal_text(node: Node<'_>, source: &str) -> Option<String> {
    if node.kind() != "string_literal" {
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

/// A resolved `@Path` value: literal text, a dynamic (non-literal) argument
/// node, or no annotation at all.
enum PathValue<'a> {
    Literal(Option<String>),
    Dynamic(Node<'a>),
    Missing,
}

fn path_annotation_value<'a>(modifiers: Option<Node<'a>>, source: &str) -> PathValue<'a> {
    let Some(annotation) = find_annotation(modifiers, "Path", source) else {
        return PathValue::Missing;
    };
    match annotation_argument(annotation) {
        None => PathValue::Literal(None),
        Some(arg) if arg.kind() == "string_literal" => {
            PathValue::Literal(string_literal_text(arg, source))
        }
        Some(arg) => PathValue::Dynamic(arg),
    }
}

/// Resolves a `@Consumes`/`@Produces` value (string literal, `MediaType`
/// constant, or `{...}` array) to a media type string.
fn media_annotation(modifiers: Option<Node<'_>>, name: &str, source: &str) -> Option<String> {
    let annotation = find_annotation(modifiers, name, source)?;
    media_type_value(annotation_argument(annotation)?, source)
}

fn media_type_value(node: Node<'_>, source: &str) -> Option<String> {
    match node.kind() {
        "string_literal" => string_literal_text(node, source),
        "field_access" | "identifier" => {
            let name = constant_name(node, source);
            MEDIA_TYPE_CONSTANTS
                .iter()
                .find(|(constant, _)| *constant == name)
                .map(|(_, media)| (*media).to_string())
        }
        _ => None,
    }
}

/// Right-most identifier of a field access chain (`Response.Status.CREATED`
/// -> `"CREATED"`).
fn constant_name<'a>(node: Node<'a>, source: &'a str) -> &'a str {
    let mut current = node;
    loop {
        match current.kind() {
            "field_access" | "scoped_identifier" | "scoped_type_identifier" => {
                match current
                    .child_by_field_name("field")
                    .or_else(|| current.child_by_field_name("identifier"))
                {
                    Some(next) => current = next,
                    None => match named_children(current).last() {
                        Some(last) => current = *last,
                        None => return "",
                    },
                }
            }
            "identifier" | "type_identifier" => return node_text(source, current),
            _ => return "",
        }
    }
}

fn join_paths(base: &str, path: Option<&str>) -> String {
    let path = path.unwrap_or("");
    if path.is_empty() {
        if base.is_empty() {
            return "/".to_string();
        }
        return base.trim_end_matches('/').to_string();
    }
    let path = if path.starts_with('/') {
        path.to_string()
    } else {
        format!("/{path}")
    };
    if base.is_empty() {
        return path;
    }
    format!("{}{}", base.trim_end_matches('/'), path)
}

// ---------------------------------------------------------------------------
// MicroProfile OpenAPI tags, JSR-250 security annotations, @Provider filters
// ---------------------------------------------------------------------------

/// Collects `name` values from every `@Tag` annotation on a declaration.
/// Accepts `@Tag(name = "x")` and the positional shorthand; non-literal
/// arguments are reported by the caller via `CHARTE_RS_JAXRS_TAG_NAME_MISSING`.
fn mp_tag_annotations<'a>(
    modifiers: Option<Node<'a>>,
    source: &'a str,
) -> Vec<(Option<String>, Node<'a>)> {
    let Some(modifiers) = modifiers else {
        return Vec::new();
    };
    named_children(modifiers)
        .into_iter()
        .filter(|annotation| {
            matches!(annotation.kind(), "annotation" | "marker_annotation")
                && annotation_name(*annotation, source) == "Tag"
        })
        .map(|annotation| (tag_name_argument(annotation, source), annotation))
        .collect()
}

fn tag_name_argument(annotation: Node<'_>, source: &str) -> Option<String> {
    let arguments = named_children(annotation)
        .into_iter()
        .find(|child| child.kind() == "annotation_argument_list")?;
    for argument in named_children(arguments) {
        match argument.kind() {
            // Positional shorthand: the first literal is the tag name.
            "string_literal" => return string_literal_text(argument, source),
            "element_value_pair" => {
                if let Some(key) = argument.child_by_field_name("key")
                    && node_text(source, key) == "name"
                {
                    return argument
                        .child_by_field_name("value")
                        .and_then(|value| string_literal_text(value, source));
                }
            }
            _ => {}
        }
    }
    None
}

/// Security evidence from one declaration: role restrictions (`@RolesAllowed`)
/// or an explicit open/closed marker. The node is the annotation itself, used
/// for fact provenance spans.
enum RolesEvidence<'a> {
    Allowed(Vec<String>, Node<'a>),
    PermitAll(Node<'a>),
    DenyAll(Node<'a>),
}

fn roles_annotation<'a>(modifiers: Option<Node<'a>>, source: &'a str) -> Option<RolesEvidence<'a>> {
    let modifiers = modifiers?;
    for annotation in named_children(modifiers) {
        if !matches!(annotation.kind(), "annotation" | "marker_annotation") {
            continue;
        }
        match annotation_name(annotation, source) {
            "RolesAllowed" => {
                let roles = annotation_string_values(annotation, source);
                return Some(RolesEvidence::Allowed(roles, annotation));
            }
            "PermitAll" => return Some(RolesEvidence::PermitAll(annotation)),
            "DenyAll" => return Some(RolesEvidence::DenyAll(annotation)),
            _ => {}
        }
    }
    None
}

/// Every string-literal element of an annotation value, flattening
/// `{...}` array initializers: `{"ADMIN", "USER"}`, `"ADMIN"`.
fn annotation_string_values(annotation: Node<'_>, source: &str) -> Vec<String> {
    let Some(arguments) = named_children(annotation)
        .into_iter()
        .find(|child| child.kind() == "annotation_argument_list")
    else {
        return Vec::new();
    };
    let mut values = Vec::new();
    for argument in named_children(arguments) {
        match argument.kind() {
            "string_literal" => {
                if let Some(text) = string_literal_text(argument, source) {
                    values.push(text);
                }
            }
            "element_value_array_initializer" => {
                for element in named_children(argument) {
                    if let Some(text) = string_literal_text(element, source) {
                        values.push(text);
                    }
                }
            }
            _ => {}
        }
    }
    values.sort();
    values.dedup();
    values
}

/// True when a role name hints at an authenticated/administrative grant.
/// This is a heuristic promotion and is documented as such in the README.
fn role_has_security_hint(role: &str) -> bool {
    let lower = role.to_ascii_lowercase();
    lower.contains("admin") || lower.contains("auth") || lower.contains("user")
}

/// True when a class name hints at authentication handling. Call-site-free
/// variant of the express middleware heuristic applied to filter class names.
fn class_name_has_auth_hint(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("auth")
        || lower.contains("bearer")
        || lower.contains("apikey")
        || lower.contains("api_key")
        || lower.contains("api-key")
        || lower.contains("token")
        || lower.contains("passport")
        || lower.contains("jwt")
}

/// A scanned `@Provider` class implementing `ContainerRequestFilter` whose
/// name hints at authentication. JAX-RS wires filters through deployment,
/// which cannot be recovered statically; the coarse application-wide scope is
/// documented in the fixture README.
struct FilterEvidence {
    name: String,
    span: SourceSpan,
}

/// Finds auth-hinted `@Provider ContainerRequestFilter` classes across every
/// scanned file, ordered by class name so emitted facts stay deterministic.
fn collect_provider_filters(files: &[&ParsedFile]) -> Vec<FilterEvidence> {
    let mut found: BTreeMap<String, FilterEvidence> = BTreeMap::new();
    for file in files {
        let source = &file.source;
        let rel = &file.source_file.relative_path;
        for_each_node(file, |node| {
            if node.kind() != "class_declaration" {
                return;
            }
            let Some(name_node) = node.child_by_field_name("name") else {
                return;
            };
            let class_name = node_text(source, name_node);
            let has_provider = find_annotation(modifiers_of(node), "Provider", source).is_some();
            let is_request_filter = node
                .child_by_field_name("interfaces")
                .map(|interfaces| node_text(source, interfaces).contains("ContainerRequestFilter"))
                .unwrap_or(false);
            if !has_provider || !is_request_filter || !class_name_has_auth_hint(class_name) {
                return;
            }
            found
                .entry(class_name.to_string())
                .or_insert_with(|| FilterEvidence {
                    name: class_name.to_string(),
                    span: SourceSpan::from_node(rel.clone(), node, "jaxrs_provider_filter"),
                });
        });
    }
    found.into_values().collect()
}

// ---------------------------------------------------------------------------
// Type index (records and classes used as entities / bean params)
// ---------------------------------------------------------------------------

struct TypeDecl<'a> {
    file: &'a ParsedFile,
    node: Node<'a>,
    is_record: bool,
}

fn build_type_index<'a>(files: &[&'a ParsedFile]) -> BTreeMap<String, TypeDecl<'a>> {
    let mut index: BTreeMap<String, TypeDecl<'a>> = BTreeMap::new();
    for file in files {
        for_each_node(file, |node| {
            if node.kind() != "class_declaration" && node.kind() != "record_declaration" {
                return;
            }
            let Some(name) = node.child_by_field_name("name") else {
                return;
            };
            let entry = TypeDecl {
                file,
                node,
                is_record: node.kind() == "record_declaration",
            };
            index
                .entry(node_text(&file.source, name).to_string())
                .or_insert(entry);
        });
    }
    index
}

/// Emits named component schemas for every referenced entity type, expanding
/// transitively through property types. Types are visited in name order so the
/// allocated fact IDs stay deterministic.
fn emit_referenced_schemas(
    types: &BTreeMap<String, TypeDecl<'_>>,
    referenced: &BTreeSet<String>,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
) {
    let mut emitted: BTreeSet<String> = BTreeSet::new();
    let mut pending: Vec<String> = referenced.iter().cloned().collect();
    let mut cursor = 0;
    while cursor < pending.len() {
        let name = pending[cursor].clone();
        cursor += 1;
        if !emitted.insert(name.clone()) {
            continue;
        }
        let Some(decl) = types.get(&name) else {
            continue;
        };
        let reason = if decl.is_record {
            "jaxrs_record_schema"
        } else {
            "jaxrs_class_schema"
        };
        let mut fresh: BTreeSet<String> = BTreeSet::new();
        let shape = schema_shape_for_decl(decl, types, &mut fresh);
        facts.push(ExtractionFact::Schema(SchemaFact {
            schema_version: 1,
            id: allocator.next_id("schema"),
            adapter_id: ADAPTER_ID.to_string(),
            name: name.clone(),
            schema: shape,
            confidence: Confidence::Exact,
            source_span: SourceSpan::from_node(
                decl.file.source_file.relative_path.clone(),
                decl.node,
                reason,
            ),
            extraction_reason: reason.to_string(),
        }));
        for next in fresh {
            if !emitted.contains(&next) {
                pending.push(next);
            }
        }
    }
}

fn schema_shape_for_decl(
    decl: &TypeDecl<'_>,
    types: &BTreeMap<String, TypeDecl<'_>>,
    referenced: &mut BTreeSet<String>,
) -> SchemaFactShape {
    let source = &decl.file.source;
    let rel = decl.file.source_file.relative_path.clone();
    let mut properties: BTreeMap<String, SchemaPropertyFact> = BTreeMap::new();
    let mut required: Vec<String> = Vec::new();

    if decl.is_record {
        // Record components live in `formal_parameters` under the declaration.
        if let Some(parameters) = decl.node.child_by_field_name("parameters") {
            for component in named_children(parameters) {
                if component.kind() != "formal_parameter" {
                    continue;
                }
                let (Some(type_node), Some(name_node)) = (
                    component.child_by_field_name("type"),
                    component.child_by_field_name("name"),
                ) else {
                    continue;
                };
                let name = node_text(source, name_node).to_string();
                properties.insert(
                    name.clone(),
                    SchemaPropertyFact {
                        schema: schema_for_type(type_node, source, types, referenced),
                        required: true,
                        source_span: SourceSpan::from_node(
                            rel.clone(),
                            component,
                            "jaxrs_record_component",
                        ),
                    },
                );
                required.push(name);
            }
        }
    } else if let Some(body) = decl.node.child_by_field_name("body") {
        for member in named_children(body) {
            if member.kind() != "field_declaration" {
                continue;
            }
            // Static members are constants, not DTO state.
            if named_children(member)
                .iter()
                .any(|child| child.kind() == "static")
            {
                continue;
            }
            let Some(type_node) = member.child_by_field_name("type") else {
                continue;
            };
            for declarator in named_children(member) {
                if declarator.kind() != "variable_declarator" {
                    continue;
                }
                let Some(name_node) = declarator.child_by_field_name("name") else {
                    continue;
                };
                let name = node_text(source, name_node).to_string();
                properties.insert(
                    name.clone(),
                    SchemaPropertyFact {
                        schema: schema_for_type(type_node, source, types, referenced),
                        required: true,
                        source_span: SourceSpan::from_node(
                            rel.clone(),
                            member,
                            "jaxrs_class_field",
                        ),
                    },
                );
                required.push(name);
            }
        }
    }

    SchemaFactShape::Object {
        properties,
        required,
    }
}

// ---------------------------------------------------------------------------
// Java type mapping
// ---------------------------------------------------------------------------

fn is_primitive_type(node: Node<'_>) -> bool {
    matches!(
        node.kind(),
        "integral_type" | "floating_point_type" | "boolean_type" | "char_type"
    )
}

/// Simple name of a type expression: `List<UserDto>` -> `List`,
/// `com.example.UserDto` -> `UserDto`.
fn type_simple_name(node: Node<'_>, source: &str) -> String {
    match node.kind() {
        "type_identifier" => node_text(source, node).to_string(),
        "scoped_type_identifier" => {
            let children = named_children(node);
            children
                .last()
                .map(|last| type_simple_name(*last, source))
                .unwrap_or_default()
        }
        "generic_type" => named_children(node)
            .first()
            .map(|base| type_simple_name(*base, source))
            .unwrap_or_default(),
        "annotated_type" => {
            let children = named_children(node);
            children
                .iter()
                .rev()
                .find_map(|child| {
                    (!matches!(
                        child.kind(),
                        "annotation" | "marker_annotation" | "modifiers"
                    ))
                    .then(|| type_simple_name(*child, source))
                })
                .unwrap_or_default()
        }
        _ => String::new(),
    }
}

fn primitive_schema(name: &str, format: Option<&str>) -> SchemaRefFact {
    SchemaRefFact::Inline {
        schema: SchemaFactShape::Primitive {
            name: name.to_string(),
            format: format.map(str::to_string),
        },
    }
}

/// Maps a Java type expression to an OpenAPI schema reference, recording any
/// workspace entity types it points at in `referenced`.
fn schema_for_type(
    node: Node<'_>,
    source: &str,
    types: &BTreeMap<String, TypeDecl<'_>>,
    referenced: &mut BTreeSet<String>,
) -> SchemaRefFact {
    match node.kind() {
        "integral_type" => primitive_schema(
            "integer",
            Some(if node_text(source, node) == "long" {
                "int64"
            } else {
                "int32"
            }),
        ),
        "floating_point_type" => primitive_schema(
            "number",
            Some(if node_text(source, node) == "float" {
                "float"
            } else {
                "double"
            }),
        ),
        "boolean_type" => primitive_schema("boolean", None),
        "char_type" => primitive_schema("string", None),
        "array_type" => {
            let items = named_children(node)
                .first()
                .map(|element| Box::new(schema_for_type(*element, source, types, referenced)))
                .unwrap_or_else(|| Box::new(SchemaRefFact::Unknown));
            SchemaRefFact::Inline {
                schema: SchemaFactShape::Array { items },
            }
        }
        "generic_type" => {
            let children = named_children(node);
            let base = children
                .first()
                .map(|base| type_simple_name(*base, source))
                .unwrap_or_default();
            let arguments: Vec<Node> = children
                .iter()
                .find(|child| child.kind() == "type_arguments")
                .map(|arguments| named_children(*arguments))
                .unwrap_or_default();
            match base.as_str() {
                "GenericEntity" if arguments.len() == 1 => {
                    schema_for_type(arguments[0], source, types, referenced)
                }
                "Optional" if arguments.len() == 1 => SchemaRefFact::Inline {
                    schema: SchemaFactShape::Nullable {
                        schema: Box::new(schema_for_type(arguments[0], source, types, referenced)),
                    },
                },
                name if COLLECTION_LIKE.contains(&name) && !arguments.is_empty() => {
                    SchemaRefFact::Inline {
                        schema: SchemaFactShape::Array {
                            items: Box::new(schema_for_type(
                                arguments[0],
                                source,
                                types,
                                referenced,
                            )),
                        },
                    }
                }
                name if matches!(name, "Map" | "HashMap" | "TreeMap" | "SortedMap")
                    && arguments.len() >= 2 =>
                {
                    SchemaRefFact::Inline {
                        schema: SchemaFactShape::Map {
                            additional_properties: Box::new(schema_for_type(
                                arguments[1],
                                source,
                                types,
                                referenced,
                            )),
                        },
                    }
                }
                _ => named_reference(&base, types, referenced),
            }
        }
        "type_identifier" | "scoped_type_identifier" => {
            named_reference(&type_simple_name(node, source), types, referenced)
        }
        "annotated_type" => match named_children(node).last() {
            Some(inner) => schema_for_type(*inner, source, types, referenced),
            None => SchemaRefFact::Unknown,
        },
        _ => SchemaRefFact::Unknown,
    }
}
fn named_reference(
    name: &str,
    types: &BTreeMap<String, TypeDecl<'_>>,
    referenced: &mut BTreeSet<String>,
) -> SchemaRefFact {
    if let Some((_, _, primitive_format)) = NAMED_PRIMITIVES
        .iter()
        .find(|(candidate, _, _)| *candidate == name)
    {
        return primitive_schema(
            NAMED_PRIMITIVES
                .iter()
                .find(|(candidate, _, _)| *candidate == name)
                .map(|(_, primitive, _)| *primitive)
                .unwrap_or("string"),
            *primitive_format,
        );
    }
    if types.contains_key(name) {
        referenced.insert(name.to_string());
        SchemaRefFact::Ref {
            name: name.to_string(),
        }
    } else {
        SchemaRefFact::Unknown
    }
}
// ---------------------------------------------------------------------------
// Route extraction (class-level + method-level @Path composition)
// ---------------------------------------------------------------------------

fn extract_file<'a>(
    file: &'a ParsedFile,
    types: &BTreeMap<String, TypeDecl<'a>>,
    filters: &[FilterEvidence],
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
    diagnostics: &mut Vec<Diagnostic>,
    referenced: &mut BTreeSet<String>,
) {
    let source = &file.source;
    let rel = file.source_file.relative_path.clone();

    let mut classes: Vec<Node> = Vec::new();
    for_each_node(file, |node| {
        if node.kind() == "class_declaration" {
            classes.push(node);
        }
    });
    classes.sort_by_key(|class| class.start_byte());

    for class in classes {
        let class_modifiers = modifiers_of(class);
        let base_path = match path_annotation_value(class_modifiers, source) {
            PathValue::Literal(path) => path.unwrap_or_default(),
            PathValue::Dynamic(value_node) => {
                diagnostics.push(Diagnostic::warning(
                    "CHARTE_RS_JAXRS_DYNAMIC_PATH",
                    "JAX-RS @Path value is not a string literal; the resource class was skipped.",
                    Some(ADAPTER_ID.to_string()),
                    Some(SourceSpan::from_node(
                        rel.clone(),
                        value_node,
                        "jaxrs_dynamic_path",
                    )),
                ));
                continue;
            }
            PathValue::Missing => String::new(),
        };

        let Some(body) = class.child_by_field_name("body") else {
            continue;
        };
        let class_name = class
            .child_by_field_name("name")
            .map(|name| node_text(source, name))
            .unwrap_or("Resource");

        let mut methods: Vec<Node> = named_children(body)
            .into_iter()
            .filter(|method| method.kind() == "method_declaration")
            .collect();
        methods.sort_by_key(|method| method.start_byte());

        for method in methods {
            extract_method(
                file,
                class_modifiers,
                class_name,
                method,
                &base_path,
                filters,
                types,
                allocator,
                facts,
                diagnostics,
                referenced,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn extract_method<'a>(
    file: &'a ParsedFile,
    class_modifiers: Option<Node<'a>>,
    class_name: &str,
    method: Node<'a>,
    base_path: &str,
    filters: &[FilterEvidence],
    types: &BTreeMap<String, TypeDecl<'a>>,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
    diagnostics: &mut Vec<Diagnostic>,
    referenced: &mut BTreeSet<String>,
) {
    let source = &file.source;
    let rel = file.source_file.relative_path.clone();
    let modifiers = modifiers_of(method);

    // HTTP binding annotations on this method, in source order.
    let verbs: Vec<(String, Node)> = modifiers
        .map(|mods| {
            named_children(mods)
                .into_iter()
                .filter(|annotation| annotation.kind() == "marker_annotation")
                .filter_map(|annotation| {
                    let name = annotation_name(annotation, source);
                    HTTP_METHOD_ANNOTATIONS
                        .contains(&name)
                        .then(|| (name.to_string(), annotation))
                })
                .collect()
        })
        .unwrap_or_default();
    if verbs.is_empty() {
        // Sub-resource locators and helper methods are not expanded.
        return;
    }

    let path = match path_annotation_value(modifiers, source) {
        PathValue::Literal(method_path) => join_paths(base_path, method_path.as_deref()),
        PathValue::Dynamic(value_node) => {
            diagnostics.push(Diagnostic::warning(
                "CHARTE_RS_JAXRS_DYNAMIC_PATH",
                "JAX-RS @Path value is not a string literal; the route was skipped.",
                Some(ADAPTER_ID.to_string()),
                Some(SourceSpan::from_node(
                    rel.clone(),
                    value_node,
                    "jaxrs_dynamic_path",
                )),
            ));
            return;
        }
        PathValue::Missing => join_paths(base_path, None),
    };

    let method_name = method
        .child_by_field_name("name")
        .map(|name| node_text(source, name))
        .unwrap_or("handler");
    let handler = format!("{class_name}.{method_name}");

    // `@Deprecated` has no dedicated renderer field; it is recorded in the
    // route fact's extraction-reason provenance instead.
    let route_reason = if find_annotation(modifiers, "Deprecated", source).is_some() {
        "jaxrs_resource_method+deprecated"
    } else {
        "jaxrs_resource_method"
    };
    // Javadoc attached directly above the resource method lifts into the
    // operation description; plain `//` comments are internal notes.
    let javadoc = attached_javadoc(method, source);
    // Class-level `@Tag`s apply to every route of the resource; method-level
    // ones add on top. Non-literal names warn once per annotation.
    let mut tags: Vec<(String, Node)> = Vec::new();
    for (name, annotation) in mp_tag_annotations(class_modifiers, source)
        .into_iter()
        .chain(mp_tag_annotations(modifiers, source))
    {
        match name {
            Some(name) => tags.push((name, annotation)),
            None => diagnostics.push(Diagnostic::warning(
                "CHARTE_RS_JAXRS_TAG_NAME_MISSING",
                "MicroProfile @Tag has no literal `name`; the tag was skipped.",
                Some(ADAPTER_ID.to_string()),
                Some(SourceSpan::from_node(
                    rel.clone(),
                    annotation,
                    "jaxrs_mp_tag",
                )),
            )),
        }
    }
    // Method-level security annotations override class-level ones, matching
    // JAX-RS inheritance semantics.
    let roles =
        roles_annotation(modifiers, source).or_else(|| roles_annotation(class_modifiers, source));

    for (verb, _annotation) in verbs {
        let id = allocator.next_id("route");
        facts.push(ExtractionFact::Route(RouteFact {
            schema_version: 1,
            id: id.clone(),
            adapter_id: ADAPTER_ID.to_string(),
            method: verb.to_ascii_lowercase(),
            path: path.clone(),
            handler: handler.clone(),
            confidence: Confidence::Exact,
            source_span: SourceSpan::from_node(rel.clone(), method, route_reason),
            extraction_reason: route_reason.to_string(),
        }));

        if let Some((text, comment)) = &javadoc {
            facts.push(ExtractionFact::Description(DescriptionFact {
                schema_version: 1,
                id: allocator.next_id("description"),
                adapter_id: ADAPTER_ID.to_string(),
                route_id: id.clone(),
                text: text.clone(),
                source_span: SourceSpan::from_node(rel.clone(), *comment, "jaxrs_doc_comment"),
                extraction_reason: "jaxrs_doc_comment".to_string(),
            }));
        }
        for (tag, tag_node) in &tags {
            facts.push(ExtractionFact::Tag(TagFact {
                schema_version: 1,
                id: allocator.next_id("tag"),
                adapter_id: ADAPTER_ID.to_string(),
                route_id: id.clone(),
                name: tag.clone(),
                confidence: Confidence::Exact,
                source_span: SourceSpan::from_node(rel.clone(), *tag_node, "jaxrs_mp_tag"),
                extraction_reason: "jaxrs_mp_tag".to_string(),
            }));
        }
        // Auth-hinted @Provider ContainerRequestFilter classes are wired
        // application-wide by deployment; that coarse scope is locked here.
        for (order, filter) in filters.iter().enumerate() {
            facts.push(ExtractionFact::Middleware(MiddlewareFact {
                schema_version: 1,
                id: allocator.next_id("middleware"),
                adapter_id: ADAPTER_ID.to_string(),
                route_id: id.clone(),
                router: "application".to_string(),
                middleware: filter.name.clone(),
                order,
                confidence: Confidence::Inferred,
                source_span: filter.span.clone(),
                extraction_reason: "jaxrs_provider_filter".to_string(),
            }));
            facts.push(ExtractionFact::Security(SecurityFact {
                schema_version: 1,
                id: allocator.next_id("security"),
                adapter_id: ADAPTER_ID.to_string(),
                route_id: id.clone(),
                scheme_name: "jaxrs-filter".to_string(),
                scheme: SecuritySchemeFact::Http {
                    scheme: "bearer".to_string(),
                    bearer_format: None,
                },
                metadata: None,
                confidence: Confidence::Partial,
                source_span: filter.span.clone(),
                extraction_reason: "jaxrs_filter_auth_hint".to_string(),
            }));
        }
        emit_roles_facts(roles.as_ref(), &rel, &id, allocator, facts);
        emit_parameter_facts(
            file,
            class_modifiers,
            method,
            &id,
            &handler,
            types,
            allocator,
            facts,
            diagnostics,
            referenced,
        );
        emit_response_facts(
            file,
            class_modifiers,
            method,
            &id,
            &handler,
            types,
            allocator,
            facts,
            referenced,
        );
    }
}

/// Emits the JSR-250 security evidence for a route. Every variant records a
/// custom-matcher constraint; role names hinting at authentication
/// (`admin`/`auth`/`user` substrings) additionally promote an HTTP bearer
/// security requirement — a documented heuristic, not a declaration.
fn emit_roles_facts(
    roles: Option<&RolesEvidence>,
    rel: &str,
    route_id: &str,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
) {
    let Some(roles) = roles else {
        return;
    };
    let (matcher, span, hinted_roles): (String, &Node, &[String]) = match roles {
        RolesEvidence::Allowed(names, node) => (
            format!("jaxrs_roles:{}", names.join(",")),
            node,
            names.as_slice(),
        ),
        RolesEvidence::PermitAll(node) => ("jaxrs_permit_all".to_string(), node, &[] as &[String]),
        RolesEvidence::DenyAll(node) => ("jaxrs_deny_all".to_string(), node, &[] as &[String]),
    };
    facts.push(ExtractionFact::RouteConstraint(RouteConstraintFact {
        schema_version: 1,
        id: allocator.next_id("route-constraint"),
        adapter_id: ADAPTER_ID.to_string(),
        route_id: route_id.to_string(),
        constraint: RouteConstraintKind::CustomMatcher { name: matcher },
        confidence: Confidence::Exact,
        source_span: SourceSpan::from_node(rel.to_string(), *span, "jaxrs_roles_allowed"),
        extraction_reason: "jaxrs_roles_allowed".to_string(),
    }));
    if hinted_roles.is_empty() {
        return;
    }
    if !hinted_roles.iter().any(|role| role_has_security_hint(role)) {
        return;
    }
    facts.push(ExtractionFact::Security(SecurityFact {
        schema_version: 1,
        id: allocator.next_id("security"),
        adapter_id: ADAPTER_ID.to_string(),
        route_id: route_id.to_string(),
        scheme_name: "jaxrs-roles".to_string(),
        scheme: SecuritySchemeFact::Http {
            scheme: "bearer".to_string(),
            bearer_format: None,
        },
        metadata: None,
        confidence: Confidence::Partial,
        source_span: SourceSpan::from_node(rel.to_string(), *span, "jaxrs_roles_security_hint"),
        extraction_reason: "jaxrs_roles_security_hint".to_string(),
    }));
}

/// Lifts the Javadoc (`/** ... */`) attached directly above a resource method
/// into operation-description text. Comment markers are stripped, each line is
/// trimmed, and non-empty lines join with a single space. Returns the comment
/// node for span provenance, or `None` when no Javadoc is present or nothing
/// remains after stripping.
fn attached_javadoc<'a>(method: Node<'a>, source: &str) -> Option<(String, Node<'a>)> {
    let comment = method.prev_sibling()?;
    if comment.kind() != "block_comment" {
        return None;
    }
    let raw = node_text(source, comment);
    let inner = raw.strip_prefix("/**")?;
    let inner = inner.strip_suffix("*/").unwrap_or(inner);
    let mut lines: Vec<&str> = Vec::new();
    for line in inner.lines() {
        let line = line.trim().trim_start_matches('*').trim();
        if !line.is_empty() {
            lines.push(line);
        }
    }
    let text = lines.join(" ");
    (!text.is_empty()).then_some((text, comment))
}

// ---------------------------------------------------------------------------
// Parameter extraction (@PathParam/@QueryParam/@HeaderParam/@CookieParam/
// @FormParam/@BeanParam/@Context plus unannotated entity parameters)
// ---------------------------------------------------------------------------

#[derive(Default)]
struct ParamSinks<'a> {
    params: Vec<ParamDraft<'a>>,
    form_fields: Vec<(String, SchemaRefFact, SourceSpan)>,
    body: Option<(Node<'a>, SourceSpan)>,
}

struct ParamDraft<'a> {
    location: ParameterLocation,
    name: String,
    required: bool,
    schema: SchemaRefFact,
    node: Node<'a>,
    reason: String,
}

/// How an annotated member is interpreted: resource-method parameters turn
/// unannotated members into entity bodies, while members inside a
/// `@BeanParam` type only contribute when explicitly annotated.
#[derive(Clone, Copy, PartialEq)]
enum MemberMode {
    ResourceParam,
    BeanField,
}

/// The pieces of a parameter-like member, normalized across
/// `formal_parameter` (resource methods, record components) and
/// `field_declaration` + `variable_declarator` (POJO bean fields).
struct MemberParts<'a> {
    span_node: Node<'a>,
    modifiers: Option<Node<'a>>,
    type_node: Option<Node<'a>>,
    name: Option<String>,
}

#[allow(clippy::too_many_arguments)]
fn emit_parameter_facts<'a>(
    file: &'a ParsedFile,
    class_modifiers: Option<Node<'a>>,
    method: Node<'a>,
    route_id: &str,
    handler: &str,
    types: &BTreeMap<String, TypeDecl<'a>>,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
    diagnostics: &mut Vec<Diagnostic>,
    referenced: &mut BTreeSet<String>,
) {
    let source = &file.source;
    let rel = file.source_file.relative_path.clone();
    let consumes = media_annotation(method.child_by_field_name("modifiers"), "Consumes", source)
        .or_else(|| media_annotation(class_modifiers, "Consumes", source));

    let mut sinks = ParamSinks::default();
    let mut visited_beans: BTreeSet<String> = BTreeSet::new();

    if let Some(parameters) = method.child_by_field_name("parameters") {
        for parameter in named_children(parameters) {
            if parameter.kind() != "formal_parameter" {
                continue;
            }
            let parts = MemberParts {
                span_node: parameter,
                // `formal_parameter` does not expose `modifiers` as a named
                // field in this grammar; look the child up by kind.
                modifiers: modifiers_of(parameter),
                type_node: parameter.child_by_field_name("type"),
                name: parameter
                    .child_by_field_name("name")
                    .map(|name| node_text(source, name).to_string()),
            };
            process_member(
                file,
                parts,
                MemberMode::ResourceParam,
                &mut sinks,
                types,
                referenced,
                &mut visited_beans,
                diagnostics,
            );
        }
    }

    for draft in sinks.params {
        facts.push(ExtractionFact::Parameter(ParameterFact {
            schema_version: 1,
            id: allocator.next_id("parameter"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            handler: handler.to_string(),
            name: draft.name,
            location: draft.location,
            required: draft.required,
            schema: draft.schema,
            confidence: Confidence::Exact,
            source_span: SourceSpan::from_node(rel.clone(), draft.node, draft.reason.clone()),
            extraction_reason: draft.reason,
        }));
    }

    if !sinks.form_fields.is_empty() {
        let mut properties: BTreeMap<String, SchemaPropertyFact> = BTreeMap::new();
        let mut required: Vec<String> = Vec::new();
        for (name, schema, span) in &sinks.form_fields {
            properties.insert(
                name.clone(),
                SchemaPropertyFact {
                    schema: schema.clone(),
                    required: true,
                    source_span: span.clone(),
                },
            );
            required.push(name.clone());
        }
        facts.push(ExtractionFact::RequestBody(RequestBodyFact {
            schema_version: 1,
            id: allocator.next_id("request-body"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            handler: handler.to_string(),
            media_type: consumes.unwrap_or_else(|| FORM_URLENCODED.to_string()),
            schema: SchemaRefFact::Inline {
                schema: SchemaFactShape::Object {
                    properties,
                    required,
                },
            },
            required: true,
            confidence: Confidence::Exact,
            source_span: SourceSpan::from_node(rel.clone(), method, "jaxrs_form_params"),
            extraction_reason: "jaxrs_form_params".to_string(),
        }));
    } else if let Some((type_node, span)) = sinks.body {
        facts.push(ExtractionFact::RequestBody(RequestBodyFact {
            schema_version: 1,
            id: allocator.next_id("request-body"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            handler: handler.to_string(),
            media_type: consumes.unwrap_or_else(|| DEFAULT_JSON.to_string()),
            schema: schema_for_type(type_node, source, types, referenced),
            required: true,
            confidence: Confidence::Exact,
            source_span: span,
            extraction_reason: "jaxrs_entity_parameter".to_string(),
        }));
    }
}
#[allow(clippy::too_many_arguments)]
fn process_member<'a>(
    file: &'a ParsedFile,
    parts: MemberParts<'a>,
    mode: MemberMode,
    sinks: &mut ParamSinks<'a>,
    types: &BTreeMap<String, TypeDecl<'a>>,
    referenced: &mut BTreeSet<String>,
    visited_beans: &mut BTreeSet<String>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let source = &file.source;
    let rel = file.source_file.relative_path.clone();
    let type_node = parts.type_node;
    let var_name = parts.name.unwrap_or_default();
    if find_annotation(parts.modifiers, "Context", source).is_some() {
        // Injectable runtime context; not part of the API contract.
        return;
    }

    if let Some(bean_annotation) = find_annotation(parts.modifiers, "BeanParam", source) {
        expand_bean_param(
            file,
            bean_annotation,
            type_node,
            sinks,
            types,
            referenced,
            visited_beans,
            diagnostics,
        );
        return;
    }

    let simple_locations = [
        (
            "PathParam",
            ParameterLocation::Path,
            true,
            "jaxrs_path_param",
        ),
        (
            "QueryParam",
            ParameterLocation::Query,
            false,
            "jaxrs_query_param",
        ),
        (
            "HeaderParam",
            ParameterLocation::Header,
            false,
            "jaxrs_header_param",
        ),
        (
            "CookieParam",
            ParameterLocation::Cookie,
            false,
            "jaxrs_cookie_param",
        ),
    ];
    for (annotation, location, always_required, reason_base) in simple_locations {
        let Some(found) = find_annotation(parts.modifiers, annotation, source) else {
            continue;
        };
        // `@DefaultValue("x")` supplies a fallback: the parameter is optional
        // and the default is recorded in the extraction reason provenance.
        let default_value = find_annotation(parts.modifiers, "DefaultValue", source)
            .and_then(|default| annotation_plain_value(default, source));
        let mut reason = reason_base.to_string();
        if let Some(default) = &default_value {
            reason.push_str(&format!("+default={default}"));
        }
        if find_annotation(parts.modifiers, "Encoded", source).is_some() {
            reason.push_str("+encoded");
        }
        let is_path = matches!(location, ParameterLocation::Path);
        sinks.params.push(ParamDraft {
            location,
            name: annotation_plain_value(found, source).unwrap_or_else(|| var_name.clone()),
            // OpenAPI requires path parameters to be mandatory; a
            // `@DefaultValue` only relaxes the other locations.
            required: is_path
                || (default_value.is_none()
                    && (always_required || type_node.is_some_and(is_primitive_type))),
            schema: type_node
                .map(|t| schema_for_type(t, source, types, referenced))
                .unwrap_or(SchemaRefFact::Unknown),
            node: parts.span_node,
            reason,
        });
        return;
    }

    if let Some(form_annotation) = find_annotation(parts.modifiers, "FormParam", source) {
        sinks.form_fields.push((
            annotation_plain_value(form_annotation, source).unwrap_or_else(|| var_name.clone()),
            type_node
                .map(|t| schema_for_type(t, source, types, referenced))
                .unwrap_or(SchemaRefFact::Unknown),
            SourceSpan::from_node(rel.clone(), form_annotation, "jaxrs_form_param"),
        ));
        return;
    }

    if mode == MemberMode::ResourceParam
        && sinks.body.is_none()
        && let Some(t) = type_node
    {
        sinks.body = Some((
            t,
            SourceSpan::from_node(rel.clone(), parts.span_node, "jaxrs_entity_parameter"),
        ));
    }
}

#[allow(clippy::too_many_arguments)]
fn expand_bean_param<'a>(
    resource_file: &'a ParsedFile,
    bean_annotation: Node<'a>,
    type_node: Option<Node<'a>>,
    sinks: &mut ParamSinks<'a>,
    types: &BTreeMap<String, TypeDecl<'a>>,
    referenced: &mut BTreeSet<String>,
    visited_beans: &mut BTreeSet<String>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let type_name = type_node
        .map(|t| type_simple_name(t, &resource_file.source))
        .unwrap_or_default();
    let Some(decl) = types.get(&type_name) else {
        diagnostics.push(Diagnostic::warning(
            "CHARTE_RS_JAXRS_UNRESOLVED_BEAN_PARAM",
            format!(
                "JAX-RS @BeanParam type `{type_name}` is not defined in the workspace; \
                 its parameters were skipped."
            ),
            Some(ADAPTER_ID.to_string()),
            Some(SourceSpan::from_node(
                resource_file.source_file.relative_path.clone(),
                bean_annotation,
                "jaxrs_bean_param",
            )),
        ));
        return;
    };
    // Guard against self-referential bean hierarchies.
    if !visited_beans.insert(type_name) {
        return;
    }
    collect_bean_members(decl, sinks, types, referenced, visited_beans, diagnostics);
}

#[allow(clippy::too_many_arguments)]
fn collect_bean_members<'a>(
    decl: &TypeDecl<'a>,
    sinks: &mut ParamSinks<'a>,
    types: &BTreeMap<String, TypeDecl<'a>>,
    referenced: &mut BTreeSet<String>,
    visited_beans: &mut BTreeSet<String>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let source = &decl.file.source;
    if decl.is_record {
        if let Some(parameters) = decl.node.child_by_field_name("parameters") {
            for component in named_children(parameters) {
                if component.kind() != "formal_parameter" {
                    continue;
                }
                let parts = MemberParts {
                    span_node: component,
                    modifiers: modifiers_of(component),
                    type_node: component.child_by_field_name("type"),
                    name: component
                        .child_by_field_name("name")
                        .map(|name| node_text(source, name).to_string()),
                };
                process_member(
                    decl.file,
                    parts,
                    MemberMode::BeanField,
                    sinks,
                    types,
                    referenced,
                    visited_beans,
                    diagnostics,
                );
            }
        }
        return;
    }

    let Some(body) = decl.node.child_by_field_name("body") else {
        return;
    };
    for member in named_children(body) {
        if member.kind() != "field_declaration" {
            continue;
        }
        // Static members are constants, not bean state.
        if named_children(member)
            .iter()
            .any(|child| child.kind() == "static")
        {
            continue;
        }
        let member_modifiers = modifiers_of(member);
        let member_type = member.child_by_field_name("type");
        for declarator in named_children(member) {
            if declarator.kind() != "variable_declarator" {
                continue;
            }
            let parts = MemberParts {
                span_node: member,
                modifiers: member_modifiers,
                type_node: member_type,
                name: declarator
                    .child_by_field_name("name")
                    .map(|name| node_text(source, name).to_string()),
            };
            process_member(
                decl.file,
                parts,
                MemberMode::BeanField,
                sinks,
                types,
                referenced,
                visited_beans,
                diagnostics,
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Response extraction (Response builder chains and direct entity returns)
// ---------------------------------------------------------------------------

struct BuiltResponse<'a> {
    status: Option<String>,
    entity: Option<Node<'a>>,
    headers: Vec<ResponseHeaderFact>,
    media_override: Option<String>,
}

#[allow(clippy::too_many_arguments)]
fn emit_response_facts<'a>(
    file: &'a ParsedFile,
    class_modifiers: Option<Node<'a>>,
    method: Node<'a>,
    route_id: &str,
    handler: &str,
    types: &BTreeMap<String, TypeDecl<'a>>,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
    referenced: &mut BTreeSet<String>,
) {
    let source = &file.source;
    let rel = file.source_file.relative_path.clone();
    let produces = media_annotation(method.child_by_field_name("modifiers"), "Produces", source)
        .or_else(|| media_annotation(class_modifiers, "Produces", source));
    let return_type = method.child_by_field_name("type");

    let Some(body) = method.child_by_field_name("body") else {
        return;
    };
    let mut returns: Vec<Node> = Vec::new();
    for_each_node_from(body, |node| {
        if node.kind() == "return_statement" {
            returns.push(node);
        }
    });
    returns.sort_by_key(|statement| statement.start_byte());

    let mut seen_statuses: BTreeSet<String> = BTreeSet::new();
    for statement in returns {
        let Some(expression) = named_children(statement).into_iter().next() else {
            continue;
        };

        let built = (expression.kind() == "method_invocation")
            .then(|| parse_response_chain(expression, &rel, source))
            .flatten();

        if let Some(built) = built {
            let Some(status) = built.status else {
                continue;
            };
            if !seen_statuses.insert(status.clone()) {
                continue;
            }
            let (media_type, schema) = match built.entity {
                None => (None, SchemaRefFact::Unknown),
                Some(entity) => (
                    Some(
                        built
                            .media_override
                            .clone()
                            .or_else(|| produces.clone())
                            .unwrap_or_else(|| DEFAULT_JSON.to_string()),
                    ),
                    entity_schema(entity, source, types, referenced),
                ),
            };
            facts.push(ExtractionFact::Response(ResponseFact {
                schema_version: 1,
                id: allocator.next_id("response"),
                adapter_id: ADAPTER_ID.to_string(),
                route_id: route_id.to_string(),
                handler: handler.to_string(),
                status,
                description: String::new(),
                media_type,
                schema,
                headers: built.headers,
                confidence: Confidence::Exact,
                source_span: SourceSpan::from_node(
                    rel.clone(),
                    expression,
                    "jaxrs_response_builder",
                ),
                extraction_reason: "jaxrs_response_builder".to_string(),
            }));
            continue;
        }

        // Direct entity return typed by the declared return type.
        let Some(return_node) = return_type else {
            continue;
        };
        if return_node.kind() == "void_type" {
            continue;
        }
        if !seen_statuses.insert("200".to_string()) {
            continue;
        }
        let default_media = if type_simple_name(return_node, source) == "String" {
            PLAIN_TEXT
        } else {
            DEFAULT_JSON
        };
        facts.push(ExtractionFact::Response(ResponseFact {
            schema_version: 1,
            id: allocator.next_id("response"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            handler: handler.to_string(),
            status: "200".to_string(),
            description: String::new(),
            media_type: Some(
                produces
                    .clone()
                    .unwrap_or_else(|| default_media.to_string()),
            ),
            // An opaque declared return type (`Response`, `Object`) hides the
            // entity; recover it from the returned expression so
            // `return new GenericEntity<List<User>>(users){};` renders as the
            // wrapped element's schema.
            schema: {
                match schema_for_type(return_node, source, types, referenced) {
                    SchemaRefFact::Unknown => entity_schema(expression, source, types, referenced),
                    declared => declared,
                }
            },
            headers: Vec::new(),
            confidence: Confidence::Exact,
            source_span: SourceSpan::from_node(rel.clone(), expression, "jaxrs_entity_return"),
            extraction_reason: "jaxrs_entity_return".to_string(),
        }));
    }
}

fn entity_schema(
    node: Node<'_>,
    source: &str,
    types: &BTreeMap<String, TypeDecl<'_>>,
    referenced: &mut BTreeSet<String>,
) -> SchemaRefFact {
    match node.kind() {
        "object_creation_expression" => node
            .child_by_field_name("type")
            .map(|t| schema_for_type(t, source, types, referenced))
            .unwrap_or(SchemaRefFact::Unknown),
        "string_literal" => primitive_schema("string", None),
        "true" | "false" => primitive_schema("boolean", None),
        kind if kind.contains("integer") => primitive_schema("integer", None),
        kind if kind.contains("floating_point") => primitive_schema("number", None),
        _ => SchemaRefFact::Unknown,
    }
}

fn parse_response_chain<'a>(call: Node<'a>, rel: &str, source: &str) -> Option<BuiltResponse<'a>> {
    let (base, segments) = flatten_chain(call, source)?;
    if base != "Response" || segments.is_empty() {
        return None;
    }

    let mut built = BuiltResponse {
        status: None,
        entity: None,
        headers: Vec::new(),
        media_override: None,
    };

    let (first_name, first_arguments) = &segments[0];
    let first_args = named_children(*first_arguments);
    match first_name.as_str() {
        "ok" => {
            built.status = Some("200".to_string());
            built.entity = first_args.first().copied();
        }
        "created" => {
            // `Response.created(uri)` contributes a Location header, no body.
            built.status = Some("201".to_string());
            built.headers.push(ResponseHeaderFact {
                name: "Location".to_string(),
                value: first_args
                    .first()
                    .and_then(|argument| string_literal_text(*argument, source)),
                source_span: SourceSpan::from_node(
                    rel.to_string(),
                    *first_arguments,
                    "jaxrs_location_header",
                ),
            });
        }
        "noContent" => built.status = Some("204".to_string()),
        "status" => {
            built.status = first_args
                .first()
                .and_then(|argument| status_code(*argument, source));
        }
        other => {
            if let Some((_, code)) = RESPONSE_FACTORIES.iter().find(|(name, _)| *name == other) {
                built.status = Some((*code).to_string());
                built.entity = first_args.first().copied();
            }
        }
    }

    for (name, arguments) in &segments[1..] {
        let args = named_children(*arguments);
        match name.as_str() {
            "entity" => built.entity = args.first().copied(),
            "header" => {
                let Some(header_name) = args
                    .first()
                    .and_then(|argument| string_literal_text(*argument, source))
                else {
                    continue;
                };
                built.headers.push(ResponseHeaderFact {
                    name: header_name,
                    value: args
                        .get(1)
                        .and_then(|argument| string_literal_text(*argument, source)),
                    source_span: SourceSpan::from_node(
                        rel.to_string(),
                        *arguments,
                        "jaxrs_response_header",
                    ),
                });
            }
            "type" => {
                built.media_override = args
                    .first()
                    .and_then(|argument| media_type_value(*argument, source));
            }
            _ => {}
        }
    }

    Some(built)
}

/// Flattens `a.b(args).c(args)` into its base identifier and the
/// left-to-right `(method, argument_list)` segments.
fn flatten_chain<'a>(call: Node<'a>, source: &str) -> Option<(String, Vec<(String, Node<'a>)>)> {
    let mut segments: Vec<(String, Node<'a>)> = Vec::new();
    let mut current = call;
    while current.kind() == "method_invocation" {
        let name = current.child_by_field_name("name")?;
        let arguments = current.child_by_field_name("arguments")?;
        segments.push((node_text(source, name).to_string(), arguments));
        current = current.child_by_field_name("object")?;
    }
    if segments.is_empty() || current.kind() != "identifier" {
        return None;
    }
    let base = node_text(source, current).to_string();
    segments.reverse();
    Some((base, segments))
}

fn status_code(node: Node<'_>, source: &str) -> Option<String> {
    match node.kind() {
        "decimal_integer_literal"
        | "hex_integer_literal"
        | "octal_integer_literal"
        | "binary_integer_literal" => Some(node_text(source, node).to_string()),
        _ => {
            let name = constant_name(node, source);
            RESPONSE_STATUS_CONSTANTS
                .iter()
                .find(|(constant, _)| *constant == name)
                .map(|(_, code)| (*code).to_string())
        }
    }
}
