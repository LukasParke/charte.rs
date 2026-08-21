//! Java Spring MVC adapter.
//!
//! Extracts routes from `@RestController` / `@Controller` + `@ResponseBody`
//! classes whose methods carry `@RequestMapping` or the composed
//! `@GetMapping`/`@PostMapping`/`@PutMapping`/`@PatchMapping`/`@DeleteMapping`
//! annotations, together with parameter annotations (`@PathVariable`,
//! `@RequestParam`, `@RequestBody`, `@RequestHeader`, `@CookieValue`,
//! `@ModelAttribute`, `@RequestPart`), `@ResponseStatus`/`ResponseEntity`
//! response evidence, and Java record/class DTO schemas.

use std::collections::{BTreeMap, BTreeSet};

use tree_sitter::Node;

use crate::{
    adapters::{AdapterContext, FactIdAllocator, FrameworkAdapter},
    diagnostics::Diagnostic,
    facts::{
        Confidence, DescriptionFact, ExtractionFact, MiddlewareFact, ParameterFact,
        ParameterLocation, RequestBodyFact, ResponseFact, RouteConstraintFact, RouteConstraintKind,
        RouteFact, SchemaFact, SchemaFactShape, SchemaPropertyFact, SchemaRefFact, SecurityFact,
        SecuritySchemeFact, SourceSpan, TagFact, node_text,
    },
    parser::ParsedFile,
    workspace::Language,
};

const ADAPTER_ID: &str = "java/spring";
/// Composed mapping annotations with a single fixed HTTP method.
const SIMPLE_MAPPINGS: &[(&str, &str)] = &[
    ("GetMapping", "get"),
    ("PostMapping", "post"),
    ("PutMapping", "put"),
    ("PatchMapping", "patch"),
    ("DeleteMapping", "delete"),
];
/// HTTP methods accepted in `method = RequestMethod.X` attributes.
const KNOWN_METHODS: &[&str] = &[
    "GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS", "TRACE",
];

pub struct SpringAdapter;

impl FrameworkAdapter for SpringAdapter {
    fn id(&self) -> &'static str {
        ADAPTER_ID
    }

    fn language(&self) -> Language {
        Language::Java
    }

    fn framework(&self) -> &'static str {
        "spring"
    }

    fn matches(&self, context: &AdapterContext<'_>) -> bool {
        context
            .parsed_files
            .iter()
            .any(|f| f.source_file.language == Language::Java && uses_spring(&f.source))
    }

    fn extract(
        &self,
        context: &AdapterContext<'_>,
        facts: &mut Vec<ExtractionFact>,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        let java_files: Vec<&ParsedFile> = context
            .parsed_files
            .iter()
            .filter(|f| f.source_file.language == Language::Java && uses_spring(&f.source))
            .collect();

        let mut allocator = FactIdAllocator::new(facts.len());
        let raw_dtos = collect_raw_dtos(&java_files);
        let dto_names: BTreeSet<String> = raw_dtos.keys().cloned().collect();
        let dto_shapes = build_dto_shapes(&raw_dtos, &dto_names);
        let mut referenced: BTreeSet<String> = BTreeSet::new();
        let interceptors = collect_interceptors(&java_files);

        for file in &java_files {
            extract_file(
                file,
                &dto_names,
                &interceptors,
                &mut referenced,
                &mut allocator,
                facts,
                diagnostics,
            );
        }

        emit_referenced_schemas(
            &referenced,
            &dto_names,
            &dto_shapes,
            &raw_dtos,
            &mut allocator,
            facts,
        );
    }
}

fn uses_spring(source: &str) -> bool {
    source.contains("org.springframework")
}

// ---------------------------------------------------------------------------
// Annotation helpers
// ---------------------------------------------------------------------------

struct AnnotationRef<'a> {
    /// The `marker_annotation` or `annotation` node.
    node: Node<'a>,
    /// Simple (last segment) annotation name, e.g. `GetMapping`.
    name: String,
}

fn annotations_in<'a>(modifiers: Node<'a>, source: &str) -> Vec<AnnotationRef<'a>> {
    let mut out = Vec::new();
    let mut cursor = modifiers.walk();
    for child in modifiers.children(&mut cursor) {
        if child.kind() != "marker_annotation" && child.kind() != "annotation" {
            continue;
        }
        let Some(name_node) = child.child_by_field_name("name") else {
            continue;
        };
        let qualified = node_text(source, name_node);
        let name = qualified.rsplit('.').next().unwrap_or(qualified);
        out.push(AnnotationRef {
            node: child,
            name: name.to_string(),
        });
    }
    out
}

fn find_annotation<'a>(annotations: &[AnnotationRef<'a>], name: &str) -> Option<AnnotationRef<'a>> {
    annotations
        .iter()
        .find(|annotation| annotation.name == name)
        .map(|annotation| AnnotationRef {
            node: annotation.node,
            name: annotation.name.clone(),
        })
}

fn has_annotation(annotations: &[AnnotationRef<'_>], name: &str) -> bool {
    annotations.iter().any(|annotation| annotation.name == name)
}

/// Parsed attributes of a mapping annotation: the single positional value (if
/// any) plus every `name = value` pair. Array values are flattened into their
/// elements so `path = {"/a", "/b"}` yields two value nodes.
struct AnnotationAttrs<'a> {
    positional: Option<Node<'a>>,
    pairs: BTreeMap<String, Vec<Node<'a>>>,
}

impl<'a> AnnotationAttrs<'a> {
    /// Named pair, falling back to the positional value (the positional
    /// argument IS the `value` attribute in Java annotations).
    fn first(&self, name: &str) -> Option<Node<'a>> {
        self.named(name).or(self.positional)
    }

    fn all(&self, name: &str) -> Vec<Node<'a>> {
        let named = self.all_named(name);
        if named.is_empty() {
            self.positional.map(|node| vec![node]).unwrap_or_default()
        } else {
            named
        }
    }

    /// Named pair only; never falls back to the positional value. Use for
    /// attributes whose names differ from `value` (`produces`, `required`,
    /// `path`, ...), where a positional fallback would misattribute the
    /// mapping path.
    fn named(&self, name: &str) -> Option<Node<'a>> {
        self.pairs
            .get(name)
            .and_then(|values| values.first())
            .copied()
    }

    fn all_named(&self, name: &str) -> Vec<Node<'a>> {
        self.pairs.get(name).cloned().unwrap_or_default()
    }
}

fn annotation_attrs<'a>(annotation: Node<'a>, source: &str) -> AnnotationAttrs<'a> {
    let mut attrs = AnnotationAttrs {
        positional: None,
        pairs: BTreeMap::new(),
    };
    let Some(args) = annotation.child_by_field_name("arguments") else {
        return attrs;
    };
    let mut cursor = args.walk();
    for child in args.children(&mut cursor) {
        if !child.is_named() {
            continue;
        }
        match child.kind() {
            "element_value_pair" => {
                let (Some(key), Some(value)) = (
                    child.child_by_field_name("key"),
                    child.child_by_field_name("value"),
                ) else {
                    continue;
                };
                let name = node_text(source, key).to_string();
                if value.kind() == "array_initializer" {
                    for element in named_children(value) {
                        attrs.pairs.entry(name.clone()).or_default().push(element);
                    }
                } else {
                    attrs.pairs.entry(name).or_default().push(value);
                }
            }
            "array_initializer" => {
                if attrs.positional.is_none() {
                    attrs.positional = Some(child);
                }
            }
            _ => {
                if attrs.positional.is_none() {
                    attrs.positional = Some(child);
                }
            }
        }
    }
    attrs
}

fn string_content(node: Node<'_>, source: &str) -> Option<String> {
    if node.kind() != "string_literal" {
        return None;
    }
    let mut out = String::new();
    let mut stack = vec![node];
    while let Some(current) = stack.pop() {
        let mut cursor = current.walk();
        for child in current.children(&mut cursor) {
            if child.kind() == "string_fragment" {
                out.push_str(node_text(source, child));
            } else if child.named_child_count() > 0 {
                stack.push(child);
            }
        }
    }
    Some(out)
}

/// Every string literal carried by a value node; array initializers expand to
/// their elements. Non-literal values yield an empty vector.
fn string_values(node: Node<'_>, source: &str) -> Vec<String> {
    match node.kind() {
        "string_literal" => string_content(node, source).into_iter().collect(),
        "array_initializer" => named_children(node)
            .into_iter()
            .filter_map(|element| string_content(element, source))
            .collect(),
        _ => Vec::new(),
    }
}

/// Uppercase constant carried by a value node, e.g. `RequestMethod.GET` or a
/// string literal `"get"`.
fn enum_constant(node: Node<'_>, source: &str) -> Option<String> {
    match node.kind() {
        "field_access" | "scoped_identifier" => {
            let text = node_text(source, node);
            text.rsplit('.').next().map(str::to_string)
        }
        "string_literal" => string_content(node, source).map(|s| s.to_ascii_uppercase()),
        _ => None,
    }
}

