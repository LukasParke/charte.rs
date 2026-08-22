use std::collections::{BTreeMap, BTreeSet};

use tree_sitter::Node;

use super::{
    anonymous_handler_name, has_template_substitution, join_paths, schema_from_js_value,
    template_literal,
};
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

const ADAPTER_ID: &str = "typescript/hono";

/// Verbs that map to a single OpenAPI operation method.
const SINGLE_METHODS: &[&str] = &["get", "post", "put", "patch", "delete", "options", "head"];

/// `app.all` registers the handler for every standard method; each expansion
/// becomes its own route fact so the renderer emits one operation per verb.
const ALL_METHOD_EXPANSION: &[&str] = &["get", "post", "put", "patch", "delete", "options", "head"];

pub struct HonoAdapter;

impl FrameworkAdapter for HonoAdapter {
    fn id(&self) -> &'static str {
        ADAPTER_ID
    }
    fn language(&self) -> Language {
        Language::TypeScript
    }
    fn framework(&self) -> &'static str {
        "hono"
    }

    fn matches(&self, context: &AdapterContext<'_>) -> bool {
        context
            .parsed_files
            .iter()
            .any(|f| f.source_file.language == Language::TypeScript && uses_hono(&f.source))
    }

    fn extract(
        &self,
        context: &AdapterContext<'_>,
        facts: &mut Vec<ExtractionFact>,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        let mut ts_files: Vec<&ParsedFile> = context
            .parsed_files
            .iter()
            .filter(|f| f.source_file.language == Language::TypeScript && uses_hono(&f.source))
            .collect();
        ts_files.sort_by(|a, b| {
            a.source_file
                .relative_path
                .cmp(&b.source_file.relative_path)
        });
        let graph = ModuleGraph::build(&ts_files);
        let prefixes = build_app_prefixes(&ts_files, &graph);
        let middlewares = build_app_middlewares(&ts_files, &prefixes);
        let schema_decls = collect_schema_decls(&ts_files);
        let schema_names: BTreeSet<String> = schema_decls.names.clone();
        let mut allocator = FactIdAllocator::new(facts.len());
        emit_schema_facts(&schema_decls, &mut allocator, facts);
        emit_zod_declaration_facts(&collect_zod_declarations(&ts_files), &mut allocator, facts);
        let mut component_names: BTreeSet<String> = schema_decls.names.clone();

        for file in &ts_files {
            extract_file(
                file,
                &prefixes,
                &middlewares,
                &graph,
                &schema_names,
                &mut component_names,
                &mut allocator,
                facts,
                diagnostics,
            );
        }
    }
}

fn uses_hono(source: &str) -> bool {
    source.contains("from 'hono'")
        || source.contains("from \"hono\"")
        || source.contains("require('hono')")
        || source.contains("require(\"hono\")")
        || source.contains("from 'hono/")
        || source.contains("from \"hono/")
        || source.contains("require('hono/")
        || source.contains("require(\"hono/")
}

// ---------------------------------------------------------------------------
// Cross-file module map (imports / exports)
// ---------------------------------------------------------------------------

/// Import/export bindings across the parsed TypeScript files. Lets mounts and
/// route calls reference Hono apps that are defined and exported in another
/// parsed file (`import { users } from './users'`).
#[derive(Default)]
struct ModuleGraph {
    /// relative_path -> exported name -> locally declared variable name.
    exports: BTreeMap<String, BTreeMap<String, String>>,
    /// relative_path -> local alias -> (source relative_path, exported name).
    imports: BTreeMap<String, BTreeMap<String, (String, String)>>,
}

impl ModuleGraph {
    fn build(files: &[&ParsedFile]) -> Self {
        let mut graph = ModuleGraph::default();
        for file in files {
            let source = &file.source;
            let rel = file.source_file.relative_path.clone();
            for_each_node(file, |node| match node.kind() {
                "import_statement" => graph.collect_import(node, source, &rel, files),
                "export_statement" => graph.collect_export(node, source, &rel),
                _ => {}
            });
        }
        graph
    }

    fn collect_import(&mut self, node: Node, source: &str, rel: &str, files: &[&ParsedFile]) {
        let Some(source_node) = node.child_by_field_name("source") else {
            return;
        };
        let Some(spec) = string_literal(source_node, source) else {
            return;
        };
        let Some(target) = resolve_module_path(files, rel, &spec) else {
            return;
        };
        // `import_clause` is a plain named child, not a field.
        let Some(clause) = first_named_child_of_kind(node, "import_clause") else {
            return;
        };
        let mut cursor = clause.walk();
        for child in clause.children(&mut cursor) {
            match child.kind() {
                // `import app from './app'` binds the default export.
                "identifier" => {
                    let local = node_text(source, child).to_string();
                    self.imports
                        .entry(rel.to_string())
                        .or_default()
                        .insert(local, (target.clone(), "default".to_string()));
                }
                "named_imports" => {
                    let mut specs = child.walk();
                    for specifier in child.children(&mut specs) {
                        if specifier.kind() != "import_specifier" {
                            continue;
                        }
                        let Some(name) = specifier.child_by_field_name("name") else {
                            continue;
                        };
                        let exported = node_text(source, name).to_string();
                        let local = match specifier.child_by_field_name("alias") {
                            Some(alias) => node_text(source, alias).to_string(),
                            None => exported.clone(),
                        };
                        self.imports
                            .entry(rel.to_string())
                            .or_default()
                            .insert(local, (target.clone(), exported));
                    }
                }
                _ => {}
            }
        }
    }

    fn collect_export(&mut self, node: Node, source: &str, rel: &str) {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            match child.kind() {
                "lexical_declaration" | "variable_declaration" => {
                    let mut decls = child.walk();
                    for declarator in child.children(&mut decls) {
                        if declarator.kind() != "variable_declarator" {
                            continue;
                        }
                        let Some(name) = declarator.child_by_field_name("name") else {
                            continue;
                        };
                        if name.kind() != "identifier" {
                            continue;
                        }
                        let text = node_text(source, name).to_string();
                        self.exports
                            .entry(rel.to_string())
                            .or_default()
                            .insert(text.clone(), text);
                    }
                }
                // `export default <identifier>;`
                "identifier" => {
                    let text = node_text(source, child).to_string();
                    self.exports
                        .entry(rel.to_string())
                        .or_default()
                        .insert("default".to_string(), text);
                }
                "export_clause" => {
                    let mut specs = child.walk();
                    for specifier in child.children(&mut specs) {
                        if specifier.kind() != "export_specifier" {
                            continue;
                        }
                        let Some(name) = specifier.child_by_field_name("name") else {
                            continue;
                        };
                        let local = node_text(source, name).to_string();
                        let exported = match specifier.child_by_field_name("alias") {
                            Some(alias) => node_text(source, alias).to_string(),
                            None => local.clone(),
                        };
                        self.exports
                            .entry(rel.to_string())
                            .or_default()
                            .insert(exported, local);
                    }
                }
                _ => {}
            }
        }
    }

    /// Follows one import hop: the local alias `ident` in file `rel` to the
    /// variable name it binds to in the exporting file.
    fn resolve_import(&self, rel: &str, ident: &str) -> Option<String> {
        let (target, exported) = self.imports.get(rel)?.get(ident)?;
        self.exports.get(target)?.get(exported).cloned()
    }
}

/// Resolves a module specifier relative to the importing file against the
/// parsed file set (`./x` → `x.ts`, directory `index.ts`, extensionless).
fn resolve_module_path(files: &[&ParsedFile], from_rel: &str, spec: &str) -> Option<String> {
    if !spec.starts_with('.') {
        return None;
    }
    let dir = from_rel.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
    let normalized = normalize_relative(&format!("{}/{}", dir, spec));
    let candidates = [
        normalized.clone(),
        format!("{}.ts", normalized),
        format!("{}/index.ts", normalized),
    ];
    files
        .iter()
        .map(|f| f.source_file.relative_path.as_str())
        .find(|path| candidates.iter().any(|candidate| candidate == *path))
        .map(str::to_string)
}

fn normalize_relative(path: &str) -> String {
    let mut segments: Vec<&str> = Vec::new();
    for segment in path.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                segments.pop();
            }
            other => segments.push(other),
        }
    }
    segments.join("/")
}

// ---------------------------------------------------------------------------
// Named component schemas (interfaces / type aliases)
// ---------------------------------------------------------------------------

enum TypeDeclKind {
    Interface,
    TypeAlias,
}

/// Interface and type-alias declarations across all parsed TypeScript files,
/// collected before route extraction so nested references can become
/// component refs.
struct SchemaDecls<'a> {
    names: BTreeSet<String>,
    /// (source text, relative path, kind, declaration node) in file order.
    decls: Vec<(&'a str, String, TypeDeclKind, Node<'a>)>,
}

fn collect_schema_decls<'a>(files: &[&'a ParsedFile]) -> SchemaDecls<'a> {
    let mut out = SchemaDecls {
        names: BTreeSet::new(),
        decls: Vec::new(),
    };
    for file in files {
        let source = &file.source;
        let rel = file.source_file.relative_path.clone();
        for_each_node(file, |node| {
            let kind = match node.kind() {
                "interface_declaration" => TypeDeclKind::Interface,
                "type_alias_declaration" => TypeDeclKind::TypeAlias,
                _ => return,
            };
            let Some(name) = node.child_by_field_name("name") else {
                return;
            };
            if name.kind() != "type_identifier" {
                return;
            }
            out.names.insert(node_text(source, name).to_string());
            out.decls.push((source, rel.clone(), kind, node));
        });
    }
    out
}

