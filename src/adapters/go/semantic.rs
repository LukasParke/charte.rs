#![allow(dead_code)]

use std::{collections::BTreeMap, path::Path};

use serde::{Deserialize, Serialize};

use crate::{
    adapters::go::helper::run_go_helper,
    adapters::go::index::{GoPackage, StructField, TypeDecl, TypeKind},
    config::GenerateOptions,
    diagnostics::Diagnostic,
    facts::SourceSpan,
};

const ADAPTER_ID: &str = "go/semantic";

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoSemanticProgram {
    pub schema_version: u16,
    #[serde(default)]
    pub packages: Vec<GoSemanticPackage>,
    #[serde(default)]
    pub diagnostics: Vec<GoSemanticDiagnostic>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoSemanticPackage {
    pub import_path: String,
    pub name: String,
    #[serde(default)]
    pub module_path: Option<String>,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub types: Vec<GoSemanticType>,
    #[serde(default)]
    pub symbols: Vec<GoSemanticSymbol>,
    #[serde(default)]
    pub constants: Vec<GoSemanticConst>,
    #[serde(default)]
    pub calls: Vec<GoSemanticCall>,
    #[serde(default)]
    pub route_candidates: Vec<GoSemanticRouteCandidate>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoSemanticType {
    pub name: String,
    pub kind: String,
    pub underlying: String,
    #[serde(default)]
    pub methods: Vec<String>,
    #[serde(default)]
    pub fields: Vec<GoSemanticField>,
    #[serde(default)]
    pub span: Option<GoSemanticSpan>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoSemanticField {
    pub name: String,
    #[serde(rename = "type")]
    pub go_type: String,
    #[serde(default)]
    pub tag: String,
    #[serde(default)]
    pub embedded: bool,
    #[serde(default)]
    pub exported: bool,
    #[serde(default)]
    pub span: Option<GoSemanticSpan>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoSemanticSymbol {
    pub name: String,
    pub kind: String,
    #[serde(default)]
    pub receiver: Option<String>,
    #[serde(default)]
    pub signature: Option<String>,
    #[serde(default)]
    pub parameters: Vec<String>,
    #[serde(default)]
    pub returns: Vec<String>,
    #[serde(default)]
    pub span: Option<GoSemanticSpan>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoSemanticConst {
    pub name: String,
    #[serde(rename = "type")]
    pub go_type: String,
    pub value: String,
    #[serde(default)]
    pub span: Option<GoSemanticSpan>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoSemanticCall {
    pub callee: String,
    #[serde(default)]
    pub receiver_type: Option<String>,
    #[serde(default)]
    pub function: Option<String>,
    #[serde(default)]
    pub arguments: Vec<GoSemanticArgument>,
    #[serde(default)]
    pub result_type: Option<String>,
    #[serde(default)]
    pub span: Option<GoSemanticSpan>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoSemanticArgument {
    pub expression: String,
    #[serde(rename = "type")]
    pub go_type: String,
    #[serde(default)]
    pub constant: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoSemanticRouteCandidate {
    pub framework: String,
    pub api: String,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub methods: Vec<String>,
    #[serde(default)]
    pub handler: Option<String>,
    #[serde(default)]
    pub router_type: Option<String>,
    #[serde(default)]
    pub span: Option<GoSemanticSpan>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoSemanticDiagnostic {
    pub message: String,
    #[serde(default)]
    pub span: Option<GoSemanticSpan>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoSemanticSpan {
    pub file: String,
    pub byte_start: usize,
    pub byte_end: usize,
    pub start_line: usize,
    pub start_column: usize,
    pub end_line: usize,
    pub end_column: usize,
    pub node_kind: String,
}

#[derive(Debug, Default)]
pub struct GoSemanticIndex {
    pub packages: BTreeMap<String, GoSemanticPackage>,
    pub diagnostics: Vec<Diagnostic>,
}

impl GoSemanticIndex {
    pub fn load(root: &Path, options: &GenerateOptions) -> Option<Self> {
        let response = run_go_semantic_helper(root, options)?;
        let program = response.semantic?;
        let diagnostics = program
            .diagnostics
            .iter()
            .map(|diagnostic| {
                Diagnostic::warning(
                    "CHARTE_RS_GO_SEMANTIC_DIAGNOSTIC",
                    diagnostic.message.clone(),
                    Some(ADAPTER_ID.to_string()),
                    diagnostic
                        .span
                        .as_ref()
                        .map(|span| source_span(span, "go_semantic")),
                )
            })
            .collect();
        Some(Self {
            packages: program
                .packages
                .into_iter()
                .map(|package| (package.import_path.clone(), package))
                .collect(),
            diagnostics,
        })
    }

    pub fn merge_schema_types_into(&self, packages: &mut BTreeMap<String, GoPackage>) {
        for semantic_package in self.packages.values() {
            let package = packages
                .entry(semantic_package.import_path.clone())
                .or_insert_with(|| GoPackage {
                    name: semantic_package.name.clone(),
                    import_path: Some(semantic_package.import_path.clone()),
                    directory: semantic_package.import_path.clone(),
                    imports: BTreeMap::new(),
                    functions: BTreeMap::new(),
                    types: BTreeMap::new(),
                    enum_values_by_type: BTreeMap::new(),
                });
            for constant in &semantic_package.constants {
                let Some(type_name) =
                    local_type_name(&constant.go_type, &semantic_package.import_path)
                else {
                    continue;
                };
                if constant.value.is_empty() {
                    continue;
                }
                let values = package.enum_values_by_type.entry(type_name).or_default();
                if !values.contains(&constant.value) {
                    values.push(constant.value.clone());
                }
            }
            for semantic_type in &semantic_package.types {
                let source_span = semantic_type
                    .span
                    .as_ref()
                    .map(|span| source_span(span, "go_semantic_type"))
                    .unwrap_or_else(|| {
                        synthetic_source_span(
                            &semantic_package.import_path,
                            &semantic_type.name,
                            "go_semantic_type",
                        )
                    });
                let existing_kind = package
                    .types
                    .get(&semantic_type.name)
                    .map(|existing| &existing.kind);
                let kind = semantic_type_kind(
                    semantic_type,
                    &source_span,
                    existing_kind,
                    &semantic_package.import_path,
                );
                package
                    .types
                    .entry(semantic_type.name.clone())
                    .and_modify(|existing| existing.kind = kind.clone())
                    .or_insert_with(|| TypeDecl {
                        name: semantic_type.name.clone(),
                        package: semantic_package.name.clone(),
                        package_import_path: Some(semantic_package.import_path.clone()),
                        schema_name: String::new(),
                        kind,
                        source_span,
                    });
            }
        }
    }

    pub fn package(&self, import_path: &str) -> Option<&GoSemanticPackage> {
        self.packages.get(import_path)
    }

    pub fn type_by_name(&self, import_path: &str, name: &str) -> Option<&GoSemanticType> {
        self.package(import_path)?
            .types
            .iter()
            .find(|semantic_type| semantic_type.name == name)
    }

    pub fn symbols_for_file(&self, file: &str) -> Vec<&GoSemanticSymbol> {
        self.packages
            .values()
            .flat_map(|package| &package.symbols)
            .filter(|symbol| span_matches_file(symbol.span.as_ref(), file))
            .collect()
    }

    pub fn calls_for_file(&self, file: &str) -> Vec<&GoSemanticCall> {
        self.packages
            .values()
            .flat_map(|package| &package.calls)
            .filter(|call| span_matches_file(call.span.as_ref(), file))
            .collect()
    }

    pub fn route_candidates_for_file(&self, file: &str) -> Vec<&GoSemanticRouteCandidate> {
        self.packages
            .values()
            .flat_map(|package| &package.route_candidates)
            .filter(|candidate| span_matches_file(candidate.span.as_ref(), file))
            .collect()
    }

    pub fn interface_implementors(
        &self,
        import_path: &str,
        interface_name: &str,
    ) -> Vec<&GoSemanticType> {
        let Some(interface_type) = self.type_by_name(import_path, interface_name) else {
            return Vec::new();
        };
        if interface_type.kind != "interface" || interface_type.methods.is_empty() {
            return Vec::new();
        }
        self.package(import_path)
            .into_iter()
            .flat_map(|package| &package.types)
            .filter(|candidate| candidate.kind == "struct")
            .filter(|candidate| {
                interface_type
                    .methods
                    .iter()
                    .all(|method| candidate.methods.contains(method))
            })
            .collect()
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GoSemanticHelperRequest<'a> {
    dir: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    goos: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    goarch: Option<&'a str>,
    tags: &'a [String],
    patterns: Vec<&'a str>,
    queries: Vec<GoSemanticHelperQuery>,
    emit_semantic: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GoSemanticHelperQuery {
    import_path: String,
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GoSemanticHelperResponse {
    semantic: Option<GoSemanticProgram>,
}

fn run_go_semantic_helper(
    root: &Path,
    options: &GenerateOptions,
) -> Option<GoSemanticHelperResponse> {
    let root = root.canonicalize().ok()?;
    let request = GoSemanticHelperRequest {
        dir: root.to_str()?,
        goos: options.goos.as_deref(),
        goarch: options.goarch.as_deref(),
        tags: &options.go_build_tags,
        patterns: vec!["./..."],
        queries: Vec::new(),
        emit_semantic: true,
    };
    let input = serde_json::to_vec(&request).ok()?;
    let output = run_go_helper(&input)?;
    serde_json::from_slice(&output).ok()
}

fn semantic_type_kind(
    semantic_type: &GoSemanticType,
    source_span: &SourceSpan,
    existing_kind: Option<&TypeKind>,
    current_import_path: &str,
) -> TypeKind {
    match semantic_type.kind.as_str() {
        "struct" => TypeKind::Struct {
            fields: semantic_type
                .fields
                .iter()
                .filter_map(|field| {
                    semantic_struct_field(field, source_span, existing_kind, current_import_path)
                })
                .collect(),
        },
        "interface" => TypeKind::Interface {
            methods: semantic_type.methods.clone(),
        },
        _ => TypeKind::Alias {
            target: normalize_go_type(&semantic_type.underlying, current_import_path),
        },
    }
}

fn span_matches_file(span: Option<&GoSemanticSpan>, file: &str) -> bool {
    let Some(span) = span else {
        return false;
    };
    span.file == file || span.file.ends_with(file)
}

fn semantic_struct_field(
    field: &GoSemanticField,
    parent_span: &SourceSpan,
    existing_kind: Option<&TypeKind>,
    current_import_path: &str,
) -> Option<StructField> {
    if !field.embedded && !field.exported {
        return None;
    }
    let tags = parse_struct_tags((!field.tag.is_empty()).then_some(field.tag.as_str()));
    let (json_name, required) = parse_json_tag_from_tags(&tags, &field.name);
    if json_name.as_deref() == Some("-") {
        return None;
    }
    Some(StructField {
        go_name: field.name.clone(),
        json_name,
        go_type: normalize_go_type(&field.go_type, current_import_path),
        required,
        embedded: field.embedded,
        tags,
        source_span: existing_field_span(existing_kind, &field.name).unwrap_or_else(|| {
            field
                .span
                .as_ref()
                .map(|span| source_span(span, "go_semantic_struct_field"))
                .unwrap_or_else(|| SourceSpan {
                    extraction_reason: "go_semantic_struct_field".to_string(),
                    ..parent_span.clone()
                })
        }),
    })
}

fn existing_field_span(existing_kind: Option<&TypeKind>, field_name: &str) -> Option<SourceSpan> {
    let Some(TypeKind::Struct { fields }) = existing_kind else {
        return None;
    };
    fields
        .iter()
        .find(|field| field.go_name == field_name)
        .map(|field| field.source_span.clone())
}

fn local_type_name(go_type: &str, import_path: &str) -> Option<String> {
    let trimmed = go_type.trim().trim_start_matches('*');
    trimmed
        .strip_prefix(import_path)
        .and_then(|rest| rest.strip_prefix('.'))
        .or_else(|| trimmed.rsplit('.').next())
        .filter(|name| name.chars().next().is_some_and(char::is_uppercase))
        .map(str::to_string)
}

fn normalize_go_type(go_type: &str, current_import_path: &str) -> String {
    let trimmed = go_type.trim();
    if let Some(inner) = trimmed.strip_prefix('*') {
        return format!("*{}", normalize_go_type(inner, current_import_path));
    }
    if let Some(inner) = trimmed.strip_prefix("[]") {
        return format!("[]{}", normalize_go_type(inner, current_import_path));
    }
    if let Some(rest) = trimmed.strip_prefix("map[") {
        if let Some(end) = rest.find(']') {
            return format!(
                "map[{}]{}",
                normalize_go_type(&rest[..end], current_import_path),
                normalize_go_type(&rest[end + 1..], current_import_path)
            );
        }
    }
    if let Some(rest) = trimmed.strip_prefix(current_import_path) {
        if let Some(local_name) = rest.strip_prefix('.') {
            return local_name.to_string();
        }
    }
    if trimmed.contains('/') {
        if let Some((path, name)) = trimmed.rsplit_once('.') {
            let qualifier = path.rsplit('/').next().unwrap_or(path);
            return format!("{qualifier}.{name}");
        }
    }
    trimmed.to_string()
}

fn parse_struct_tags(tag: Option<&str>) -> BTreeMap<String, String> {
    let mut tags = BTreeMap::new();
    let Some(tag) = tag else {
        return tags;
    };

    for part in tag.split_whitespace() {
        let Some((key, value)) = part.split_once(":\"") else {
            continue;
        };
        let Some(value) = value.strip_suffix('"') else {
            continue;
        };
        tags.insert(key.to_string(), value.to_string());
    }

    tags
}

fn parse_json_tag_from_tags(
    tags: &BTreeMap<String, String>,
    go_name: &str,
) -> (Option<String>, bool) {
    let Some(tag) = tags.get("json") else {
        return (Some(lower_first(go_name)), true);
    };

    let mut pieces = tag.split(',');
    let name = pieces.next().map(str::to_string);
    let omitempty = pieces.any(|piece| piece == "omitempty");
    (name, !omitempty)
}

fn lower_first(name: &str) -> String {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    first.to_ascii_lowercase().to_string() + chars.as_str()
}

fn source_span(span: &GoSemanticSpan, reason: &str) -> SourceSpan {
    SourceSpan {
        file: span.file.clone(),
        byte_start: span.byte_start,
        byte_end: span.byte_end,
        start_line: span.start_line,
        start_column: span.start_column,
        end_line: span.end_line,
        end_column: span.end_column,
        node_kind: span.node_kind.clone(),
        extraction_reason: reason.to_string(),
    }
}

fn synthetic_source_span(import_path: &str, name: &str, reason: &str) -> SourceSpan {
    SourceSpan {
        file: format!("go/semantic:{import_path}.{name}"),
        byte_start: 0,
        byte_end: 0,
        start_line: 0,
        start_column: 0,
        end_line: 0,
        end_column: 0,
        node_kind: "go_semantic".to_string(),
        extraction_reason: reason.to_string(),
    }
}