fn bool_value(node: Node<'_>, source: &str) -> Option<bool> {
    match node_text(source, node) {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

fn named_children(node: Node<'_>) -> Vec<Node<'_>> {
    let mut out = Vec::new();
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.is_named() {
            out.push(child);
        }
    }
    out
}

/// Pre-order depth-first traversal in document order.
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

// ---------------------------------------------------------------------------
// Diagnostics
// ---------------------------------------------------------------------------

fn dynamic_path_diagnostic(rel: &str, node: Node<'_>) -> Diagnostic {
    Diagnostic::warning(
        "CHARTE_RS_SPRING_DYNAMIC_PATH",
        "Spring mapping path is not a string literal; dynamic mapping strings are not resolved and the path variant was skipped.",
        Some(ADAPTER_ID.to_string()),
        Some(SourceSpan::from_node(rel, node, "spring_dynamic_path")),
    )
}

fn unsupported_param_target_diagnostic(rel: &str, node: Node<'_>, target: &str) -> Diagnostic {
    Diagnostic::warning(
        "CHARTE_RS_SPRING_UNSUPPORTED_PARAM_TARGET",
        format!(
            "@{target} resolves a server-side value with no OpenAPI location; the parameter was skipped."
        ),
        Some(ADAPTER_ID.to_string()),
        Some(SourceSpan::from_node(
            rel,
            node,
            "spring_unsupported_param_target",
        )),
    )
}

// ---------------------------------------------------------------------------
// Response envelopes (@ResponseStatus, ResponseEntity, reactive wrappers)
// ---------------------------------------------------------------------------

/// Common `HttpStatus` constants resolvable to status codes.
const RESPONSE_STATUS_CODES: &[(&str, &str)] = &[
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
    ("BAD_REQUEST", "400"),
    ("UNAUTHORIZED", "401"),
    ("FORBIDDEN", "403"),
    ("NOT_FOUND", "404"),
    ("METHOD_NOT_ALLOWED", "405"),
    ("CONFLICT", "409"),
    ("GONE", "410"),
    ("UNSUPPORTED_MEDIA_TYPE", "415"),
    ("TOO_MANY_REQUESTS", "429"),
    ("INTERNAL_SERVER_ERROR", "500"),
    ("NOT_IMPLEMENTED", "501"),
    ("BAD_GATEWAY", "502"),
    ("SERVICE_UNAVAILABLE", "503"),
];

/// Resolves the status declared by `@ResponseStatus(HttpStatus.X)` on a
/// handler method. Unknown constants yield `None`; the caller falls back to
/// the return-type default.
fn status_from_response_status<'a>(
    annotations: &[AnnotationRef<'a>],
    source: &str,
) -> Option<(String, Node<'a>)> {
    let annotation = find_annotation(annotations, "ResponseStatus")?;
    let attrs = annotation_attrs(annotation.node, source);
    let value = attrs.first("value").or_else(|| attrs.first("code"))?;
    let constant = enum_constant(value, source)?;
    let (_, code) = RESPONSE_STATUS_CODES
        .iter()
        .find(|(name, _)| *name == constant)?;
    Some(((*code).to_string(), annotation.node))
}

/// Unwraps Spring response envelopes for body rendering: `Mono<T>` renders
/// `T`'s schema, `Flux<T>` renders an array of `T`, and `ResponseEntity<T>`
/// renders `T` (so `ResponseEntity<Map<String, Object>>` becomes an open
/// object via the regular Map mapping, with `additionalProperties` unknown
/// when the value type is `Object`). Returns the schema plus deterministic
/// provenance notes describing the unwrap chain (innermost first).
fn response_body_schema(
    type_text: &str,
    dto_names: &BTreeSet<String>,
    referenced: &mut BTreeSet<String>,
) -> (SchemaRefFact, Vec<&'static str>) {
    let (head, args) = split_type(type_text);
    match head.rsplit('.').next().unwrap_or(&head) {
        "Mono" => {
            let (schema, mut notes) = args
                .first()
                .map(|arg| response_body_schema(arg, dto_names, referenced))
                .unwrap_or((SchemaRefFact::Unknown, Vec::new()));
            notes.push("Mono<T> unwrapped to T's schema");
            (schema, notes)
        }
        "Flux" => {
            let (items, mut notes) = args
                .first()
                .map(|arg| response_body_schema(arg, dto_names, referenced))
                .unwrap_or((SchemaRefFact::Unknown, Vec::new()));
            notes.push("Flux<T> rendered as array of T");
            (
                SchemaRefFact::Inline {
                    schema: SchemaFactShape::Array {
                        items: Box::new(items),
                    },
                },
                notes,
            )
        }
        "ResponseEntity" => {
            let Some(inner) = args.first() else {
                return (SchemaRefFact::Unknown, Vec::new());
            };
            if inner.rsplit('.').next().unwrap_or(inner) == "Void" {
                return (SchemaRefFact::Unknown, Vec::new());
            }
            let (schema, mut notes) = response_body_schema(inner, dto_names, referenced);
            notes.push("ResponseEntity envelope unwrapped");
            (schema, notes)
        }
        _ => (
            java_type_schema(type_text, dto_names, referenced),
            Vec::new(),
        ),
    }
}

// ---------------------------------------------------------------------------
// Java type -> schema mapping
// ---------------------------------------------------------------------------

/// Splits `List<OrderResponse>` into `("List", ["OrderResponse"])` and
/// `Map<String, Foo>` into `("Map", ["String", "Foo"])`.
fn split_type(text: &str) -> (String, Vec<String>) {
    let trimmed = text.trim();
    let Some(arrow) = trimmed.find('<') else {
        return (trimmed.to_string(), Vec::new());
    };
    if !trimmed.ends_with('>') {
        return (trimmed.to_string(), Vec::new());
    }
    let head = trimmed[..arrow].trim().to_string();
    let inner = &trimmed[arrow + 1..trimmed.len() - 1];
    let mut args = Vec::new();
    let mut depth = 0usize;
    let mut current = String::new();
    for ch in inner.chars() {
        match ch {
            '<' => {
                depth += 1;
                current.push(ch);
            }
            '>' => {
                depth = depth.saturating_sub(1);
                current.push(ch);
            }
            ',' if depth == 0 => {
                args.push(current.trim().to_string());
                current.clear();
            }
            _ => current.push(ch),
        }
    }
    if !current.trim().is_empty() {
        args.push(current.trim().to_string());
    }
    (head, args)
}

fn primitive_schema(name: &str) -> Option<SchemaFactShape> {
    let shape = match name {
        "String" | "CharSequence" | "char" | "Character" => SchemaFactShape::Primitive {
            name: "string".to_string(),
            format: None,
        },
        "int" | "Integer" | "short" | "Short" | "byte" | "Byte" => SchemaFactShape::Primitive {
            name: "integer".to_string(),
            format: Some("int32".to_string()),
        },
        "long" | "Long" => SchemaFactShape::Primitive {
            name: "integer".to_string(),
            format: Some("int64".to_string()),
        },
        "float" | "Float" => SchemaFactShape::Primitive {
            name: "number".to_string(),
            format: Some("float".to_string()),
        },
        "double" | "Double" => SchemaFactShape::Primitive {
            name: "number".to_string(),
            format: Some("double".to_string()),
        },
        "BigDecimal" => SchemaFactShape::Primitive {
            name: "number".to_string(),
            format: None,
        },
        "boolean" | "Boolean" => SchemaFactShape::Primitive {
            name: "boolean".to_string(),
            format: None,
        },
        "UUID" => SchemaFactShape::Primitive {
            name: "string".to_string(),
            format: Some("uuid".to_string()),
        },
        "LocalDate" => SchemaFactShape::Primitive {
            name: "string".to_string(),
            format: Some("date".to_string()),
        },
        "Instant" | "OffsetDateTime" | "ZonedDateTime" | "LocalDateTime" | "Date" => {
            SchemaFactShape::Primitive {
                name: "string".to_string(),
                format: Some("date-time".to_string()),
            }
        }
        "MultipartFile" => SchemaFactShape::Primitive {
            name: "string".to_string(),
            format: Some("binary".to_string()),
        },
        _ => return None,
    };
    Some(shape)
}

fn java_type_schema(
    type_text: &str,
    dto_names: &BTreeSet<String>,
    referenced: &mut BTreeSet<String>,
) -> SchemaRefFact {
    let (head, args) = split_type(type_text);
    let simple = head.rsplit('.').next().unwrap_or(&head);
    match simple {
        "List" | "Set" | "Collection" | "Iterable" | "ArrayList" | "HashSet" | "LinkedHashSet"
        | "LinkedList" | "TreeSet" | "Deque" | "Queue" | "Stack" => {
            let items = args
                .first()
                .map(|arg| java_type_schema(arg, dto_names, referenced))
                .unwrap_or(SchemaRefFact::Unknown);
            return SchemaRefFact::Inline {
                schema: SchemaFactShape::Array {
                    items: Box::new(items),
                },
            };
        }
        "Map" | "HashMap" | "TreeMap" | "LinkedHashMap" | "ConcurrentMap" => {
            let value = args
                .get(1)
                .map(|arg| java_type_schema(arg, dto_names, referenced))
                .unwrap_or(SchemaRefFact::Unknown);
            return SchemaRefFact::Inline {
                schema: SchemaFactShape::Map {
                    additional_properties: Box::new(value),
                },
            };
        }
        "Optional" => {
            let inner = args
                .first()
                .map(|arg| java_type_schema(arg, dto_names, referenced))
                .unwrap_or(SchemaRefFact::Unknown);
            return SchemaRefFact::Inline {
                schema: SchemaFactShape::Nullable {
                    schema: Box::new(inner),
                },
            };
        }
        _ => {}
    }
    if let Some(shape) = primitive_schema(simple) {
        return SchemaRefFact::Inline { schema: shape };
    }
    if dto_names.contains(simple) {
        referenced.insert(simple.to_string());
        return SchemaRefFact::Ref {
            name: simple.to_string(),
        };
    }
    SchemaRefFact::Unknown
}

/// Simple names mentioned by a type text, used for schema reachability.
fn type_tokens(type_text: &str) -> Vec<String> {
    type_text
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|token| !token.is_empty())
        .map(str::to_string)
        .collect()
}

/// Wraps an inline parameter schema in `Constrained` (even with no entries).
/// Besides carrying validation evidence, a constrained schema wins the IR
/// parameter merge over the plain string schema the IR derives from the raw
/// `{token}` path template, so an annotated `@PathVariable long id` keeps its
/// `integer` type.
fn constrained_parameter_schema(
    shape: SchemaFactShape,
    constraints: BTreeMap<String, String>,
) -> SchemaRefFact {
    SchemaRefFact::Inline {
        schema: SchemaFactShape::Constrained {
            schema: Box::new(shape),
            constraints,
        },
    }
}

fn parameter_schema(
    type_text: &str,
    constraints: BTreeMap<String, String>,
    dto_names: &BTreeSet<String>,
    referenced: &mut BTreeSet<String>,
) -> SchemaRefFact {
    match java_type_schema(type_text, dto_names, referenced) {
        SchemaRefFact::Inline { schema } => constrained_parameter_schema(schema, constraints),
        other => other,
    }
}

// ---------------------------------------------------------------------------
// Validation annotation constraints
// ---------------------------------------------------------------------------

fn literal_text(node: Node<'_>, source: &str) -> Option<String> {
    match node.kind() {
        "string_literal" => string_content(node, source),
        _ => {
            let text = node_text(source, node);
            text.parse::<i64>().is_ok().then(|| text.to_string())
        }
    }
}

/// Maps jakarta/javax validation annotations visible on a parameter or record
/// component to OpenAPI constraint entries.
fn constraints_from_annotations(
    annotations: &[AnnotationRef<'_>],
    source: &str,
) -> BTreeMap<String, String> {
    let mut constraints = BTreeMap::new();
    for annotation in annotations {
        let attrs = annotation_attrs(annotation.node, source);
        match annotation.name.as_str() {
            "Min" => {
                if let Some(value) = attrs.positional.and_then(|node| literal_text(node, source)) {
                    constraints.insert("min".to_string(), value);
                }
            }
            "Max" => {
                if let Some(value) = attrs.positional.and_then(|node| literal_text(node, source)) {
                    constraints.insert("max".to_string(), value);
                }
            }
            "Size" => {
                if let Some(value) = attrs
                    .first("min")
                    .and_then(|node| literal_text(node, source))
                {
                    constraints.insert("minLength".to_string(), value);
                }
                if let Some(value) = attrs
                    .first("max")
                    .and_then(|node| literal_text(node, source))
                {
                    constraints.insert("maxLength".to_string(), value);
                }
            }
            "Pattern" => {
                if let Some(value) = attrs
                    .first("regexp")
                    .or(attrs.positional)
                    .and_then(|node| string_content(node, source))
                {
                    constraints.insert("pattern".to_string(), value);
                }
            }
            "NotBlank" => {
                constraints.insert("minLength".to_string(), "1".to_string());
            }
            "Email" => {
                constraints.insert("format".to_string(), "email".to_string());
            }
            _ => {}
        }
    }
    constraints
}

// ---------------------------------------------------------------------------
// DTO collection (records and classes)
// ---------------------------------------------------------------------------

struct RawComponent {
    name: String,
    type_text: String,
    constraints: BTreeMap<String, String>,
}

struct RawDto<'a> {
    is_record: bool,
    node: Node<'a>,
    components: Vec<RawComponent>,
    type_texts: Vec<String>,
}

fn modifiers_of(declaration: Node<'_>) -> Option<Node<'_>> {
    declaration
        .children(&mut declaration.walk())
        .find(|child| child.kind() == "modifiers")
}

fn is_static_field(modifiers: Option<Node<'_>>, source: &str) -> bool {
    modifiers.is_some_and(|modifiers| {
        let mut cursor = modifiers.walk();
        modifiers
            .children(&mut cursor)
            .any(|token| !token.is_named() && node_text(source, token) == "static")
    })
}

fn collect_raw_dtos<'a>(files: &[&'a ParsedFile]) -> BTreeMap<String, RawDto<'a>> {
    let mut dtos: BTreeMap<String, RawDto<'a>> = BTreeMap::new();
    for file in files {
        let source = &file.source;
        let mut found: Vec<Node<'a>> = Vec::new();
        for_each_node_from(file.tree.root_node(), |node| {
            if node.kind() == "record_declaration" || node.kind() == "class_declaration" {
                found.push(node);
            }
        });
        for node in found {
            let Some(name_node) = node.child_by_field_name("name") else {
                continue;
            };
            let name = node_text(source, name_node).to_string();
            let mut components: Vec<RawComponent> = Vec::new();
            let mut type_texts: Vec<String> = Vec::new();
            if node.kind() == "record_declaration" {
                if let Some(parameters) = node.child_by_field_name("parameters") {
                    let mut cursor = parameters.walk();
                    for child in parameters.children(&mut cursor) {
                        if child.kind() != "formal_parameter" {
                            continue;
                        }
                        let (Some(type_node), Some(component_name)) = (
                            child.child_by_field_name("type"),
                            child.child_by_field_name("name"),
                        ) else {
                            continue;
                        };
                        let annotations = modifiers_of(child)
                            .map(|modifiers| annotations_in(modifiers, source))
                            .unwrap_or_default();
                        let type_text = node_text(source, type_node).to_string();
                        type_texts.push(type_text.clone());
                        components.push(RawComponent {
                            name: node_text(source, component_name).to_string(),
                            constraints: constraints_from_annotations(&annotations, source),
                            type_text,
                        });
                    }
                }
            } else if let Some(body) = node.child_by_field_name("body") {
                let mut cursor = body.walk();
                for child in body.children(&mut cursor) {
                    if child.kind() != "field_declaration" {
                        continue;
                    }
                    let modifiers = modifiers_of(child);
                    if is_static_field(modifiers, source) {
                        continue;
                    }
                    let Some(type_node) = child.child_by_field_name("type") else {
                        continue;
                    };
                    let annotations = modifiers
                        .map(|modifiers| annotations_in(modifiers, source))
                        .unwrap_or_default();
                    let mut field_cursor = child.walk();
                    for declarator in child.children(&mut field_cursor) {
                        if declarator.kind() != "variable_declarator" {
                            continue;
                        }
                        let Some(field_name) = declarator.child_by_field_name("name") else {
                            continue;
                        };
                        let type_text = node_text(source, type_node).to_string();
                        type_texts.push(type_text.clone());
                        components.push(RawComponent {
                            name: node_text(source, field_name).to_string(),
                            constraints: constraints_from_annotations(&annotations, source),
                            type_text,
                        });
                    }
                }
            }
            dtos.insert(
                name,
                RawDto {
                    is_record: node.kind() == "record_declaration",
                    node,
                    components,
                    type_texts,
                },
            );
        }
    }
    dtos
}