/// Emits one `SchemaFact` per object-shaped interface/type alias. The first
/// declaration of a name wins; non-object type aliases (unions, intersections)
/// are skipped.
fn emit_schema_facts(
    decls: &SchemaDecls<'_>,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
) {
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for (source, rel, kind, node) in &decls.decls {
        let Some(name_node) = node.child_by_field_name("name") else {
            continue;
        };
        let name = node_text(source, name_node).to_string();
        if !seen.insert(name.clone()) {
            continue;
        }
        let container = match kind {
            TypeDeclKind::Interface => node.child_by_field_name("body"),
            TypeDeclKind::TypeAlias => node.child_by_field_name("value"),
        };
        let Some(container) = container else {
            continue;
        };
        if container.kind() != "interface_body" && container.kind() != "object_type" {
            continue;
        }
        let (properties, required) = object_members(container, source, &decls.names);
        let reason = match kind {
            TypeDeclKind::Interface => "hono_ts_interface",
            TypeDeclKind::TypeAlias => "hono_ts_type_alias",
        };
        facts.push(ExtractionFact::Schema(SchemaFact {
            schema_version: 1,
            id: allocator.next_id("schema"),
            adapter_id: ADAPTER_ID.to_string(),
            name,
            schema: SchemaFactShape::Object {
                properties,
                required,
            },
            confidence: Confidence::Inferred,
            source_span: SourceSpan::from_node(rel.clone(), *node, reason),
            extraction_reason: reason.to_string(),
        }));
    }
}

/// Extracts `property_signature` members from an interface body or object
/// type literal into schema properties.
fn object_members(
    container: Node,
    source: &str,
    names: &BTreeSet<String>,
) -> (BTreeMap<String, SchemaPropertyFact>, Vec<String>) {
    let mut properties = BTreeMap::new();
    let mut required = Vec::new();
    let mut cursor = container.walk();
    for member in container.children(&mut cursor) {
        if member.kind() != "property_signature" {
            continue;
        }
        let Some(name_node) = member.child_by_field_name("name") else {
            continue;
        };
        if name_node.kind() != "property_identifier" {
            continue;
        }
        let name = node_text(source, name_node).to_string();
        let optional = (0..member.child_count() as u32)
            .any(|i| member.child(i).is_some_and(|c| c.kind() == "?"));
        let schema = type_annotation_of(member)
            .map(|ty| ts_type_schema(ty, source, names))
            .unwrap_or(SchemaRefFact::Unknown);
        if !optional {
            required.push(name.clone());
        }
        properties.insert(
            name,
            SchemaPropertyFact {
                schema,
                required: !optional,
                source_span: SourceSpan::from_node(String::new(), member, "hono_ts_property"),
            },
        );
    }
    (properties, required)
}

/// The single type node inside a `: T` annotation.
fn type_annotation_of(node: Node) -> Option<Node> {
    let annotation = first_named_child_of_kind(node, "type_annotation")?;
    first_named_child(annotation)
}

fn first_named_child(node: Node) -> Option<Node> {
    node.children(&mut node.walk()).find(|c| c.is_named())
}

fn first_named_child_of_kind<'a>(node: Node<'a>, kind: &str) -> Option<Node<'a>> {
    node.children(&mut node.walk())
        .find(|c| c.is_named() && c.kind() == kind)
}

/// Maps a TypeScript type node onto an OpenAPI schema reference. Known
/// interface/type names become component refs; everything else stays inline
/// or unknown.
fn ts_type_schema(node: Node, source: &str, names: &BTreeSet<String>) -> SchemaRefFact {
    match node.kind() {
        "predefined_type" => match node_text(source, node) {
            "string" => primitive_ref("string"),
            "number" => primitive_ref("number"),
            "boolean" => primitive_ref("boolean"),
            _ => SchemaRefFact::Unknown,
        },
        "type_identifier" => {
            let name = node_text(source, node).to_string();
            if names.contains(&name) {
                SchemaRefFact::Ref { name }
            } else {
                SchemaRefFact::Unknown
            }
        }
        "array_type" => SchemaRefFact::Inline {
            schema: SchemaFactShape::Array {
                items: Box::new(
                    first_named_child(node)
                        .map(|item| ts_type_schema(item, source, names))
                        .unwrap_or(SchemaRefFact::Unknown),
                ),
            },
        },
        "object_type" => {
            let (properties, required) = object_members(node, source, names);
            SchemaRefFact::Inline {
                schema: SchemaFactShape::Object {
                    properties,
                    required,
                },
            }
        }
        "union_type" => {
            // `T | null | undefined` collapses to T; wider unions stay unknown.
            let members: Vec<Node> = node
                .children(&mut node.walk())
                .filter(|c| {
                    c.is_named()
                        && !(c.kind() == "predefined_type"
                            && matches!(node_text(source, *c), "null" | "undefined"))
                })
                .collect();
            if members.len() == 1 {
                ts_type_schema(members[0], source, names)
            } else {
                SchemaRefFact::Unknown
            }
        }
        _ => SchemaRefFact::Unknown,
    }
}

fn primitive_ref(name: &str) -> SchemaRefFact {
    SchemaRefFact::Inline {
        schema: SchemaFactShape::Primitive {
            name: name.to_string(),
            format: None,
        },
    }
}

// ---------------------------------------------------------------------------
// Zod runtime-validator schemas (`z.object({...})`)
// ---------------------------------------------------------------------------

/// One field recovered from a validator schema.
struct ValidatedField<'a> {
    name: String,
    required: bool,
    schema: SchemaRefFact,
    node: Node<'a>,
}

/// Same-file declarations usable as validator shapes.
struct FileTypeDecls<'a> {
    /// variable -> object literal of a same-file `const x = z.object({...})`.
    zod_objects: BTreeMap<String, Node<'a>>,
    /// interface/type alias name -> member container node (same file).
    type_containers: BTreeMap<String, Node<'a>>,
}

fn collect_file_type_decls(file: &ParsedFile) -> FileTypeDecls<'_> {
    let mut out = FileTypeDecls {
        zod_objects: BTreeMap::new(),
        type_containers: BTreeMap::new(),
    };
    let source = &file.source;
    for_each_node(file, |node| match node.kind() {
        "variable_declarator" => {
            if let Some((name, object)) = zod_object_declaration(node, source) {
                out.zod_objects.insert(name, object);
            }
        }
        "interface_declaration" | "type_alias_declaration" => {
            let container_field = if node.kind() == "interface_declaration" {
                "body"
            } else {
                "value"
            };
            let (Some(name), Some(container)) = (
                node.child_by_field_name("name"),
                node.child_by_field_name(container_field),
            ) else {
                return;
            };
            if container.kind() != "interface_body" && container.kind() != "object_type" {
                return;
            }
            out.type_containers
                .insert(node_text(source, name).to_string(), container);
        }
        _ => {}
    });
    out
}

/// Name and shape literal of a `const x = z.object({ ... })` declarator.
fn zod_object_declaration<'a>(node: Node<'a>, source: &str) -> Option<(String, Node<'a>)> {
    let (Some(name), Some(value)) = (
        node.child_by_field_name("name"),
        node.child_by_field_name("value"),
    ) else {
        return None;
    };
    if name.kind() != "identifier"
        || call_base(value, source).as_deref() != Some("z")
        || call_property(value, source).as_deref() != Some("object")
    {
        return None;
    }
    let args = value.child_by_field_name("arguments")?;
    let first = real_arguments(args).into_iter().next()?;
    (first.kind() == "object").then(|| (node_text(source, name).to_string(), first))
}

/// One named `const x = z.object({ ... })` declaration.
struct ZodDecl<'a> {
    name: String,
    rel: String,
    declarator: Node<'a>,
    object: Node<'a>,
    source: &'a str,
}

fn collect_zod_declarations<'a>(files: &[&'a ParsedFile]) -> Vec<ZodDecl<'a>> {
    let mut out = Vec::new();
    for file in files {
        let source = &file.source;
        let rel = file.source_file.relative_path.clone();
        for_each_node(file, |node| {
            if node.kind() != "variable_declarator" {
                return;
            }
            if let Some((name, object)) = zod_object_declaration(node, source) {
                out.push(ZodDecl {
                    name,
                    rel: rel.clone(),
                    declarator: node,
                    object,
                    source,
                });
            }
        });
    }
    out
}

/// Emits one `SchemaFact` per named zod object declaration so router-level
/// validators become `components.schemas` entries.
fn emit_zod_declaration_facts(
    decls: &[ZodDecl<'_>],
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
) {
    for decl in decls {
        let fields = zod_object_fields(decl.object, decl.source);
        facts.push(ExtractionFact::Schema(SchemaFact {
            schema_version: 1,
            id: allocator.next_id("schema"),
            adapter_id: ADAPTER_ID.to_string(),
            name: decl.name.clone(),
            schema: zod_fields_shape(&fields),
            confidence: Confidence::Inferred,
            source_span: SourceSpan::from_node(
                decl.rel.clone(),
                decl.declarator,
                "hono_zod_object_declaration",
            ),
            extraction_reason: "hono_zod_object_declaration".to_string(),
        }));
    }
}

/// Folds validated fields into an object shape.
fn zod_fields_shape(fields: &[ValidatedField<'_>]) -> SchemaFactShape {
    let mut properties = BTreeMap::new();
    let mut required = Vec::new();
    for field in fields {
        if field.required {
            required.push(field.name.clone());
        }
        properties.insert(
            field.name.clone(),
            SchemaPropertyFact {
                schema: field.schema.clone(),
                required: field.required,
                source_span: SourceSpan::from_node(String::new(), field.node, "hono_zod_property"),
            },
        );
    }
    SchemaFactShape::Object {
        properties,
        required,
    }
}

/// Where a resolved validator shape lives in the component set.
enum ValidatorOrigin {
    /// A named declaration (zod const or interface/type alias).
    Named(String),
    /// An anonymous inline `z.object({ ... })`.
    Inline(SchemaFactShape),
}

/// A validator schema resolved on a route: its per-field facts plus the
/// component identity of the whole shape.
struct ValidatorShape<'a> {
    fields: Vec<ValidatedField<'a>>,
    origin: ValidatorOrigin,
}

/// Finds `zValidator(target, schema)` middleware arguments on a route and
/// resolves each schema to field facts plus its component origin.
/// Unresolvable schemas are omitted so `c.req.valid(...)` keeps its
/// no-fact behavior.
fn route_validators<'a>(
    decl_node: Node<'a>,
    source: &str,
    decls: &FileTypeDecls<'a>,
    names: &BTreeSet<String>,
) -> BTreeMap<String, ValidatorShape<'a>> {
    let mut out = BTreeMap::new();
    let Some(args) = decl_node.child_by_field_name("arguments") else {
        return out;
    };
    for arg in real_arguments(args) {
        if arg.kind() != "call_expression" {
            continue;
        }
        if callee_name(arg, source).as_deref() != Some("zValidator") {
            continue;
        }
        let Some(vargs) = arg.child_by_field_name("arguments") else {
            continue;
        };
        let all = real_arguments(vargs);
        let (Some(target), Some(schema_expr)) = (all.first(), all.get(1)) else {
            continue;
        };
        let Some(target) = string_literal(*target, source) else {
            continue;
        };
        if let Some(shape) = validated_fields(*schema_expr, source, decls, names) {
            out.insert(target, shape);
        }
    }
    out
}

fn callee_name(call: Node, source: &str) -> Option<String> {
    let function = call.child_by_field_name("function")?;
    match function.kind() {
        "identifier" => Some(node_text(source, function).to_string()),
        "member_expression" => {
            let property = function.child_by_field_name("property")?;
            (property.kind() == "property_identifier")
                .then(|| node_text(source, property).to_string())
        }
        _ => None,
    }
}

/// Resolves a validator schema expression: a same-file zod-style object
/// variable, an interface/type alias name, or an inline `z.object({...})`.
fn validated_fields<'a>(
    expr: Node<'a>,
    source: &str,
    decls: &FileTypeDecls<'a>,
    names: &BTreeSet<String>,
) -> Option<ValidatorShape<'a>> {
    match expr.kind() {
        "identifier" => {
            let ident = node_text(source, expr).to_string();
            if let Some(object) = decls.zod_objects.get(&ident) {
                return Some(ValidatorShape {
                    fields: zod_object_fields(*object, source),
                    origin: ValidatorOrigin::Named(ident),
                });
            }
            let container = *decls.type_containers.get(&ident)?;
            let (properties, _) = object_members(container, source, names);
            Some(ValidatorShape {
                fields: properties
                    .into_iter()
                    .map(|(name, prop)| ValidatedField {
                        required: prop.required,
                        schema: prop.schema,
                        node: container,
                        name,
                    })
                    .collect(),
                origin: ValidatorOrigin::Named(ident),
            })
        }
        "call_expression" => {
            if callee_name(expr, source).as_deref() != Some("object")
                || call_base(expr, source).as_deref() != Some("z")
            {
                return None;
            }
            let args = expr.child_by_field_name("arguments")?;
            let object = real_arguments(args).into_iter().next()?;
            if object.kind() != "object" {
                return None;
            }
            let fields = zod_object_fields(object, source);
            let origin = ValidatorOrigin::Inline(zod_fields_shape(&fields));
            Some(ValidatorShape { fields, origin })
        }
        _ => None,
    }
}

/// Reads fields out of a zod-style object literal (`key: z.string(), ...`).
fn zod_object_fields<'a>(object: Node<'a>, source: &str) -> Vec<ValidatedField<'a>> {
    let mut fields = Vec::new();
    let mut cursor = object.walk();
    for child in object.children(&mut cursor) {
        if child.kind() != "pair" {
            continue;
        }
        let Some(key) = child.child_by_field_name("key") else {
            continue;
        };
        let name = match key.kind() {
            "property_identifier" => node_text(source, key).to_string(),
            "string" => match string_content(key, source) {
                Some(s) => s,
                None => continue,
            },
            _ => continue,
        };
        let Some(value) = child.child_by_field_name("value") else {
            continue;
        };
        let (schema, required) = zod_chain_schema(value, source);
        fields.push(ValidatedField {
            name,
            required,
            schema,
            node: child,
        });
    }
    fields
}

/// Chain modifiers that do not change the base schema kind.
const ZOD_WRAPPERS: &[&str] = &[
    "min", "max", "length", "email", "url", "uuid", "trim", "int", "default",
];

/// Best-effort mapping of a zod-like chain (`z.string().optional()`) to a
/// schema plus whether the field is required.
fn zod_chain_schema(value: Node, source: &str) -> (SchemaRefFact, bool) {
    let mut cur = value;
    let mut optional = false;
    let mut nullable = false;
    loop {
        if cur.kind() != "call_expression" {
            return (SchemaRefFact::Unknown, !optional);
        }
        let Some(prop) = call_property(cur, source) else {
            return (SchemaRefFact::Unknown, !optional);
        };
        match prop.as_str() {
            "optional" => optional = true,
            "nullable" => nullable = true,
            wrapper if ZOD_WRAPPERS.contains(&wrapper) => {}
            _ => break,
        }
        let object = cur
            .child_by_field_name("function")
            .and_then(|f| f.child_by_field_name("object"));
        match object {
            Some(o) => cur = o,
            None => return (SchemaRefFact::Unknown, !optional),
        }
    }
    // Constructor call: `<base>.<kind>(...)`.
    let Some(kind) = call_property(cur, source) else {
        return (SchemaRefFact::Unknown, !optional);
    };
    let schema = match kind.as_str() {
        "string" => primitive_ref("string"),
        "number" => primitive_ref("number"),
        "boolean" => primitive_ref("boolean"),
        "array" => {
            let items = cur
                .child_by_field_name("arguments")
                .and_then(|args| real_arguments(args).into_iter().next())
                .map(|inner| zod_chain_schema(inner, source).0)
                .unwrap_or(SchemaRefFact::Unknown);
            SchemaRefFact::Inline {
                schema: SchemaFactShape::Array {
                    items: Box::new(items),
                },
            }
        }
        _ => return (SchemaRefFact::Unknown, !optional),
    };
    let schema = if nullable {
        SchemaRefFact::Inline {
            schema: SchemaFactShape::Nullable {
                schema: Box::new(schema),
            },
        }
    } else {
        schema
    };
    (schema, !optional)
}

/// Emits one named component per anonymous inline validator shape on a
/// route and returns each target's component reference. Names are derived
/// from the route (method + path + target) and deduplicated across the
/// whole extraction run.
fn emit_validator_components<'a>(
    route: &DetectedRoute<'a>,
    normalized: &NormalizedPath,
    validators: &BTreeMap<String, ValidatorShape<'a>>,
    component_names: &mut BTreeSet<String>,
    rel: &str,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
) -> BTreeMap<String, SchemaRefFact> {
    let mut refs = BTreeMap::new();
    for (target, shape) in validators {
        let schema_ref = match &shape.origin {
            ValidatorOrigin::Named(name) => SchemaRefFact::Ref { name: name.clone() },
            ValidatorOrigin::Inline(schema) => {
                let base = inline_validator_component_name(&route.method, &normalized.path, target);
                let mut name = base.clone();
                let mut suffix = 2;
                while !component_names.insert(name.clone()) {
                    name = format!("{base}_{suffix}");
                    suffix += 1;
                }
                facts.push(ExtractionFact::Schema(SchemaFact {
                    schema_version: 1,
                    id: allocator.next_id("schema"),
                    adapter_id: ADAPTER_ID.to_string(),
                    name: name.clone(),
                    schema: schema.clone(),
                    confidence: Confidence::Inferred,
                    source_span: SourceSpan::from_node(
                        rel.to_string(),
                        route.decl_node,
                        "hono_zod_inline_validator",
                    ),
                    extraction_reason: "hono_zod_inline_validator".to_string(),
                }));
                SchemaRefFact::Ref { name }
            }
        };
        refs.insert(target.clone(), schema_ref);
    }
    refs
}

/// Deterministic component name for an anonymous validator shape:
/// GET `/items/:itemId` with target `param` becomes `GetItemsItemIdParam`.
fn inline_validator_component_name(method: &str, path: &str, target: &str) -> String {
    fn push_pascal(segment: &str, name: &mut String) {
        let chars: Vec<char> = segment
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .collect();
        if let Some(first) = chars.first() {
            name.extend(first.to_uppercase());
            name.extend(chars[1..].iter().copied());
        }
    }
    let mut name = String::new();
    push_pascal(method, &mut name);
    for segment in path.split('/').filter(|s| !s.is_empty()) {
        push_pascal(segment, &mut name);
    }
    push_pascal(target, &mut name);
    name
}

// ---------------------------------------------------------------------------
// App registry (basePath / route mounts)
// ---------------------------------------------------------------------------

/// Resolves an expression down to the root of a Hono app chain.
enum AppRoot {
    /// A named app variable (e.g. `app` in `app.get(...)`).
    Variable(String),
    /// An anonymous `new Hono()...` chain.
    Anonymous,
}

/// Descends a call/new expression chain to its root, collecting any
/// `basePath(...)` arguments encountered from the innermost outward.
fn resolve_app_root(value: Node, source: &str, base_paths: &mut Vec<String>) -> Option<AppRoot> {
    match value.kind() {
        "new_expression" => is_new_hono(value, source).then_some(AppRoot::Anonymous),
        "call_expression" => {
            let function = value.child_by_field_name("function")?;
            if function.kind() != "member_expression" {
                return None;
            }
            let property = function.child_by_field_name("property")?;
            if property.kind() != "property_identifier" {
                return None;
            }
            let object = function.child_by_field_name("object")?;
            let root = resolve_app_root(object, source, base_paths)?;
            if node_text(source, property) == "basePath"
                && let Some(args) = value.child_by_field_name("arguments")
                && let Some(prefix) = first_string_literal(args, source)
            {
                base_paths.push(prefix);
            }
            Some(root)
        }
        "identifier" => Some(AppRoot::Variable(node_text(source, value).to_string())),
        _ => None,
    }
}