fn build_dto_shapes(
    raw_dtos: &BTreeMap<String, RawDto<'_>>,
    dto_names: &BTreeSet<String>,
) -> BTreeMap<String, SchemaFactShape> {
    let mut shapes = BTreeMap::new();
    for (name, dto) in raw_dtos {
        let mut scratch = BTreeSet::new();
        let mut properties = BTreeMap::new();
        let mut required = Vec::new();
        for component in &dto.components {
            let schema = java_type_schema(&component.type_text, dto_names, &mut scratch);
            let schema = if component.constraints.is_empty() {
                schema
            } else if let SchemaRefFact::Inline { schema } = schema {
                SchemaRefFact::Inline {
                    schema: SchemaFactShape::Constrained {
                        schema: Box::new(schema),
                        constraints: component.constraints.clone(),
                    },
                }
            } else {
                schema
            };
            properties.insert(
                component.name.clone(),
                SchemaPropertyFact {
                    schema,
                    required: true,
                    source_span: SourceSpan::from_node(
                        String::new(),
                        dto.node,
                        "spring_dto_component",
                    ),
                },
            );
            required.push(component.name.clone());
        }
        let shape = if dto.is_record {
            SchemaFactShape::Object {
                properties,
                required,
            }
        } else {
            // Plain classes may hold partially initialized state; keep the
            // properties but do not claim every field is required.
            SchemaFactShape::Object {
                properties,
                required: Vec::new(),
            }
        };
        shapes.insert(name.clone(), shape);
    }
    shapes
}