fn is_new_hono(node: Node, source: &str) -> bool {
    if node.kind() != "new_expression" {
        return false;
    }
    node.child_by_field_name("constructor")
        .is_some_and(|ctor| ctor.kind() == "identifier" && node_text(source, ctor) == "Hono")
}

fn first_string_literal(args: Node, source: &str) -> Option<String> {
    match first_argument(args, source)? {
        ArgValue::String(value) => Some(value),
        _ => None,
    }
}

/// Content of a plain string-literal node.
fn string_literal(node: Node, source: &str) -> Option<String> {
    if node.kind() == "string" {
        string_content(node, source)
    } else {
        None
    }
}

/// Folds a chain of `basePath` prefixes onto a base prefix, left to right.
fn compose_prefixes(base: String, base_paths: &[String]) -> String {
    let mut composed = base;
    for path in base_paths {
        composed = join_paths(&composed, path);
    }
    composed
}

/// Collects every Hono app variable and composes mount/basePath prefixes to a
/// fixed point. The returned map holds the fully composed prefix per variable.
/// Mounts may reference apps exported from other parsed files through the
/// module graph.
fn build_app_prefixes(files: &[&ParsedFile], graph: &ModuleGraph) -> BTreeMap<String, String> {
    // Prefix each app variable owns on its own (basePath initializers and
    // aliases); mount composition never modifies these.
    let mut own_bases: BTreeMap<String, String> = BTreeMap::new();
    let mut prefixes: BTreeMap<String, String> = BTreeMap::new();
    let mut mounts: Vec<MountSpec> = Vec::new();

    for file in files {
        let source = &file.source;
        let rel = file.source_file.relative_path.clone();
        for_each_node(file, |node| match node.kind() {
            "variable_declarator" => {
                let (Some(name), Some(value)) = (
                    node.child_by_field_name("name"),
                    node.child_by_field_name("value"),
                ) else {
                    return;
                };
                if name.kind() != "identifier" {
                    return;
                }
                let name = node_text(source, name).to_string();
                let mut base_paths = Vec::new();
                match resolve_app_root(value, source, &mut base_paths) {
                    Some(AppRoot::Anonymous) => {
                        let base = compose_prefixes(String::new(), &base_paths);
                        own_bases.insert(name.clone(), base.clone());
                        prefixes.insert(name, base);
                    }
                    Some(AppRoot::Variable(root)) => {
                        // Only alias known apps; arbitrary call results are not
                        // Hono apps.
                        if let Some(base) = resolve_app_name(&root, &rel, &prefixes, graph) {
                            let base = compose_prefixes(base, &base_paths);
                            own_bases.insert(name.clone(), base.clone());
                            prefixes.insert(name, base);
                        }
                    }
                    None => {}
                }
            }
            "call_expression" => {
                if let Some(mount) = as_route_mount(node, source, &rel) {
                    mounts.push(mount);
                }
            }
            _ => {}
        });
    }

    // Compose mount chains until stable: parent prefix + mount prefix + the
    // child's own base.
    for _ in 0..16 {
        let mut changed = false;
        for mount in mounts.iter() {
            let (Some(parent), Some(child)) = (
                resolve_app_name(&mount.parent, &mount.parent_rel, &prefixes, graph),
                resolve_app_name(&mount.child, &mount.child_rel, &prefixes, graph),
            ) else {
                continue;
            };
            if let Some(base) = prefixes.get(&parent) {
                let mounted = join_paths(base, &mount.prefix);
                let child_base = own_bases.get(&child).cloned().unwrap_or_default();
                let composed = join_paths(&mounted, &child_base);
                if prefixes.get(&child) != Some(&composed) {
                    prefixes.insert(child, composed);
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

/// Resolves an identifier to a known Hono app variable name, following one
/// import hop through the module graph when it is not a local variable.
fn resolve_app_name(
    ident: &str,
    rel: &str,
    prefixes: &BTreeMap<String, String>,
    graph: &ModuleGraph,
) -> Option<String> {
    if prefixes.contains_key(ident) {
        return Some(ident.to_string());
    }
    let canonical = graph.resolve_import(rel, ident)?;
    prefixes.contains_key(&canonical).then_some(canonical)
}

/// A `parent.route('/prefix', child)` registration awaiting prefix
/// composition. Parent and child are kept as raw identifiers plus their file
/// so cross-file imports can be resolved later.
struct MountSpec {
    parent: String,
    parent_rel: String,
    prefix: String,
    child: String,
    child_rel: String,
}

/// Recognizes `parent.route('/prefix', child)` and `parent.route(child)`
/// registrations syntactically; app resolution happens during composition.
fn as_route_mount(node: Node, source: &str, rel: &str) -> Option<MountSpec> {
    let function = node.child_by_field_name("function")?;
    if function.kind() != "member_expression" {
        return None;
    }
    let property = function.child_by_field_name("property")?;
    if property.kind() != "property_identifier" || node_text(source, property) != "route" {
        return None;
    }
    let object = function.child_by_field_name("object")?;
    if object.kind() != "identifier" {
        return None;
    }
    let parent = node_text(source, object).to_string();

    let args = node.child_by_field_name("arguments")?;
    let all = real_arguments(args);
    match all.as_slice() {
        [first] => {
            // `app.route(child)` mounts at the root.
            if first.kind() == "identifier" {
                Some(MountSpec {
                    parent,
                    parent_rel: rel.to_string(),
                    prefix: "/".to_string(),
                    child: node_text(source, *first).to_string(),
                    child_rel: rel.to_string(),
                })
            } else {
                None
            }
        }
        [first, second, ..] => {
            let prefix = string_literal(*first, source)?;
            if second.kind() != "identifier" {
                return None;
            }
            Some(MountSpec {
                parent,
                parent_rel: rel.to_string(),
                prefix,
                child: node_text(source, *second).to_string(),
                child_rel: rel.to_string(),
            })
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Middleware evidence (`app.use(...)`)
// ---------------------------------------------------------------------------

struct MiddlewareEvidence {
    name: String,
    span: SourceSpan,
    /// Literal scope path from `app.use('/x', mw)`; `None` applies to every
    /// route of the app.
    scope: Option<String>,
}

/// Collects `app.use(...)` registrations for every known Hono app variable.
/// A leading literal path scopes the middleware to routes under that path.
/// Mount-style uses (`app.use('/x', subApp)`) are excluded.
fn build_app_middlewares(
    files: &[&ParsedFile],
    apps: &BTreeMap<String, String>,
) -> BTreeMap<String, Vec<MiddlewareEvidence>> {
    let mut collected: BTreeMap<String, Vec<(usize, MiddlewareEvidence)>> = BTreeMap::new();

    for file in files {
        let source = &file.source;
        let rel = file.source_file.relative_path.clone();
        for_each_node(file, |node| {
            if node.kind() != "call_expression" {
                return;
            }
            let Some(function) = node.child_by_field_name("function") else {
                return;
            };
            if function.kind() != "member_expression" {
                return;
            }
            let Some(property) = function.child_by_field_name("property") else {
                return;
            };
            if property.kind() != "property_identifier" || node_text(source, property) != "use" {
                return;
            }
            let Some(object) = function.child_by_field_name("object") else {
                return;
            };
            if object.kind() != "identifier" {
                return;
            }
            let app = node_text(source, object).to_string();
            if !apps.contains_key(&app) {
                return;
            }
            let Some(args_node) = node.child_by_field_name("arguments") else {
                return;
            };
            let all = real_arguments(args_node);
            let mut scope: Option<String> = None;
            let mut start = 0;
            if let Some(first) = all.first()
                && let Some(path) = string_literal(*first, source)
                && path.starts_with('/')
            {
                scope = Some(path);
                start = 1;
            }
            for arg in &all[start..] {
                let name = match arg.kind() {
                    "identifier" => node_text(source, *arg).to_string(),
                    "arrow_function" | "function" | "function_expression" => {
                        format!(
                            "<anonymous:{}>",
                            SourceSpan::from_node(String::new(), *arg, "").start_line
                        )
                    }
                    _ => continue,
                };
                // Mount-style use of another known app is not middleware.
                if arg.kind() == "identifier" && apps.contains_key(&name) {
                    continue;
                }
                let span = SourceSpan::from_node(rel.clone(), *arg, "hono_app_middleware");
                collected.entry(app.clone()).or_default().push((
                    arg.start_byte(),
                    MiddlewareEvidence {
                        name,
                        span,
                        scope: scope.clone(),
                    },
                ));
            }
        });
    }

    collected
        .into_iter()
        .map(|(app, mut list)| {
            list.sort_by_key(|(byte, _)| *byte);
            (app, list.into_iter().map(|(_, ev)| ev).collect())
        })
        .collect()
}
/// Emits the `app.use(...)` middleware registrations that apply to a route's
/// own app and fall inside the route's app-relative path scope. Returns the
/// next middleware order index.
fn emit_router_middlewares(
    app: &str,
    app_path: &str,
    route_id: &str,
    middlewares: &BTreeMap<String, Vec<MiddlewareEvidence>>,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
) -> usize {
    let Some(evidence) = middlewares.get(app) else {
        return 0;
    };
    let applicable: Vec<&MiddlewareEvidence> = evidence
        .iter()
        .filter(|entry| middleware_in_scope(&entry.scope, app_path))
        .collect();
    for (order, entry) in applicable.iter().enumerate() {
        facts.push(ExtractionFact::Middleware(MiddlewareFact {
            schema_version: 1,
            id: allocator.next_id("middleware"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            router: app.to_string(),
            middleware: entry.name.clone(),
            order,
            confidence: Confidence::Inferred,
            source_span: entry.span.clone(),
            extraction_reason: "hono_router_middleware".to_string(),
        }));
    }
    applicable.len()
}

/// Hono scope semantics: a middleware registered for `/x` runs for `/x`
/// itself and every deeper path. `None` (or `/`) matches everything.
fn middleware_in_scope(scope: &Option<String>, app_path: &str) -> bool {
    match scope {
        None => true,
        Some(s) if s == "/" => true,
        Some(s) => app_path == s || app_path.starts_with(&format!("{}/", s)),
    }
}

// ---------------------------------------------------------------------------
// Security promotion (auth-hinted middleware)
// ---------------------------------------------------------------------------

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
/// middleware. The scheme is HTTP bearer/JWT and the scheme name is the
/// middleware identifier itself, so each promoting middleware becomes its own
/// OpenAPI security scheme.
fn push_middleware_security(
    middleware: &str,
    span: &SourceSpan,
    route_id: &str,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
) {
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
        extraction_reason: "hono_middleware_auth_hint".to_string(),
    }));
    facts.push(ExtractionFact::Security(SecurityFact {
        schema_version: 1,
        id: allocator.next_id("security"),
        adapter_id: ADAPTER_ID.to_string(),
        route_id: route_id.to_string(),
        scheme_name: middleware.to_string(),
        scheme: SecuritySchemeFact::Http {
            scheme: "bearer".to_string(),
            bearer_format: Some("JWT".to_string()),
        },
        metadata: None,
        confidence: Confidence::Inferred,
        source_span: span.clone(),
        extraction_reason: "hono_middleware_auth_hint".to_string(),
    }));
}

// ---------------------------------------------------------------------------
// Per-file route + sub-fact extraction
// ---------------------------------------------------------------------------

struct DetectedRoute<'a> {
    method: String,
    /// Fully composed path (app prefix + mount prefixes + raw path).
    raw_path: String,
    /// Path relative to the owning app, used for middleware scope matching.
    app_path: String,
    router: String,
    handler: String,
    handler_node: Node<'a>,
    decl_node: Node<'a>,
    middlewares: Vec<(String, Node<'a>)>,
}

enum PathSpec<'a> {
    Literal(String),
    Unsupported(Node<'a>, &'static str),
}

#[allow(clippy::too_many_arguments)]
fn extract_file(
    file: &ParsedFile,
    prefixes: &BTreeMap<String, String>,
    middlewares: &BTreeMap<String, Vec<MiddlewareEvidence>>,
    graph: &ModuleGraph,
    schema_names: &BTreeSet<String>,
    component_names: &mut BTreeSet<String>,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let source = &file.source;
    let rel = file.source_file.relative_path.clone();

    let file_decls = collect_file_type_decls(file);
    let mut routes: Vec<DetectedRoute> = Vec::new();
    for_each_node(file, |node| {
        if node.kind() != "call_expression" {
            return;
        }
        classify_call(
            node,
            source,
            prefixes,
            graph,
            &rel,
            &mut routes,
            diagnostics,
        );
    });
    routes.sort_by_key(|r| r.decl_node.start_byte());

    for route in routes {
        let normalized = normalize_path(&route.raw_path);
        let handler_doc = named_handler_doc(file, route.handler_node, source);
        let validators = route_validators(route.decl_node, source, &file_decls, schema_names);
        let validator_refs = emit_validator_components(
            &route,
            &normalized,
            &validators,
            component_names,
            &rel,
            allocator,
            facts,
        );

        for method in expand_method(&route.method) {
            let id = allocator.next_id("route");
            facts.push(ExtractionFact::Route(RouteFact {
                schema_version: 1,
                id: id.clone(),
                adapter_id: ADAPTER_ID.to_string(),
                method: method.to_string(),
                path: normalized.path.clone(),
                handler: route.handler.clone(),
                confidence: Confidence::Exact,
                source_span: SourceSpan::from_node(rel.clone(), route.decl_node, "hono_route"),
                extraction_reason: "hono_route".to_string(),
            }));
            if let Some((comment, text)) = &handler_doc {
                facts.push(ExtractionFact::Description(DescriptionFact {
                    schema_version: 1,
                    id: allocator.next_id("description"),
                    adapter_id: ADAPTER_ID.to_string(),
                    route_id: id.clone(),
                    text: text.clone(),
                    source_span: SourceSpan::from_node(rel.clone(), *comment, "hono_doc_comment"),
                    extraction_reason: "hono_doc_comment".to_string(),
                }));
            }
            emit_sub_facts(
                file,
                &route,
                &normalized,
                &id,
                &validators,
                &validator_refs,
                schema_names,
                allocator,
                facts,
            );
            let mut order = emit_router_middlewares(
                &route.router,
                &route.app_path,
                &id,
                middlewares,
                allocator,
                facts,
            );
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
                    source_span: SourceSpan::from_node(
                        rel.clone(),
                        *node,
                        "hono_handler_middleware",
                    ),
                    extraction_reason: "hono_handler_middleware".to_string(),
                }));
                order += 1;
            }
            // Security promotion: middleware whose identifier hints at
            // authentication promotes the route to a bearer security
            // requirement (mirrors typescript/express).
            let mut auth_middleware: Vec<(String, SourceSpan)> = Vec::new();
            if let Some(evidence) = middlewares.get(&route.router) {
                for entry in evidence {
                    if middleware_in_scope(&entry.scope, &route.app_path)
                        && middleware_has_auth_hint(&entry.name)
                    {
                        auth_middleware.push((entry.name.clone(), entry.span.clone()));
                    }
                }
            }
            for (name, node) in &route.middlewares {
                if middleware_has_auth_hint(name) {
                    auth_middleware.push((
                        name.clone(),
                        SourceSpan::from_node(rel.clone(), *node, "hono_handler_middleware"),
                    ));
                }
            }
            for (name, span) in auth_middleware {
                push_middleware_security(&name, &span, &id, allocator, facts);
            }
        }
    }
}

/// Expands `all` into the standard verb set; single verbs pass through.
fn expand_method(method: &str) -> Vec<&'static str> {
    if method == "all" {
        ALL_METHOD_EXPANSION.to_vec()
    } else {
        SINGLE_METHODS
            .iter()
            .copied()
            .filter(|m| *m == method)
            .collect()
    }
}

#[allow(clippy::too_many_arguments)]
fn classify_call<'a>(
    node: Node<'a>,
    source: &'a str,
    prefixes: &BTreeMap<String, String>,
    graph: &ModuleGraph,
    rel: &str,
    routes: &mut Vec<DetectedRoute<'a>>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let Some(function) = node.child_by_field_name("function") else {
        return;
    };
    if function.kind() != "member_expression" {
        return;
    }
    let Some(property) = function.child_by_field_name("property") else {
        return;
    };
    if property.kind() != "property_identifier" {
        return;
    }
    let prop = node_text(source, property);
    if !SINGLE_METHODS.contains(&prop) && prop != "all" && prop != "on" {
        return;
    }

    let Some(object) = function.child_by_field_name("object") else {
        return;
    };

    // Resolve the app this call targets; unknown receivers are ignored (they
    // may be unrelated objects such as Map.get). Imported apps resolve through
    // the module graph. basePath links inside the call chain itself compose on
    // top of the app's registered prefix.
    let mut chain_bases = Vec::new();
    let (router, prefix) = match resolve_app_root(object, source, &mut chain_bases) {
        Some(AppRoot::Variable(name)) => {
            let Some(router) = resolve_app_name(&name, rel, prefixes, graph) else {
                return;
            };
            let base = prefixes.get(&router).cloned().unwrap_or_default();
            let prefix = compose_prefixes(base, &chain_bases);
            (router, prefix)
        }
        Some(AppRoot::Anonymous) => (String::new(), compose_prefixes(String::new(), &chain_bases)),
        None => return,
    };

    let args = match node.child_by_field_name("arguments") {
        Some(a) => a,
        None => return,
    };

    if prop == "on" {
        classify_on_call(
            node,
            args,
            source,
            &router,
            &prefix,
            rel,
            routes,
            diagnostics,
        );
    } else {
        let Some(path_arg) = real_arguments(args).first().copied() else {
            return;
        };
        match classify_path(path_arg, source) {
            PathSpec::Literal(raw) => {
                push_route(routes, prop.to_string(), router, raw, prefix, node, source)
            }
            PathSpec::Unsupported(bad, kind) => {
                diagnostics.push(unsupported_path_diagnostic(rel, bad, kind));
            }
        }
    }
}

/// Handles `app.on(method|methods[], path|paths[], handler)`, expanding each
/// standard method against each literal path. Non-standard methods emit
/// `CHARTE_RS_HONO_CUSTOM_METHOD`.
#[allow(clippy::too_many_arguments)]
fn classify_on_call<'a>(
    decl_node: Node<'a>,
    args: Node,
    source: &'a str,
    router: &str,
    prefix: &str,
    rel: &str,
    routes: &mut Vec<DetectedRoute<'a>>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let all_args = real_arguments(args);
    let (Some(method_spec), Some(path_spec)) =
        (all_args.first().copied(), all_args.get(1).copied())
    else {
        return;
    };
    let mut methods: Vec<String> = Vec::new();
    match method_spec.kind() {
        "string" => {
            if let Some(value) = string_literal(method_spec, source) {
                methods.push(value);
            }
        }
        "array" => {
            for element in real_arguments(method_spec) {
                if let Some(value) = string_literal(element, source) {
                    methods.push(value);
                }
            }
        }
        _ => {}
    }

    let mut paths: Vec<String> = Vec::new();
    match path_spec.kind() {
        "string" | "template_string" => match classify_path(path_spec, source) {
            PathSpec::Literal(raw) => paths.push(raw),
            PathSpec::Unsupported(bad, kind) => {
                diagnostics.push(unsupported_path_diagnostic(rel, bad, kind));
            }
        },
        "array" => {
            for element in real_arguments(path_spec) {
                match classify_path(element, source) {
                    PathSpec::Literal(raw) => paths.push(raw),
                    PathSpec::Unsupported(bad, kind) => {
                        diagnostics.push(unsupported_path_diagnostic(rel, bad, kind));
                    }
                }
            }
        }
        _ => {
            diagnostics.push(unsupported_path_diagnostic(rel, path_spec, "dynamic"));
        }
    }

    for method in methods {
        let lower = method.to_ascii_lowercase();
        if !ALL_METHOD_EXPANSION.contains(&lower.as_str()) {
            diagnostics.push(Diagnostic::warning(
                "CHARTE_RS_HONO_CUSTOM_METHOD",
                format!(
                    "Custom HTTP method `{method}` registered via app.on cannot be \
                     represented in OpenAPI; it was skipped."
                ),
                Some(ADAPTER_ID.to_string()),
                Some(SourceSpan::from_node(
                    rel,
                    method_spec,
                    "hono_custom_method",
                )),
            ));
            continue;
        }
        for path in &paths {
            push_route(
                routes,
                lower.clone(),
                router.to_string(),
                path.clone(),
                prefix.to_string(),
                decl_node,
                source,
            );
        }
    }
}