fn emit_referenced_schemas(
    referenced: &BTreeSet<String>,
    dto_names: &BTreeSet<String>,
    dto_shapes: &BTreeMap<String, SchemaFactShape>,
    raw_dtos: &BTreeMap<String, RawDto<'_>>,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
) {
    // Transitive closure over DTO-to-DTO references.
    let mut emit: BTreeSet<String> = referenced
        .iter()
        .filter(|name| dto_names.contains(*name))
        .cloned()
        .collect();
    loop {
        let mut discovered: Vec<String> = Vec::new();
        for name in &emit {
            let Some(dto) = raw_dtos.get(name) else {
                continue;
            };
            for type_text in &dto.type_texts {
                for token in type_tokens(type_text) {
                    if dto_names.contains(&token) && !emit.contains(&token) {
                        discovered.push(token);
                    }
                }
            }
        }
        if discovered.is_empty() {
            break;
        }
        emit.extend(discovered);
    }

    for name in &emit {
        let (Some(dto), Some(shape)) = (raw_dtos.get(name), dto_shapes.get(name)) else {
            continue;
        };
        facts.push(ExtractionFact::Schema(SchemaFact {
            schema_version: 1,
            id: allocator.next_id("schema"),
            adapter_id: ADAPTER_ID.to_string(),
            name: name.clone(),
            schema: shape.clone(),
            confidence: Confidence::Exact,
            source_span: SourceSpan::from_node(
                String::new(),
                dto.node,
                if dto.is_record {
                    "spring_record_dto"
                } else {
                    "spring_class_dto"
                },
            ),
            extraction_reason: if dto.is_record {
                "spring_record_dto".to_string()
            } else {
                "spring_class_dto".to_string()
            },
        }));
    }
}

// ---------------------------------------------------------------------------
// Springdoc tags + Spring security annotations
// ---------------------------------------------------------------------------

/// A collected Spring security annotation (`@PreAuthorize`, `@Secured`,
/// `@RolesAllowed`) reduced to its literal value expression.
struct SecurityHint<'a> {
    /// Provenance reason, e.g. `spring_pre_authorize`.
    reason: &'static str,
    /// The annotation value; role arrays are joined with `,`.
    value: String,
    node: Node<'a>,
}

const SECURITY_HINT_ANNOTATIONS: &[(&str, &str)] = &[
    ("PreAuthorize", "spring_pre_authorize"),
    ("Secured", "spring_secured"),
    ("RolesAllowed", "spring_roles_allowed"),
];

/// Collects security annotation values in declaration order. Only string
/// literals count; non-literal expressions yield no hint (nothing is invented
/// for values the adapter cannot read).
fn security_hints<'a>(annotations: &[AnnotationRef<'a>], source: &str) -> Vec<SecurityHint<'a>> {
    let mut hints = Vec::new();
    for annotation in annotations {
        let Some((_, reason)) = SECURITY_HINT_ANNOTATIONS
            .iter()
            .find(|(name, _)| *name == annotation.name)
        else {
            continue;
        };
        let attrs = annotation_attrs(annotation.node, source);
        let mut values = Vec::new();
        for value_node in attrs.all("value") {
            // Role arrays (`@Secured({"A", "B"})`) parse as an
            // `element_value_array_initializer`, not a plain array.
            let elements: Vec<Node<'_>> = if value_node.kind() == "array_initializer"
                || value_node.kind() == "element_value_array_initializer"
            {
                named_children(value_node)
            } else {
                vec![value_node]
            };
            for element in elements {
                if let Some(value) = string_content(element, source) {
                    values.push(value);
                }
            }
        }
        if values.is_empty() {
            continue;
        }
        hints.push(SecurityHint {
            reason,
            value: values.join(","),
            node: annotation.node,
        });
    }
    hints
}

/// Name-heuristic gate for bearer promotion: an annotation value mentioning
/// admin/auth/role content reads as authentication evidence. Documented as a
/// heuristic; the route constraint itself is always emitted regardless.
fn is_auth_hinted(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    lower.contains("admin") || lower.contains("auth") || lower.contains("role")
}

/// Simple (last segment) name of an annotation node's identifier.
fn annotation_simple_name(annotation: Node<'_>, source: &str) -> Option<String> {
    let name_node = annotation.child_by_field_name("name")?;
    let qualified = node_text(source, name_node);
    Some(
        qualified
            .rsplit('.')
            .next()
            .unwrap_or(qualified)
            .to_string(),
    )
}