fn push_route<'a>(
    routes: &mut Vec<DetectedRoute<'a>>,
    method: String,
    router: String,
    app_path: String,
    prefix: String,
    decl_node: Node<'a>,
    source: &'a str,
) {
    let raw_path = join_paths(&prefix, &app_path);
    let (handler_name, handler_node, middlewares) = route_handler(decl_node, source);
    let handler = if handler_name.is_empty() {
        anonymous_handler_name(&method, &raw_path)
    } else {
        handler_name
    };
    routes.push(DetectedRoute {
        method,
        raw_path,
        app_path,
        router,
        handler,
        handler_node,
        decl_node,
        middlewares,
    });
}

/// Picks the final non-literal argument as the handler; earlier identifier
/// arguments become per-route middleware evidence.
fn route_handler<'a>(
    decl_node: Node<'a>,
    source: &'a str,
) -> (String, Node<'a>, Vec<(String, Node<'a>)>) {
    let Some(args) = decl_node.child_by_field_name("arguments") else {
        return (String::new(), decl_node, Vec::new());
    };
    let mut entries: Vec<(String, Node)> = Vec::new();
    for arg in real_arguments(args) {
        match arg.kind() {
            "identifier" => entries.push((node_text(source, arg).to_string(), arg)),
            "arrow_function" | "function" | "function_expression" => {
                entries.push((String::new(), arg))
            }
            _ => {}
        }
    }
    let Some((handler_name, handler_node)) = entries.pop() else {
        return (String::new(), decl_node, Vec::new());
    };
    let middlewares = entries
        .into_iter()
        .filter(|(name, _)| !name.is_empty())
        .collect();
    (handler_name, handler_node, middlewares)
}

/// Resolves a named handler reference to the documentation attached to its
/// local declaration. Only handlers that are identifiers naming a function
/// declaration or a `const` arrow/function defined in the same file qualify;
/// anonymous inline handlers and imports yield `None`.
fn named_handler_doc<'a>(
    file: &'a ParsedFile,
    handler: Node<'a>,
    source: &'a str,
) -> Option<(Node<'a>, String)> {
    if handler.kind() != "identifier" {
        return None;
    }
    let name = node_text(source, handler);
    let mut decl: Option<Node<'a>> = None;
    for_each_node(file, |node| {
        if decl.is_some() {
            return;
        }
        let is_match = match node.kind() {
            "function_declaration" | "generator_function_declaration" => node
                .child_by_field_name("name")
                .map(|id| node_text(source, id) == name)
                .unwrap_or(false),
            "lexical_declaration" => {
                let mut cursor = node.walk();
                node.children(&mut cursor).any(|child| {
                    child.kind() == "variable_declarator"
                        && child
                            .child_by_field_name("name")
                            .map(|n| node_text(source, n) == name)
                            .unwrap_or(false)
                        && child.child_by_field_name("value").is_some_and(|value| {
                            matches!(
                                value.kind(),
                                "arrow_function" | "function" | "function_expression"
                            )
                        })
                })
            }
            _ => false,
        };
        if is_match {
            decl = Some(node);
        }
    });
    let decl = decl?;
    doc_comment_text(decl, source)
}

/// Collects the contiguous comment block directly above a declaration and
/// reduces it to a one-line description: comment markers are stripped, each
/// line trimmed, empty lines dropped, and remaining lines joined with
/// spaces. Returns the top-most comment node alongside the text so the fact
/// can point at its source.
fn doc_comment_text<'a>(mut node: Node<'a>, source: &'a str) -> Option<(Node<'a>, String)> {
    let mut comments: Vec<Node<'a>> = Vec::new();
    while let Some(prev) = node.prev_sibling().filter(|p| p.kind() == "comment") {
        let gap = &source[prev.end_byte()..node.start_byte()];
        if gap.matches('\n').count() > 1 {
            break;
        }
        comments.push(prev);
        node = prev;
    }
    let first = *comments.first()?;
    let text = comments
        .iter()
        .rev()
        .filter_map(|comment| comment_line_text(source, *comment))
        .collect::<Vec<_>>()
        .join(" ");
    (!text.is_empty()).then_some((first, text))
}

/// Marker-stripped content of one comment node: leading `//`, `///`, `/**`,
/// `*`, and `#` markers plus trailing `*/` are removed and each line is
/// trimmed; the surviving lines join with spaces.
fn comment_line_text(source: &str, comment: Node) -> Option<String> {
    let raw = node_text(source, comment);
    let mut parts: Vec<&str> = Vec::new();
    for line in raw.lines() {
        let mut line = line.trim();
        if let Some(rest) = line.strip_suffix("*/") {
            line = rest.trim_end();
        }
        loop {
            let stripped = ["///", "//", "/*", "*", "#"]
                .iter()
                .find_map(|marker| line.strip_prefix(marker));
            match stripped {
                Some(rest) => line = rest.trim_start(),
                None => break,
            }
        }
        let line = line.trim();
        if !line.is_empty() {
            parts.push(line);
        }
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// Classifies a path argument: literal strings/templates become routes,
/// wildcard-heavy literals, arrays, and dynamic expressions are rejected with
/// a diagnostic category.
fn classify_path<'a>(node: Node<'a>, source: &str) -> PathSpec<'a> {
    match node.kind() {
        "string" => match string_literal(node, source) {
            Some(path) if path.starts_with('/') => {
                if path.contains('*') {
                    PathSpec::Unsupported(node, "wildcard")
                } else {
                    PathSpec::Literal(path)
                }
            }
            _ => PathSpec::Unsupported(node, "dynamic"),
        },
        "template_string" => {
            if has_template_substitution(node) {
                PathSpec::Unsupported(node, "dynamic")
            } else {
                match template_literal(node, source) {
                    Some(path) if path.starts_with('/') => {
                        if path.contains('*') {
                            PathSpec::Unsupported(node, "wildcard")
                        } else {
                            PathSpec::Literal(path)
                        }
                    }
                    _ => PathSpec::Unsupported(node, "dynamic"),
                }
            }
        }
        "array" => PathSpec::Unsupported(node, "array"),
        _ => PathSpec::Unsupported(node, "dynamic"),
    }
}

/// Wildcard-heavy or otherwise unmappable path forms share one diagnostic code.
fn unsupported_path_diagnostic(rel: &str, node: Node, kind: &str) -> Diagnostic {
    let message = match kind {
        "wildcard" => "Hono wildcard-heavy route path cannot be mapped cleanly to an \
                       OpenAPI path template; the route was skipped."
            .to_string(),
        "array" => "Hono route path arrays are not supported outside app.on expansions; the \
             route was skipped."
            .to_string(),
        _ => "Hono dynamic (non-literal) route path cannot be resolved locally; the \
              route was skipped."
            .to_string(),
    };
    Diagnostic::warning(
        "CHARTE_RS_HONO_UNSUPPORTED_PATH",
        message,
        Some(ADAPTER_ID.to_string()),
        Some(SourceSpan::from_node(rel, node, "hono_unsupported_path")),
    )
}

// ---------------------------------------------------------------------------
// Path normalization (:name, :name?, :name{regex})
// ---------------------------------------------------------------------------

struct PathParam {
    name: String,
    pattern: Option<String>,
    optional: bool,
}

struct NormalizedPath {
    path: String,
    params: Vec<PathParam>,
}

/// Normalizes a raw Hono path to an OpenAPI template:
/// `/posts/:id` → `/posts/{id}`, `/:type?` → `/{type}` (optional),
/// `/:date{[0-9]+}` → `/{date}` with the regex kept as pattern evidence.
fn normalize_path(raw: &str) -> NormalizedPath {
    let mut out = String::with_capacity(raw.len());
    let mut params: Vec<PathParam> = Vec::new();
    let chars: Vec<char> = raw.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        if chars[i] == ':' {
            let mut name = String::new();
            i += 1;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                name.push(chars[i]);
                i += 1;
            }
            if name.is_empty() {
                out.push(':');
                continue;
            }
            let mut pattern: Option<String> = None;
            if i < chars.len() && chars[i] == '{' {
                let start = i + 1;
                let mut end = start;
                while end < chars.len() && chars[end] != '}' {
                    end += 1;
                }
                if end < chars.len() {
                    pattern = Some(chars[start..end].iter().collect());
                    i = end + 1;
                }
            }
            let mut optional = false;
            if i < chars.len() && chars[i] == '?' {
                optional = true;
                i += 1;
            }
            params.push(PathParam {
                name: name.clone(),
                pattern,
                optional,
            });
            out.push('{');
            out.push_str(&name);
            out.push('}');
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }

    NormalizedPath { path: out, params }
}

// ---------------------------------------------------------------------------
// Sub-fact extraction (params, request signals, responses)
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn emit_sub_facts(
    file: &ParsedFile,
    route: &DetectedRoute,
    normalized: &NormalizedPath,
    route_id: &str,
    validators: &BTreeMap<String, ValidatorShape>,
    validator_refs: &BTreeMap<String, SchemaRefFact>,
    schema_names: &BTreeSet<String>,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
) {
    let source = &file.source;
    let rel = file.source_file.relative_path.clone();

    let string_schema = || SchemaRefFact::Inline {
        schema: SchemaFactShape::Primitive {
            name: "string".to_string(),
            format: None,
        },
    };

    // Path parameters from the declared path tokens.
    for param in &normalized.params {
        facts.push(ExtractionFact::Parameter(ParameterFact {
            schema_version: 1,
            id: allocator.next_id("parameter"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            handler: route.handler.clone(),
            name: param.name.clone(),
            location: ParameterLocation::Path,
            required: !param.optional,
            schema: string_schema(),
            confidence: Confidence::Exact,
            source_span: SourceSpan::from_node(rel.clone(), route.decl_node, "hono_path_param"),
            extraction_reason: if param.optional {
                "hono_optional_path_token".to_string()
            } else {
                "hono_path_token".to_string()
            },
        }));
        if let Some(pattern) = &param.pattern {
            facts.push(ExtractionFact::RouteConstraint(RouteConstraintFact {
                schema_version: 1,
                id: allocator.next_id("route-constraint"),
                adapter_id: ADAPTER_ID.to_string(),
                route_id: route_id.to_string(),
                constraint: RouteConstraintKind::PathPattern {
                    name: param.name.clone(),
                    pattern: pattern.clone(),
                },
                confidence: Confidence::Exact,
                source_span: SourceSpan::from_node(
                    rel.clone(),
                    route.decl_node,
                    "hono_regex_param_constraint",
                ),
                extraction_reason: "hono_regex_constrained_param".to_string(),
            }));
        }
    }

    if route.handler_node.kind() == "identifier" {
        // Named handlers defined elsewhere cannot be scanned locally.
        return;
    }

    let ctx_var = handler_context_var(route.handler_node, source);
    let Some(ctx_var) = ctx_var else {
        return;
    };
    let analysis = analyze_handler(route.handler_node, source, &ctx_var, schema_names);

    for (name, node, reason) in analysis.path_params {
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
            confidence: Confidence::Inferred,
            source_span: SourceSpan::from_node(rel.clone(), node, "hono_ctx_param_access"),
            extraction_reason: reason,
        }));
    }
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
            source_span: SourceSpan::from_node(rel.clone(), node, "hono_query_access"),
            extraction_reason: "c_req_query_access".to_string(),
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
            source_span: SourceSpan::from_node(rel.clone(), node, "hono_header_access"),
            extraction_reason: "c_req_header_access".to_string(),
        }));
    }

    // Validator-backed fields: `c.req.valid('query' | 'param')` with a
    // resolvable same-file zod-style schema contributes its fields.
    for (target, node) in &analysis.valid_targets {
        let Some(shape) = validators.get(target) else {
            continue;
        };
        let location = match target.as_str() {
            "query" => ParameterLocation::Query,
            "param" => ParameterLocation::Path,
            _ => continue,
        };
        let fields = &shape.fields;
        for field in fields {
            facts.push(ExtractionFact::Parameter(ParameterFact {
                schema_version: 1,
                id: allocator.next_id("parameter"),
                adapter_id: ADAPTER_ID.to_string(),
                route_id: route_id.to_string(),
                handler: route.handler.clone(),
                name: field.name.clone(),
                location: location.clone(),
                required: field.required,
                schema: field.schema.clone(),
                confidence: Confidence::Inferred,
                source_span: SourceSpan::from_node(rel.clone(), field.node, "hono_validator_field"),
                extraction_reason: format!("c_req_valid_{target}_fields"),
            }));
        }
        let _ = node;
    }

    if let Some((media_type, node)) = analysis.body {
        // A resolvable `zValidator('json' | 'form', schema)` shape takes
        // precedence over the untyped body default.
        let validated = match media_type {
            "application/json" => validator_refs.get("json"),
            "multipart/form-data" => validator_refs.get("form"),
            _ => None,
        }
        .cloned();
        facts.push(ExtractionFact::RequestBody(RequestBodyFact {
            schema_version: 1,
            id: allocator.next_id("request-body"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            handler: route.handler.clone(),
            media_type: media_type.to_string(),
            schema: validated.unwrap_or_else(|| analysis.json_body_schema.clone()),
            required: false,
            confidence: Confidence::Inferred,
            source_span: SourceSpan::from_node(rel.clone(), node, "hono_request_body"),
            extraction_reason: "c_req_body_access".to_string(),
        }));
    }

    let global_headers: Vec<ResponseHeaderFact> = analysis
        .response_headers
        .iter()
        .map(|(name, value, node)| ResponseHeaderFact {
            name: name.clone(),
            value: value.clone(),
            source_span: SourceSpan::from_node(rel.clone(), *node, "hono_response_header"),
        })
        .collect();

    for call in &analysis.responses {
        let status = call
            .status
            .clone()
            .or_else(|| analysis.status_hint.clone())
            .unwrap_or_else(|| default_status(&call.kind).to_string());
        let media_type = match &call.kind {
            ResponseKind::Json => Some("application/json".to_string()),
            ResponseKind::Text => Some("text/plain".to_string()),
            ResponseKind::Html => Some("text/html".to_string()),
            ResponseKind::Body | ResponseKind::Redirect => None,
        };
        let schema = match call.value_node {
            Some(v) if v.kind() == "identifier" => analysis
                .typed_locals
                .iter()
                .find(|(name, _)| node_text(source, v) == name.as_str())
                .map(|(_, ty)| ts_type_schema(*ty, source, schema_names))
                .unwrap_or_else(|| schema_from_js_value(v, source)),
            Some(v) => schema_from_js_value(v, source),
            None => SchemaRefFact::Unknown,
        };
        let mut headers = global_headers.clone();
        headers.extend(call.headers.clone());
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
            source_span: SourceSpan::from_node(rel.clone(), call.node, "hono_response"),
            extraction_reason: "c_response_call".to_string(),
        }));
    }
}

fn default_status(kind: &ResponseKind) -> &'static str {
    match kind {
        ResponseKind::Redirect => "302",
        _ => "200",
    }
}

fn handler_context_var(handler: Node, source: &str) -> Option<String> {
    let params = handler.child_by_field_name("parameters")?;
    let mut cursor = params.walk();
    for child in params.children(&mut cursor) {
        match child.kind() {
            "required_parameter" | "optional_parameter" => {
                if let Some(pattern) = child.child_by_field_name("pattern")
                    && pattern.kind() == "identifier"
                {
                    return Some(node_text(source, pattern).to_string());
                }
            }
            "identifier" => return Some(node_text(source, child).to_string()),
            _ => {}
        }
    }
    None
}

enum ResponseKind {
    Json,
    Text,
    Html,
    Body,
    Redirect,
}

struct ResponseCall<'a> {
    kind: ResponseKind,
    status: Option<String>,
    value_node: Option<Node<'a>>,
    headers: Vec<ResponseHeaderFact>,
    node: Node<'a>,
}