/// springdoc `@Tag(name = ...)` names declared on a controller class,
/// including the repeatable container form `@Tags({@Tag(...), @Tag(...)})`
/// whose array elements each expand to their own tag.
fn class_tags<'a>(annotations: &[AnnotationRef<'a>], source: &str) -> Vec<(String, Node<'a>)> {
    let mut tags = Vec::new();
    for annotation in annotations {
        match annotation.name.as_str() {
            "Tag" => {
                let attrs = annotation_attrs(annotation.node, source);
                if let Some(name) = attrs
                    .first("name")
                    .and_then(|node| string_content(node, source))
                    .filter(|name| !name.is_empty())
                {
                    tags.push((name, annotation.node));
                }
            }
            "Tags" => {
                let attrs = annotation_attrs(annotation.node, source);
                for element in attrs.all("value") {
                    let elements: Vec<Node<'_>> = if element.kind() == "array_initializer"
                        || element.kind() == "element_value_array_initializer"
                    {
                        named_children(element)
                    } else {
                        vec![element]
                    };
                    for nested in elements {
                        if nested.kind() == "annotation"
                            && annotation_simple_name(nested, source).as_deref() == Some("Tag")
                        {
                            let nested_attrs = annotation_attrs(nested, source);
                            if let Some(name) = nested_attrs
                                .first("name")
                                .and_then(|node| string_content(node, source))
                                .filter(|name| !name.is_empty())
                            {
                                tags.push((name, nested));
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    tags
}

// ---------------------------------------------------------------------------
// WebMvcConfigurer interceptor registrations
// ---------------------------------------------------------------------------

/// An interceptor registered via `registry.addInterceptor(new X())` inside a
/// `WebMvcConfigurer.addInterceptors` implementation.
struct InterceptorConfig {
    /// Simple name of the interceptor class, e.g. `AuditInterceptor`.
    middleware: String,
    /// Simple name of the configuring class (`router` provenance).
    router: String,
    /// Literal `addPathPatterns` patterns; empty means every route.
    patterns: Vec<String>,
    /// Literal `excludePathPatterns` patterns.
    excluded: Vec<String>,
    span: SourceSpan,
}

fn collect_interceptors(files: &[&ParsedFile]) -> Vec<InterceptorConfig> {
    let mut interceptors = Vec::new();
    for file in files {
        let source = &file.source;
        let rel = file.source_file.relative_path.clone();
        let mut classes: Vec<Node<'_>> = Vec::new();
        for_each_node_from(file.tree.root_node(), |node| {
            if node.kind() == "class_declaration" {
                classes.push(node);
            }
        });
        for class in classes {
            // The implements clause parses as a `super_interfaces` node and
            // is not exposed as a named field; scan direct children for it.
            let mut implements_configurer = false;
            let mut cursor = class.walk();
            for child in class.children(&mut cursor) {
                if child.kind() != "super_interfaces" && child.kind() != "interfaces" {
                    continue;
                }
                for_each_node_from(child, |node| {
                    if node.kind() == "type_identifier"
                        && matches!(
                            node_text(source, node).rsplit('.').next(),
                            Some("WebMvcConfigurer")
                        )
                    {
                        implements_configurer = true;
                    }
                });
            }
            if !implements_configurer {
                continue;
            }
            let Some(router_node) = class.child_by_field_name("name") else {
                continue;
            };
            let router = node_text(source, router_node).to_string();
            let Some(class_body) = class.child_by_field_name("body") else {
                continue;
            };

            let mut add_methods: Vec<Node<'_>> = Vec::new();
            for_each_node_from(class_body, |node| {
                if node.kind() == "method_declaration"
                    && node
                        .child_by_field_name("name")
                        .is_some_and(|n| node_text(source, n) == "addInterceptors")
                {
                    add_methods.push(node);
                }
            });

            for add_method in add_methods {
                let Some(method_body) = add_method.child_by_field_name("body") else {
                    continue;
                };
                let mut registrations: Vec<Node<'_>> = Vec::new();
                for_each_node_from(method_body, |node| {
                    if node.kind() == "method_invocation"
                        && node
                            .child_by_field_name("name")
                            .is_some_and(|n| node_text(source, n) == "addInterceptor")
                    {
                        registrations.push(node);
                    }
                });
                for registration in registrations {
                    // Only direct `new X()` interceptors are supported; bean
                    // or factory-method registrations carry no readable class.
                    let Some(args) = registration.child_by_field_name("arguments") else {
                        continue;
                    };
                    let Some(first) = named_children(args).first().copied() else {
                        continue;
                    };
                    if first.kind() != "object_creation_expression" {
                        continue;
                    }
                    let Some(type_node) = first.child_by_field_name("type") else {
                        continue;
                    };
                    let type_text = node_text(source, type_node);
                    let middleware = type_text
                        .split(['.', '<'])
                        .next()
                        .unwrap_or(type_text)
                        .to_string();

                    let mut patterns = Vec::new();
                    let mut excluded = Vec::new();
                    let mut pattern_calls: Vec<(Node<'_>, bool)> = Vec::new();
                    for_each_node_from(method_body, |node| {
                        if node.kind() != "method_invocation" {
                            return;
                        }
                        let Some(name_node) = node.child_by_field_name("name") else {
                            return;
                        };
                        let include = match node_text(source, name_node) {
                            "addPathPatterns" => true,
                            "excludePathPatterns" => false,
                            _ => return,
                        };
                        if let Some(receiver) = node.child_by_field_name("object")
                            && receiver_chain_contains(Some(receiver), registration)
                        {
                            pattern_calls.push((node, include));
                        }
                    });
                    for (call, include) in pattern_calls {
                        let target_list = if include {
                            &mut patterns
                        } else {
                            &mut excluded
                        };
                        if let Some(call_args) = call.child_by_field_name("arguments") {
                            for arg in named_children(call_args) {
                                if let Some(pattern) = string_content(arg, source) {
                                    target_list.push(pattern);
                                }
                            }
                        }
                    }

                    interceptors.push(InterceptorConfig {
                        middleware,
                        router: router.clone(),
                        patterns,
                        excluded,
                        span: SourceSpan::from_node(
                            rel.clone(),
                            registration,
                            "spring_add_interceptor",
                        ),
                    });
                }
            }
        }
    }
    interceptors
}

/// Follows a method-invocation receiver chain looking for the target
/// registration, so chained `.order(1).addPathPatterns(...)` calls still
/// attach to their `addInterceptor` origin.
fn receiver_chain_contains(mut receiver: Option<Node<'_>>, target: Node<'_>) -> bool {
    while let Some(node) = receiver {
        if node.byte_range() == target.byte_range() {
            return true;
        }
        receiver = node.child_by_field_name("object");
    }
    false
}

/// Interceptors applicable to a route path, in registration order. Pattern
/// matching is exact literal equality only: wildcards such as `/admin/**`
/// never expand and match nothing but a verbatim-equal path. An interceptor
/// registered without any `addPathPatterns` applies to every route.
fn matching_interceptors<'a>(
    interceptors: &'a [InterceptorConfig],
    path: &'a str,
) -> impl Iterator<Item = &'a InterceptorConfig> + 'a {
    interceptors.iter().filter(move |interceptor| {
        (interceptor.patterns.is_empty() || interceptor.patterns.iter().any(|p| p == path))
            && !interceptor.excluded.iter().any(|p| p == path)
    })
}

// ---------------------------------------------------------------------------
// Controller + route extraction
// ---------------------------------------------------------------------------

struct ControllerInfo<'a> {
    class_node: Node<'a>,
    class_name: String,
    base_path: String,
    produces: Option<String>,
    consumes: Option<String>,
    /// springdoc `@Tag`/`@Tags` names declared on the controller class,
    /// applied to every route the controller exposes.
    tags: Vec<(String, Node<'a>)>,
    /// Spring security annotations (`@PreAuthorize`, `@Secured`,
    /// `@RolesAllowed`) declared on the controller class; inherited by every
    /// handler method.
    security: Vec<SecurityHint<'a>>,
}

struct MethodMapping<'a> {
    methods: Vec<String>,
    path_nodes: Vec<(String, Node<'a>)>,
    produces: Option<String>,
    consumes: Option<String>,
}

fn media_from_attrs(attrs: &AnnotationAttrs<'_>, source: &str, key: &str) -> Option<String> {
    attrs
        .all_named(key)
        .iter()
        .filter_map(|value_node| string_content(*value_node, source))
        .next()
}

/// Collects the literal path values of a mapping attribute. Non-literal values
/// produce `CHARTE_RS_SPRING_DYNAMIC_PATH` diagnostics and are skipped.
fn path_values_from<'a>(
    attrs: &AnnotationAttrs<'a>,
    source: &str,
    rel: &str,
    diagnostics: &mut Vec<Diagnostic>,
) -> Vec<(String, Node<'a>)> {
    let mut values: Vec<(String, Node<'a>)> = Vec::new();
    let mut nodes: Vec<Node<'a>> = Vec::new();
    for key in ["path", "value"] {
        nodes.extend(attrs.all_named(key));
    }
    if nodes.is_empty() {
        // The positional argument IS the `value` attribute.
        if let Some(positional) = attrs.positional {
            nodes.push(positional);
        }
    }
    for value_node in nodes {
        let strings = string_values(value_node, source);
        if strings.is_empty() {
            diagnostics.push(dynamic_path_diagnostic(rel, value_node));
        } else {
            for value in strings {
                values.push((value, value_node));
            }
        }
    }
    // No path/value attribute: the mapping contributes no path segment; the
    // caller falls back to an empty relative path.
    values
}

/// Finds `@RestController` or `@Controller` + `@ResponseBody` classes and
/// resolves their class-level `@RequestMapping` base path and media types.
fn find_controllers<'a>(file: &'a ParsedFile) -> (Vec<ControllerInfo<'a>>, Vec<Diagnostic>) {
    let source = &file.source;
    let rel = file.source_file.relative_path.clone();
    let mut controllers = Vec::new();
    let mut diagnostics = Vec::new();

    let mut classes: Vec<Node<'a>> = Vec::new();
    for_each_node_from(file.tree.root_node(), |node| {
        if node.kind() == "class_declaration" {
            classes.push(node);
        }
    });

    for class in classes {
        let Some(modifiers) = modifiers_of(class) else {
            continue;
        };
        let annotations = annotations_in(modifiers, source);
        let is_rest = has_annotation(&annotations, "RestController");
        let is_controller = has_annotation(&annotations, "Controller")
            && has_annotation(&annotations, "ResponseBody");
        if !is_rest && !is_controller {
            continue;
        }
        let Some(name_node) = class.child_by_field_name("name") else {
            continue;
        };

        let mut base_path = String::new();
        let mut produces = None;
        let mut consumes = None;
        let mut skip = false;
        if let Some(mapping) = find_annotation(&annotations, "RequestMapping") {
            let attrs = annotation_attrs(mapping.node, source);
            let mut nodes: Vec<Node<'a>> = Vec::new();
            for key in ["path", "value"] {
                nodes.extend(attrs.all_named(key));
            }
            if nodes.is_empty() {
                // The positional argument IS the `value` attribute.
                if let Some(positional) = attrs.positional {
                    nodes.push(positional);
                }
            }
            let mut paths = Vec::new();
            for value_node in nodes {
                let strings = string_values(value_node, source);
                if strings.is_empty() {
                    diagnostics.push(dynamic_path_diagnostic(&rel, value_node));
                    skip = true;
                } else {
                    paths.extend(strings);
                }
            }
            if let Some(first) = paths.first() {
                base_path = first.clone();
            }
            produces = media_from_attrs(&attrs, source, "produces");
            consumes = media_from_attrs(&attrs, source, "consumes");
        }
        if skip {
            continue;
        }

        controllers.push(ControllerInfo {
            class_node: class,
            class_name: node_text(source, name_node).to_string(),
            base_path,
            produces,
            consumes,
            tags: class_tags(&annotations, source),
            security: security_hints(&annotations, source),
        });
    }
    (controllers, diagnostics)
}

/// Resolves the HTTP methods and path values a method-level mapping declares.
/// Returns `None` when the method carries no supported mapping. Unsupported
/// patterns emit diagnostics:
/// - unknown `*Mapping` composed annotations (meta-annotation resolution is
///   not supported),
/// - non-literal path values,
/// - `@RequestMapping` without a resolvable `RequestMethod` constant.
fn resolve_method_mapping<'a>(
    file: &'a ParsedFile,
    annotations: &[AnnotationRef<'a>],
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<MethodMapping<'a>> {
    let source = &file.source;
    let rel = file.source_file.relative_path.clone();
    let mut mapping: Option<MethodMapping<'a>> = None;

    for annotation in annotations {
        if let Some((_, method)) = SIMPLE_MAPPINGS
            .iter()
            .find(|(name, _)| *name == annotation.name)
        {
            let attrs = annotation_attrs(annotation.node, source);
            let path_nodes = path_values_from(&attrs, source, &rel, diagnostics);
            mapping = Some(MethodMapping {
                methods: vec![method.to_string()],
                path_nodes,
                produces: media_from_attrs(&attrs, source, "produces"),
                consumes: media_from_attrs(&attrs, source, "consumes"),
            });
            continue;
        }
        if annotation.name == "RequestMapping" {
            let attrs = annotation_attrs(annotation.node, source);
            let mut methods = Vec::new();
            for value_node in attrs.all("method") {
                match enum_constant(value_node, source)
                    .filter(|name| KNOWN_METHODS.contains(&name.as_str()))
                {
                    Some(method) => methods.push(method),
                    None => diagnostics.push(Diagnostic::warning(
                        "CHARTE_RS_SPRING_DYNAMIC_PATH",
                        "Spring @RequestMapping method attribute is not a resolvable RequestMethod constant; the method variant was skipped.",
                        Some(ADAPTER_ID.to_string()),
                        Some(SourceSpan::from_node(
                            rel.clone(),
                            value_node,
                            "spring_dynamic_method",
                        )),
                    )),
                }
            }
            if methods.is_empty() {
                diagnostics.push(Diagnostic::warning(
                    "CHARTE_RS_SPRING_REQUEST_MAPPING_METHOD_MISSING",
                    "Spring @RequestMapping declares no resolvable HTTP method; the route was skipped.",
                    Some(ADAPTER_ID.to_string()),
                    Some(SourceSpan::from_node(
                        rel.clone(),
                        annotation.node,
                        "spring_mapping_method_missing",
                    )),
                ));
                return None;
            }
            let path_nodes = path_values_from(&attrs, source, &rel, diagnostics);
            mapping = Some(MethodMapping {
                methods,
                path_nodes,
                produces: media_from_attrs(&attrs, source, "produces"),
                consumes: media_from_attrs(&attrs, source, "consumes"),
            });
            continue;
        }
        if annotation.name.ends_with("Mapping") {
            diagnostics.push(Diagnostic::warning(
                "CHARTE_RS_SPRING_CUSTOM_COMPOSED_ANNOTATION",
                format!(
                    "@{} looks like a custom composed route mapping; meta-annotation resolution is not supported and the route was skipped.",
                    annotation.name
                ),
                Some(ADAPTER_ID.to_string()),
                Some(SourceSpan::from_node(
                    rel.clone(),
                    annotation.node,
                    "spring_custom_composed_annotation",
                )),
            ));
        }
    }

    mapping
}

fn join_paths(base: &str, path: &str) -> String {
    let base = base.trim_end_matches('/');
    let joined = if path.starts_with('/') || path.is_empty() {
        format!("{base}{path}")
    } else {
        format!("{base}/{path}")
    };
    if joined.is_empty() {
        "/".to_string()
    } else {
        joined
    }
}

fn extract_file(
    file: &ParsedFile,
    dto_names: &BTreeSet<String>,
    interceptors: &[InterceptorConfig],
    referenced: &mut BTreeSet<String>,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let (controllers, controller_diagnostics) = find_controllers(file);
    diagnostics.extend(controller_diagnostics);

    for controller in controllers {
        let source = &file.source;
        let Some(class_body) = controller.class_node.child_by_field_name("body") else {
            continue;
        };
        // Collect each handler together with any doc comment run attached
        // directly above it; any other member clears the pending run so
        // stray comments never leak onto later methods.
        let mut methods: Vec<(Node<'_>, Option<(Node<'_>, String)>)> = Vec::new();
        let mut pending_comments: Vec<Node<'_>> = Vec::new();
        let mut cursor = class_body.walk();
        for child in class_body.children(&mut cursor) {
            match child.kind() {
                "line_comment" | "block_comment" => pending_comments.push(child),
                "method_declaration" => {
                    let doc = doc_comment_text(&pending_comments, source)
                        .map(|text| (pending_comments[0], text));
                    methods.push((child, doc));
                    pending_comments.clear();
                }
                _ => pending_comments.clear(),
            }
        }
        methods.sort_by_key(|(method, _)| method.start_byte());
        for (method, doc) in methods {
            let Some(modifiers) = modifiers_of(method) else {
                continue;
            };
            let annotations = annotations_in(modifiers, source);
            let Some(mapping) = resolve_method_mapping(file, &annotations, diagnostics) else {
                continue;
            };
            extract_method(
                file,
                &controller,
                method,
                &annotations,
                &mapping,
                dto_names,
                interceptors,
                referenced,
                doc.as_ref(),
                allocator,
                facts,
                diagnostics,
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Per-method sub-fact extraction (parameters, body, response)
// ---------------------------------------------------------------------------

struct PartEvidence {
    name: String,
    schema: SchemaRefFact,
}

#[allow(clippy::too_many_arguments)]
fn extract_method(
    file: &ParsedFile,
    controller: &ControllerInfo<'_>,
    method: Node<'_>,
    annotations: &[AnnotationRef<'_>],
    mapping: &MethodMapping<'_>,
    dto_names: &BTreeSet<String>,
    interceptors: &[InterceptorConfig],
    referenced: &mut BTreeSet<String>,
    doc: Option<&(Node<'_>, String)>,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let source = &file.source;
    let rel = file.source_file.relative_path.clone();
    let Some(method_name_node) = method.child_by_field_name("name") else {
        return;
    };
    let method_name = node_text(source, method_name_node).to_string();
    let handler = format!("{}.{}", controller.class_name, method_name);
    let return_type_node = method.child_by_field_name("type");
    let return_type = return_type_node
        .map(|type_node| node_text(source, type_node).to_string())
        .unwrap_or_else(|| "void".to_string());
    let _body = method.child_by_field_name("body");

    let produces = mapping.produces.clone().or(controller.produces.clone());
    let consumes = mapping.consumes.clone().or(controller.consumes.clone());

    // Response evidence: `@ResponseStatus` drives the status; the declared
    // return type drives the body schema after envelope unwrapping.
    let response_status = status_from_response_status(annotations, source);
    let emits_response = return_type != "void";
    let void_return = type_tokens(&return_type)
        .iter()
        .any(|token| token == "Void");
    let (response_schema, response_notes) = if emits_response {
        response_body_schema(&return_type, dto_names, referenced)
    } else {
        (SchemaRefFact::Unknown, Vec::new())
    };
    let mut response_reason_parts: Vec<String> = Vec::new();
    if emits_response {
        if response_status.is_some() {
            response_reason_parts.push("spring_response_status".to_string());
        }
        response_reason_parts.push("spring_return_type".to_string());
        response_reason_parts.extend(response_notes.iter().map(|note| (*note).to_string()));
    }
    let response_fact = emits_response.then(|| {
        let schema_is_unknown = matches!(response_schema, SchemaRefFact::Unknown);
        ResponseFact {
            schema_version: 1,
            id: allocator.next_id("response"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id_placeholder(),
            handler: handler.clone(),
            status: response_status
                .as_ref()
                .map(|(code, _)| code.clone())
                .unwrap_or_else(|| if void_return { "204" } else { "200" }.to_string()),
            description: String::new(),
            media_type: if schema_is_unknown {
                None
            } else {
                Some(
                    produces
                        .clone()
                        .unwrap_or_else(|| "application/json".to_string()),
                )
            },
            schema: response_schema.clone(),
            headers: Vec::new(),
            confidence: Confidence::Exact,
            source_span: SourceSpan::from_node(
                rel.clone(),
                response_status.map(|(_, node)| node).unwrap_or(method),
                "spring_response_type",
            ),
            extraction_reason: response_reason_parts.join("; "),
        }
    });
    // Springdoc `@Operation` summary stays in route-extraction provenance;
    // the operation description comes from lifted handler documentation,
    // preferring the Javadoc over the springdoc description.
    let mut springdoc_route_suffix = String::new();
    if let Some(operation_annotation) = find_annotation(annotations, "Operation") {
        let attrs = annotation_attrs(operation_annotation.node, source);
        if let Some(text) = attrs
            .first("summary")
            .and_then(|node| string_content(node, source))
            .filter(|text| !text.is_empty())
        {
            springdoc_route_suffix.push_str("; springdoc summary: ");
            springdoc_route_suffix.push_str(&text);
        }
    }

    let description_fact = if let Some((node, text)) = doc {
        Some(description_fact(
            text.clone(),
            *node,
            rel.clone(),
            allocator,
        ))
    } else {
        find_annotation(annotations, "Operation").and_then(|annotation| {
            annotation_attrs(annotation.node, source)
                .first("description")
                .and_then(|node| string_content(node, source))
                .filter(|text| !text.is_empty())
                .map(|text| description_fact(text, annotation.node, rel.clone(), allocator))
        })
    };

    // Parameter annotations.
    let mut request_body: Option<RequestBodyFact> = None;
    let mut parts: Vec<PartEvidence> = Vec::new();
    let mut models: Vec<PartEvidence> = Vec::new();
    let mut valid_evidence = false;
    let mut parameter_nodes: Vec<Node<'_>> = Vec::new();
    if let Some(parameters) = method.child_by_field_name("parameters") {
        let mut cursor = parameters.walk();
        for child in parameters.children(&mut cursor) {
            if child.kind() == "formal_parameter" {
                parameter_nodes.push(child);
            }
        }
    }
    let mut pending_parameters: Vec<ExtractionFact> = Vec::new();

    for parameter in &parameter_nodes {
        let Some(type_node) = parameter.child_by_field_name("type") else {
            continue;
        };
        let Some(name_node) = parameter.child_by_field_name("name") else {
            continue;
        };
        let type_text = node_text(source, type_node).to_string();
        let param_name = node_text(source, name_node).to_string();
        let Some(param_modifiers) = modifiers_of(*parameter) else {
            continue;
        };
        let param_annotations = annotations_in(param_modifiers, source);
        if has_annotation(&param_annotations, "Valid") {
            valid_evidence = true;
        }
        let constraints = constraints_from_annotations(&param_annotations, source);

        if let Some(target) = ["SessionAttribute", "RequestAttribute"]
            .into_iter()
            .find(|target| has_annotation(&param_annotations, target))
        {
            diagnostics.push(unsupported_param_target_diagnostic(
                &rel, *parameter, target,
            ));
            continue;
        }

        // Springdoc `@Parameter` documentation overrides: a documented name
        // wins over the Java parameter name, `required` overrides the
        // annotation default, and the description lands in provenance.
        let springdoc_attrs = find_annotation(&param_annotations, "Parameter")
            .map(|annotation| annotation_attrs(annotation.node, source));
        let springdoc_name: Option<String> = springdoc_attrs.as_ref().and_then(|attrs| {
            attrs
                .first("value")
                .or_else(|| attrs.first("name"))
                .and_then(|node| string_content(node, source))
                .filter(|name| !name.is_empty())
        });
        let springdoc_required = springdoc_attrs.as_ref().and_then(|attrs| {
            attrs
                .named("required")
                .and_then(|node| bool_value(node, source))
        });
        let springdoc_description: Option<String> = springdoc_attrs.as_ref().and_then(|attrs| {
            attrs
                .named("description")
                .and_then(|node| string_content(node, source))
                .filter(|text| !text.is_empty())
        });
        let required_attr = |default: bool| -> bool {
            find_annotation(&param_annotations, "RequestParam")
                .or_else(|| find_annotation(&param_annotations, "RequestHeader"))
                .or_else(|| find_annotation(&param_annotations, "CookieValue"))
                .or_else(|| find_annotation(&param_annotations, "PathVariable"))
                .and_then(|annotation| annotation_attrs(annotation.node, source).named("required"))
                .and_then(|node| bool_value(node, source))
                .unwrap_or(default)
        };

        let named = |keys: &[&str]| -> Option<String> {
            for key in keys {
                if let Some(annotation) = find_annotation(&param_annotations, key) {
                    let attrs = annotation_attrs(annotation.node, source);
                    if let Some(node) = attrs.first("value").or_else(|| attrs.first("name"))
                        && let Some(value) = string_content(node, source)
                        && !value.is_empty()
                    {
                        return Some(value);
                    }
                }
            }
            None
        };

        let mut push_parameter =
            |name: String,
             location: ParameterLocation,
             required: bool,
             reason: &str,
             facts: &mut Vec<ExtractionFact>| {
                let name = springdoc_name.clone().unwrap_or(name);
                let required = springdoc_required.unwrap_or(required);
                let mut extraction_reason = reason.to_string();
                if let Some(description) = &springdoc_description {
                    extraction_reason.push_str("; springdoc description: ");
                    extraction_reason.push_str(description);
                }
                if valid_evidence {
                    extraction_reason.push_str("; @Valid constraint evidence");
                }
                facts.push(ExtractionFact::Parameter(ParameterFact {
                    schema_version: 1,
                    id: allocator.next_id("parameter"),
                    adapter_id: ADAPTER_ID.to_string(),
                    route_id: route_id_placeholder(),
                    handler: handler.clone(),
                    name,
                    location,
                    required,
                    schema: parameter_schema(
                        &type_text,
                        constraints.clone(),
                        dto_names,
                        referenced,
                    ),
                    confidence: Confidence::Exact,
                    source_span: SourceSpan::from_node(
                        rel.clone(),
                        *parameter,
                        reason.strip_prefix("spring_").unwrap_or(reason),
                    ),
                    extraction_reason,
                }));
            };

        if has_annotation(&param_annotations, "PathVariable") {
            let name = named(&["PathVariable"]).unwrap_or_else(|| param_name.clone());
            push_parameter(
                name,
                ParameterLocation::Path,
                required_attr(true),
                "spring_path_variable",
                &mut pending_parameters,
            );
        } else if has_annotation(&param_annotations, "RequestParam") {
            let name = named(&["RequestParam"]).unwrap_or_else(|| param_name.clone());
            let has_default =
                find_annotation(&param_annotations, "RequestParam").is_some_and(|annotation| {
                    annotation_attrs(annotation.node, source)
                        .named("defaultValue")
                        .is_some()
                });
            let required = if has_default {
                false
            } else {
                required_attr(true)
            };
            push_parameter(
                name,
                ParameterLocation::Query,
                required,
                "spring_request_param",
                &mut pending_parameters,
            );
        } else if has_annotation(&param_annotations, "RequestHeader") {
            let name = named(&["RequestHeader"]).unwrap_or_else(|| param_name.clone());
            push_parameter(
                name,
                ParameterLocation::Header,
                required_attr(true),
                "spring_request_header",
                &mut pending_parameters,
            );
        } else if has_annotation(&param_annotations, "CookieValue") {
            let name = named(&["CookieValue"]).unwrap_or_else(|| param_name.clone());
            push_parameter(
                name,
                ParameterLocation::Cookie,
                required_attr(true),
                "spring_cookie_value",
                &mut pending_parameters,
            );
        } else if has_annotation(&param_annotations, "RequestBody") {
            let mut extraction_reason = "spring_request_body".to_string();
            if valid_evidence {
                extraction_reason.push_str("; @Valid constraint evidence");
            }
            request_body = Some(RequestBodyFact {
                schema_version: 1,
                id: allocator.next_id("request-body"),
                adapter_id: ADAPTER_ID.to_string(),
                route_id: route_id_placeholder(),
                handler: handler.clone(),
                media_type: consumes
                    .clone()
                    .unwrap_or_else(|| "application/json".to_string()),
                schema: java_type_schema(&type_text, dto_names, referenced),
                required: required_attr(true),
                confidence: Confidence::Exact,
                source_span: SourceSpan::from_node(rel.clone(), *parameter, "request_body"),
                extraction_reason,
            });
        } else if has_annotation(&param_annotations, "RequestPart") {
            let name = named(&["RequestPart"]).unwrap_or_else(|| param_name.clone());
            parts.push(PartEvidence {
                name,
                schema: java_type_schema(&type_text, dto_names, referenced),
            });
        } else if has_annotation(&param_annotations, "ModelAttribute") {
            models.push(PartEvidence {
                name: param_name.clone(),
                schema: java_type_schema(&type_text, dto_names, referenced),
            });
        }
    }

    let mut body_fact: Option<RequestBodyFact> = None;
    if let Some(body) = request_body.take() {
        body_fact = Some(body);
    } else if !parts.is_empty() {
        body_fact = Some(combined_body_fact(
            parts,
            consumes
                .clone()
                .unwrap_or_else(|| "multipart/form-data".to_string()),
            "spring_request_part",
            "request_part",
            rel.clone(),
            method,
            handler.clone(),
            allocator,
        ));
    } else if !models.is_empty() {
        body_fact = Some(combined_body_fact(
            models,
            consumes
                .clone()
                .unwrap_or_else(|| "application/x-www-form-urlencoded".to_string()),
            "spring_model_attribute",
            "model_attribute",
            rel.clone(),
            method,
            handler.clone(),
            allocator,
        ));
    }

    // Spring security annotations on the handler method; class-level hints
    // arrive pre-collected in `controller.security`.
    let method_security = security_hints(annotations, source);

    // Routes: one fact per (path variant, HTTP method) combination.
    let path_nodes = if mapping.path_nodes.is_empty() {
        vec![(String::new(), method)]
    } else {
        mapping.path_nodes.clone()
    };
    for (raw_path, path_node) in &path_nodes {
        for http_method in &mapping.methods {
            let route_id = allocator.next_id("route");
            let path = join_paths(&controller.base_path, raw_path);
            facts.push(ExtractionFact::Route(RouteFact {
                schema_version: 1,
                id: route_id.clone(),
                adapter_id: ADAPTER_ID.to_string(),
                method: http_method.to_ascii_lowercase(),
                handler: handler.clone(),
                path: path.clone(),
                confidence: Confidence::Exact,
                source_span: SourceSpan::from_node(
                    rel.clone(),
                    *path_node,
                    "spring_mapping_annotation",
                ),
                extraction_reason: format!("spring_mapping_annotation{springdoc_route_suffix}"),
            }));

            // Re-emit the collected sub-facts with fresh ids for this route.
            for fact in &pending_parameters {
                let mut cloned = fact.clone();
                if let ExtractionFact::Parameter(parameter) = &mut cloned {
                    parameter.id = allocator.next_id("parameter");
                    parameter.route_id = route_id.clone();
                }
                facts.push(cloned);
            }
            if let Some(body) = &body_fact {
                let mut cloned = body.clone();
                cloned.id = allocator.next_id("request-body");
                cloned.route_id = route_id.clone();
                facts.push(ExtractionFact::RequestBody(cloned));
            }
            if let Some(response) = &response_fact {
                let mut cloned = response.clone();
                cloned.id = allocator.next_id("response");
                cloned.route_id = route_id.clone();
                facts.push(ExtractionFact::Response(cloned));
            }
            if let Some(description) = &description_fact {
                let mut cloned = description.clone();
                if let ExtractionFact::Description(description) = &mut cloned {
                    description.id = allocator.next_id("description");
                    description.route_id = route_id.clone();
                }
                facts.push(cloned);
            }

            // springdoc `@Tag` metadata from the controller class.
            for (tag, tag_node) in &controller.tags {
                facts.push(ExtractionFact::Tag(TagFact {
                    schema_version: 1,
                    id: allocator.next_id("tag"),
                    adapter_id: ADAPTER_ID.to_string(),
                    route_id: route_id.clone(),
                    name: tag.clone(),
                    confidence: Confidence::Exact,
                    source_span: SourceSpan::from_node(rel.clone(), *tag_node, "springdoc_tag"),
                    extraction_reason: "spring_tag".to_string(),
                }));
            }

            // Security annotations always record an explicit route
            // constraint; auth-ish expression content additionally promotes
            // to a bearer SecurityFact via a documented name heuristic.
            for hint in method_security.iter().chain(&controller.security) {
                facts.push(ExtractionFact::RouteConstraint(RouteConstraintFact {
                    schema_version: 1,
                    id: allocator.next_id("route-constraint"),
                    adapter_id: ADAPTER_ID.to_string(),
                    route_id: route_id.clone(),
                    constraint: RouteConstraintKind::CustomMatcher {
                        name: format!("spring_auth:{}", hint.value),
                    },
                    confidence: Confidence::Exact,
                    source_span: SourceSpan::from_node(
                        rel.clone(),
                        hint.node,
                        "spring_security_annotation",
                    ),
                    extraction_reason: hint.reason.to_string(),
                }));
                if is_auth_hinted(&hint.value) {
                    facts.push(ExtractionFact::Security(SecurityFact {
                        schema_version: 1,
                        id: allocator.next_id("security"),
                        adapter_id: ADAPTER_ID.to_string(),
                        route_id: route_id.clone(),
                        scheme_name: "spring-security".to_string(),
                        scheme: SecuritySchemeFact::Http {
                            scheme: "bearer".to_string(),
                            bearer_format: None,
                        },
                        metadata: None,
                        confidence: Confidence::Inferred,
                        source_span: SourceSpan::from_node(
                            rel.clone(),
                            hint.node,
                            "spring_security_annotation",
                        ),
                        extraction_reason: format!(
                            "{}; heuristic bearer promotion (auth-ish expression)",
                            hint.reason
                        ),
                    }));
                }
            }

            // WebMvcConfigurer interceptor registrations whose registered
            // path pattern matches this route verbatim.
            for (order, interceptor) in matching_interceptors(interceptors, &path).enumerate() {
                facts.push(ExtractionFact::Middleware(MiddlewareFact {
                    schema_version: 1,
                    id: allocator.next_id("middleware"),
                    adapter_id: ADAPTER_ID.to_string(),
                    route_id: route_id.clone(),
                    router: interceptor.router.clone(),
                    middleware: interceptor.middleware.clone(),
                    order,
                    confidence: Confidence::Inferred,
                    source_span: interceptor.span.clone(),
                    extraction_reason: "spring_add_interceptor".to_string(),
                }));
            }
        }
    }
}

/// Lifts the documentation text from a contiguous run of comment nodes
/// attached directly above a handler declaration. Javadoc blocks
/// (`/** ... */`), plain block comments, and runs of `//` line comments are
/// supported: markers and per-line leading whitespace (including Javadoc
/// `*` prefixes) are stripped, empty lines dropped, and remaining lines
/// joined with single spaces.
fn doc_comment_text(comments: &[Node<'_>], source: &str) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    for comment in comments {
        let raw = node_text(source, *comment).trim();
        let body = if let Some(body) = raw.strip_prefix("/**").and_then(|b| b.strip_suffix("*/")) {
            body
        } else if let Some(body) = raw.strip_prefix("/*").and_then(|b| b.strip_suffix("*/")) {
            body
        } else if let Some(body) = raw.strip_prefix("//") {
            body
        } else {
            continue;
        };
        for line in body.lines() {
            let line = line.trim().trim_start_matches('*').trim();
            if !line.is_empty() {
                parts.push(line.to_string());
            }
        }
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}

fn description_fact(
    text: String,
    node: Node<'_>,
    rel: String,
    allocator: &mut FactIdAllocator,
) -> ExtractionFact {
    ExtractionFact::Description(DescriptionFact {
        schema_version: 1,
        id: allocator.next_id("description"),
        adapter_id: ADAPTER_ID.to_string(),
        route_id: route_id_placeholder(),
        text,
        source_span: SourceSpan::from_node(rel, node, "spring_doc_comment"),
        extraction_reason: "spring_doc_comment".to_string(),
    })
}

#[allow(clippy::too_many_arguments)]
fn route_id_placeholder() -> String {
    String::new()
}

#[allow(clippy::too_many_arguments)]
fn combined_body_fact(
    entries: Vec<PartEvidence>,
    media_type: String,
    extraction_reason: &str,
    span_reason: &str,
    rel: String,
    method: Node<'_>,
    handler: String,
    allocator: &mut FactIdAllocator,
) -> RequestBodyFact {
    let schema = if entries.len() == 1 {
        entries
            .first()
            .map(|entry| entry.schema.clone())
            .unwrap_or(SchemaRefFact::Unknown)
    } else {
        let mut properties = BTreeMap::new();
        let mut required = Vec::new();
        for entry in &entries {
            properties.insert(
                entry.name.clone(),
                SchemaPropertyFact {
                    schema: entry.schema.clone(),
                    required: true,
                    source_span: SourceSpan::from_node(String::new(), method, span_reason),
                },
            );
            required.push(entry.name.clone());
        }
        SchemaRefFact::Inline {
            schema: SchemaFactShape::Object {
                properties,
                required,
            },
        }
    };
    RequestBodyFact {
        schema_version: 1,
        id: allocator.next_id("request-body"),
        adapter_id: ADAPTER_ID.to_string(),
        route_id: String::new(),
        handler,
        media_type,
        schema,
        required: false,
        confidence: Confidence::Inferred,
        source_span: SourceSpan::from_node(rel, method, span_reason),
        extraction_reason: extraction_reason.to_string(),
    }
}