struct HandlerAnalysis<'a> {
    path_params: Vec<(String, Node<'a>, String)>,
    query_params: Vec<(String, Node<'a>)>,
    header_params: Vec<(String, Node<'a>)>,
    body: Option<(&'static str, Node<'a>)>,
    /// Schema for the body signal when a type is recoverable
    /// (`c.req.json<T>()`); unknown otherwise.
    json_body_schema: SchemaRefFact,
    /// `c.req.valid(target)` targets seen in the handler.
    valid_targets: Vec<(String, Node<'a>)>,
    /// Local variables with recoverable types: explicit annotations and
    /// `await c.req.json<T>()` assignments.
    typed_locals: Vec<(String, Node<'a>)>,
    status_hint: Option<String>,
    response_headers: Vec<(String, Option<String>, Node<'a>)>,
    responses: Vec<ResponseCall<'a>>,
}

fn analyze_handler<'a>(
    handler: Node<'a>,
    source: &'a str,
    ctx: &str,
    schema_names: &BTreeSet<String>,
) -> HandlerAnalysis<'a> {
    let mut path_params: Vec<(String, Node, String)> = Vec::new();
    let mut query_params: Vec<(String, Node)> = Vec::new();
    let mut header_params: Vec<(String, Node)> = Vec::new();
    let mut body: Option<(&'static str, Node)> = None;
    let mut json_body_schema = SchemaRefFact::Unknown;
    let mut valid_targets: Vec<(String, Node)> = Vec::new();
    let mut typed_locals: Vec<(String, Node)> = Vec::new();
    let mut status_hint: Option<String> = None;
    let mut response_headers: Vec<(String, Option<String>, Node)> = Vec::new();
    let mut responses: Vec<ResponseCall> = Vec::new();

    for_each_node_from(handler, |node| {
        // Destructured path params: const { a, b } = c.req.param();
        if node.kind() == "variable_declarator"
            && let (Some(name), Some(value)) = (
                node.child_by_field_name("name"),
                node.child_by_field_name("value"),
            )
        {
            if name.kind() == "object_pattern" && is_req_call(value, source, ctx, "param") {
                collect_pattern_names(name, source, |param_name| {
                    path_params.push((param_name, node, "c_req_param_destructure".to_string()));
                });
            }
            // Typed locals: `const x: T = ...` and
            // `const x = await c.req.json<T>()`.
            if name.kind() == "identifier" {
                if let Some(ty) = declarator_type_annotation(node) {
                    typed_locals.push((node_text(source, name).to_string(), ty));
                } else if let Some(ty) = req_json_type_argument(value, source, ctx) {
                    typed_locals.push((node_text(source, name).to_string(), ty));
                }
            }
        }

        if node.kind() != "call_expression" {
            return;
        }
        let base = call_base(node, source);
        if base.as_deref() != Some(ctx) {
            return;
        }
        let Some(prop) = call_property(node, source) else {
            return;
        };
        let args = node.child_by_field_name("arguments");

        match prop.as_str() {
            "param" if is_req_target(node, source, ctx) => {
                if let Some(args) = args
                    && let Some(ArgValue::String(name)) = first_argument(args, source)
                {
                    path_params.push((name, node, "c_req_param_access".to_string()));
                }
            }
            "query" | "queries" if is_req_target(node, source, ctx) => {
                if let Some(args) = args
                    && let Some(ArgValue::String(name)) = first_argument(args, source)
                {
                    query_params.push((name, node));
                }
            }
            "header" if is_req_target(node, source, ctx) => {
                if let Some(args) = args
                    && let Some(ArgValue::String(name)) = first_argument(args, source)
                {
                    header_params.push((name, node));
                }
            }
            "json" if is_req_target(node, source, ctx) => {
                if body.is_none() {
                    body = Some(("application/json", node));
                    json_body_schema = req_json_type_argument(node, source, ctx)
                        .map(|ty| ts_type_schema(ty, source, schema_names))
                        .unwrap_or(SchemaRefFact::Unknown);
                }
            }
            "parseBody" if is_req_target(node, source, ctx) => {
                if body.is_none() {
                    body = Some(("multipart/form-data", node));
                }
            }
            "valid" if is_req_target(node, source, ctx) => {
                if let Some(args) = args
                    && let Some(ArgValue::String(target)) = first_argument(args, source)
                {
                    match target.as_str() {
                        "json" | "form" => {
                            let media = if target == "json" {
                                "application/json"
                            } else {
                                "multipart/form-data"
                            };
                            if body.is_none() {
                                body = Some((media, node));
                            }
                        }
                        "query" | "param" => {
                            valid_targets.push((target, node));
                        }
                        _ => {}
                    }
                }
            }
            "status" => {
                if let Some(args) = args
                    && let Some(ArgValue::Number(n)) = first_argument(args, source)
                {
                    status_hint = Some(n);
                }
            }
            "header" => {
                if let Some(args) = args {
                    let all = real_arguments(args);
                    if let Some(name_node) = all.first()
                        && let Some(name) = string_literal(*name_node, source)
                    {
                        let literal = all.get(1).and_then(|value| string_literal(*value, source));
                        response_headers.push((name, literal, node));
                    }
                }
            }
            "redirect" => {
                let all = args.map(real_arguments).unwrap_or_default();
                let status = arg_number_at(&all, 1, source);
                let location = all.first().and_then(|n| match arg_value(*n, source) {
                    ArgValue::String(s) => Some(s),
                    _ => None,
                });
                let mut headers = Vec::new();
                if let Some(location) = location {
                    headers.push(ResponseHeaderFact {
                        name: "Location".to_string(),
                        value: Some(location),
                        source_span: SourceSpan::from_node(
                            String::new(),
                            node,
                            "hono_redirect_location",
                        ),
                    });
                }
                responses.push(ResponseCall {
                    kind: ResponseKind::Redirect,
                    status,
                    value_node: None,
                    headers,
                    node,
                });
            }
            "json" | "text" | "html" | "body" => {
                let kind = match prop.as_str() {
                    "json" => ResponseKind::Json,
                    "text" => ResponseKind::Text,
                    "html" => ResponseKind::Html,
                    _ => ResponseKind::Body,
                };
                let all = args.map(real_arguments).unwrap_or_default();
                let status = arg_number_at(&all, 1, source);
                let mut headers = Vec::new();
                if let Some(headers_obj) = all.get(2)
                    && headers_obj.kind() == "object"
                {
                    collect_object_string_pairs(*headers_obj, source, |name, value| {
                        headers.push(ResponseHeaderFact {
                            name,
                            value: Some(value),
                            source_span: SourceSpan::from_node(
                                String::new(),
                                *headers_obj,
                                "hono_response_headers_arg",
                            ),
                        });
                    });
                }
                let value_node = all.first().copied();
                responses.push(ResponseCall {
                    kind,
                    status,
                    value_node,
                    headers,
                    node,
                });
            }
            _ => {}
        }
    });

    HandlerAnalysis {
        path_params,
        query_params,
        header_params,
        body,
        json_body_schema,
        valid_targets,
        typed_locals,
        status_hint,
        response_headers,
        responses,
    }
}

/// The type node of a `const x: T = ...` declarator, if any.
fn declarator_type_annotation(decl: Node) -> Option<Node> {
    let annotation = decl
        .child_by_field_name("type")
        .filter(|n| n.kind() == "type_annotation")
        .or_else(|| first_named_child_of_kind(decl, "type_annotation"))?;
    first_named_child(annotation)
}

/// Unwraps `await` / parens around an expression.
fn unwrap_value(mut node: Node) -> Node {
    loop {
        match node.kind() {
            "await_expression" | "parenthesized_expression" => {
                node = first_named_child(node).unwrap_or(node);
            }
            _ => return node,
        }
    }
}

/// The `T` of a `c.req.json<T>()` call, when `value` unwraps to one.
fn req_json_type_argument<'a>(value: Node<'a>, source: &str, ctx: &str) -> Option<Node<'a>> {
    let call = unwrap_value(value);
    if !is_req_call(call, source, ctx, "json") {
        return None;
    }
    let type_arguments = first_named_child_of_kind(call, "type_arguments")?;
    first_named_child(type_arguments)
}

/// True when the call target is `<ctx>.req.<method>` (request namespace).
fn is_req_target(call: Node, source: &str, ctx: &str) -> bool {
    let Some(callee) = call_member_callee(call) else {
        return false;
    };
    let Some(object) = callee.child_by_field_name("object") else {
        return false;
    };
    access_segments(object, source)
        .is_some_and(|segs| segs.len() >= 2 && segs[0] == ctx && segs[1] == "req")
}

/// The member expression a call invokes. Generic calls whose callee is
/// awaited (`await c.req.json<T>()`) nest it inside an `await_expression`.
fn call_member_callee(call: Node) -> Option<Node> {
    let mut cur = call.child_by_field_name("function")?;
    loop {
        match cur.kind() {
            "member_expression" => return Some(cur),
            "await_expression" | "parenthesized_expression" => {
                cur = first_named_child(cur)?;
            }
            _ => return None,
        }
    }
}

fn is_req_call(call: Node, source: &str, ctx: &str, method: &str) -> bool {
    let Some(prop) = call_property(call, source) else {
        return false;
    };
    prop == method && is_req_target(call, source, ctx)
}

fn collect_pattern_names(pattern: Node, source: &str, mut f: impl FnMut(String)) {
    let mut cursor = pattern.walk();
    for child in pattern.children(&mut cursor) {
        match child.kind() {
            "shorthand_property_identifier_pattern" => f(node_text(source, child).to_string()),
            "pair_pattern" => {
                if let Some(key) = child.child_by_field_name("key")
                    && key.kind() == "property_identifier"
                {
                    f(node_text(source, key).to_string());
                }
            }
            "rest_pattern" => {
                if let Some(inner) = child.child_by_field_name("pattern")
                    && inner.kind() == "identifier"
                {
                    f(node_text(source, inner).to_string());
                }
            }
            _ => {}
        }
    }
}

/// Reads literal string key/value pairs out of an object expression.
fn collect_object_string_pairs(object: Node, source: &str, mut f: impl FnMut(String, String)) {
    let mut cursor = object.walk();
    for child in object.children(&mut cursor) {
        if child.kind() != "pair" {
            continue;
        }
        let Some(key) = child.child_by_field_name("key") else {
            continue;
        };
        let name = match key.kind() {
            "property_identifier" => node_text(source, key).to_string(),
            "string" => match string_content(key, source) {
                Some(s) => s,
                None => continue,
            },
            _ => continue,
        };
        let Some(value) = child.child_by_field_name("value") else {
            continue;
        };
        if let Some(text) = string_content(value, source) {
            f(name, text);
        }
    }
}

enum ArgValue {
    String(String),
    Number(String),
    Other,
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
            if let Some(c) = n.child(i) {
                stack.push(c);
            }
        }
    }
}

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

fn call_base(call: Node, source: &str) -> Option<String> {
    let mut cur = call_member_callee(call)?;
    loop {
        match cur.kind() {
            "member_expression" => cur = cur.child_by_field_name("object")?,
            "call_expression" => cur = call_member_callee(cur)?,
            "parenthesized_expression" => cur = real_arguments(cur).into_iter().next()?,
            "identifier" => return Some(node_text(source, cur).to_string()),
            _ => return None,
        }
    }
}

fn call_property(call: Node, source: &str) -> Option<String> {
    let function = call_member_callee(call)?;
    let prop = function.child_by_field_name("property")?;
    if prop.kind() == "property_identifier" {
        return Some(node_text(source, prop).to_string());
    }
    None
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
        if child.is_named() {
            out.push(child);
        }
    }
    out
}

fn first_argument(args: Node, source: &str) -> Option<ArgValue> {
    real_arguments(args)
        .into_iter()
        .next()
        .map(|node| arg_value(node, source))
}

/// Numeric literal at `index` in an argument list, if any.
fn arg_number_at(args: &[Node], index: usize, source: &str) -> Option<String> {
    match args.get(index) {
        Some(node) => match arg_value(*node, source) {
            ArgValue::Number(value) => Some(value),
            _ => None,
        },
        None => None,
    }
}

fn arg_value(node: Node, source: &str) -> ArgValue {
    match node.kind() {
        "string" => match string_content(node, source) {
            Some(s) => ArgValue::String(s),
            None => ArgValue::Other,
        },
        "template_string" if !has_template_substitution(node) => {
            match template_literal(node, source) {
                Some(s) => ArgValue::String(s),
                None => ArgValue::Other,
            }
        }
        "number" => ArgValue::Number(node_text(source, node).to_string()),
        _ => ArgValue::Other,
    }
}
