use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use tree_sitter::Node;

use crate::{
    adapters::go::helper::run_go_helper,
    adapters::go::resolver::GoModuleGraph,
    config::{GenerateOptions, ResolverMode},
    facts::{SourceSpan, node_text},
    parser::go::ParsedGoFile,
    workspace::relative_path,
};

#[derive(Debug, Default)]
pub struct GoIndex {
    pub module_path: Option<String>,
    pub packages: BTreeMap<String, GoPackage>,
    pub file_to_package: BTreeMap<String, String>,
}

impl GoIndex {
    pub fn build(
        root: &Path,
        parsed_files: &[ParsedGoFile],
        options: &GenerateOptions,
        module_graph: &GoModuleGraph,
    ) -> Self {
        let module_path = module_graph
            .module_for_dir(root)
            .map(|module| module.module_path.clone())
            .or_else(|| read_module_path(&root.join("go.mod")));
        let mut packages = BTreeMap::new();
        let mut file_to_package = BTreeMap::new();

        for parsed in parsed_files {
            let package_name =
                parse_package_name(&parsed.source).unwrap_or_else(|| "main".to_string());
            let directory = parsed
                .source_file
                .path
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| root.to_path_buf());
            let directory_key = relative_path(root, &directory);
            let import_path =
                import_path_for(root, &directory, module_graph, module_path.as_deref());
            let package_key = import_path.clone().unwrap_or_else(|| directory_key.clone());
            file_to_package.insert(
                parsed.source_file.relative_path.clone(),
                package_key.clone(),
            );

            let package = packages
                .entry(package_key.clone())
                .or_insert_with(|| GoPackage {
                    name: package_name.clone(),
                    import_path: import_path.clone(),
                    directory: directory_key,
                    imports: BTreeMap::new(),
                    functions: BTreeMap::new(),
                    types: BTreeMap::new(),
                    enum_values_by_type: BTreeMap::new(),
                });

            package.imports.extend(parse_imports(&parsed.source));
            index_file_declarations(parsed, package);
            index_const_enums(&parsed.source, package);
        }

        if matches!(options.resolver_mode, ResolverMode::Resolved) {
            merge_go_type_helper_facts(root, options, &mut packages);
        }
        assign_schema_names(&mut packages);

        Self {
            module_path,
            packages,
            file_to_package,
        }
    }

    pub fn function(&self, name: &str) -> Option<&FunctionDecl> {
        let mut matches = self
            .packages
            .values()
            .filter_map(|package| package.functions.get(name));
        let first = matches.next()?;
        matches.next().is_none().then_some(first)
    }

    pub fn type_by_name(&self, name: &str) -> Option<&TypeDecl> {
        let mut matches = self
            .packages
            .values()
            .filter_map(|package| package.types.get(name));
        let first = matches.next()?;
        matches.next().is_none().then_some(first)
    }

    pub fn package_for_file(&self, relative_path: &str) -> Option<&GoPackage> {
        let key = self.file_to_package.get(relative_path)?;
        self.packages.get(key)
    }

    pub fn refresh_schema_names(&mut self) {
        assign_schema_names(&mut self.packages);
    }

    pub fn resolve_function(
        &self,
        package_key: &str,
        name: &str,
    ) -> SymbolResolution<&FunctionDecl> {
        if let Some(function) = self
            .packages
            .get(package_key)
            .and_then(|package| package.functions.get(name))
        {
            return SymbolResolution::Resolved(function);
        }

        self.resolve_unique_function(name)
    }

    pub fn resolve_type(
        &self,
        package_key: &str,
        qualifier: Option<&str>,
        name: &str,
    ) -> SymbolResolution<&TypeDecl> {
        let Some(package) = self.packages.get(package_key) else {
            return SymbolResolution::Unresolved;
        };

        if let Some(qualifier) = qualifier {
            let Some(import_path) = package.imports.get(qualifier) else {
                return SymbolResolution::Unresolved;
            };
            return self
                .packages
                .get(import_path)
                .and_then(|package| package.types.get(name))
                .map(SymbolResolution::Resolved)
                .unwrap_or(SymbolResolution::Unresolved);
        }

        if let Some(type_decl) = package.types.get(name) {
            return SymbolResolution::Resolved(type_decl);
        }

        self.resolve_unique_type(name)
    }

    fn resolve_unique_function(&self, name: &str) -> SymbolResolution<&FunctionDecl> {
        let matches = self
            .packages
            .values()
            .filter_map(|package| package.functions.get(name))
            .collect::<Vec<_>>();
        match matches.as_slice() {
            [function] => SymbolResolution::Resolved(function),
            [] => SymbolResolution::Unresolved,
            _ => SymbolResolution::Ambiguous,
        }
    }

    fn resolve_unique_type(&self, name: &str) -> SymbolResolution<&TypeDecl> {
        let matches = self
            .packages
            .values()
            .filter_map(|package| package.types.get(name))
            .collect::<Vec<_>>();
        match matches.as_slice() {
            [type_decl] => SymbolResolution::Resolved(type_decl),
            [] => SymbolResolution::Unresolved,
            _ => SymbolResolution::Ambiguous,
        }
    }
}

pub enum SymbolResolution<T> {
    Resolved(T),
    Ambiguous,
    Unresolved,
}

#[derive(Debug)]
pub struct GoPackage {
    pub name: String,
    pub import_path: Option<String>,
    pub directory: String,
    pub imports: BTreeMap<String, String>,
    pub functions: BTreeMap<String, FunctionDecl>,
    pub types: BTreeMap<String, TypeDecl>,
    pub enum_values_by_type: BTreeMap<String, Vec<String>>,
}

#[derive(Clone, Debug)]
pub struct FunctionDecl {
    pub name: String,
    pub receiver_type: Option<String>,
    pub package: String,
    pub package_import_path: Option<String>,
    pub parameter_types: Vec<String>,
    pub return_types: Vec<String>,
    pub source: String,
    pub source_span: SourceSpan,
}

#[derive(Clone, Debug)]
pub struct TypeDecl {
    pub name: String,
    pub package: String,
    pub package_import_path: Option<String>,
    pub schema_name: String,
    pub kind: TypeKind,
    pub source_span: SourceSpan,
}

#[derive(Clone, Debug)]
pub enum TypeKind {
    Struct { fields: Vec<StructField> },
    Interface { methods: Vec<String> },
    Alias { target: String },
}

#[derive(Clone, Debug)]
pub struct StructField {
    pub go_name: String,
    pub json_name: Option<String>,
    pub go_type: String,
    pub required: bool,
    pub embedded: bool,
    pub tags: BTreeMap<String, String>,
    pub source_span: SourceSpan,
}

fn index_file_declarations(parsed: &ParsedGoFile, package: &mut GoPackage) {
    let mut stack = vec![parsed.tree.root_node()];

    while let Some(node) = stack.pop() {
        match node.kind() {
            "function_declaration" | "method_declaration" => {
                if let Some(function) = parse_function_decl(parsed, package, node) {
                    if let Some(receiver_type) = &function.receiver_type {
                        package.functions.insert(
                            format!("{receiver_type}.{}", function.name),
                            function.clone(),
                        );
                    }
                    package.functions.insert(function.name.clone(), function);
                }
            }
            "type_spec" => {
                if let Some(type_decl) = parse_type_decl(parsed, package, node) {
                    package.types.insert(type_decl.name.clone(), type_decl);
                }
            }
            _ => {}
        }

        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            stack.push(child);
        }
    }
}

fn parse_function_decl(
    parsed: &ParsedGoFile,
    package: &GoPackage,
    node: Node<'_>,
) -> Option<FunctionDecl> {
    let source = node_text(&parsed.source, node).to_string();
    let name = parse_function_name(&source)?;

    Some(FunctionDecl {
        name,
        receiver_type: parse_receiver_type(&source),
        package: package.name.clone(),
        package_import_path: package.import_path.clone(),
        parameter_types: parse_function_parameter_types(&source),
        return_types: parse_function_return_types(&source),
        source,
        source_span: SourceSpan::from_node(
            parsed.source_file.relative_path.clone(),
            node,
            "go_function_declaration",
        ),
    })
}

fn parse_type_decl(parsed: &ParsedGoFile, package: &GoPackage, node: Node<'_>) -> Option<TypeDecl> {
    let source = node_text(&parsed.source, node);
    let mut parts = source.splitn(2, char::is_whitespace);
    let name = parts.next()?.trim().to_string();
    let rest = parts.next()?.trim();
    let source_span = SourceSpan::from_node(
        parsed.source_file.relative_path.clone(),
        node,
        "go_type_declaration",
    );

    if rest.starts_with("struct") {
        Some(TypeDecl {
            name,
            package: package.name.clone(),
            package_import_path: package.import_path.clone(),
            schema_name: String::new(),
            kind: TypeKind::Struct {
                fields: parse_struct_fields(rest, &source_span),
            },
            source_span,
        })
    } else if rest.starts_with("interface") {
        Some(TypeDecl {
            name,
            package: package.name.clone(),
            package_import_path: package.import_path.clone(),
            schema_name: String::new(),
            kind: TypeKind::Interface {
                methods: parse_interface_methods(rest),
            },
            source_span,
        })
    } else {
        Some(TypeDecl {
            name,
            package: package.name.clone(),
            package_import_path: package.import_path.clone(),
            schema_name: String::new(),
            kind: TypeKind::Alias {
                target: rest.to_string(),
            },
            source_span,
        })
    }
}

fn parse_struct_fields(struct_source: &str, parent_span: &SourceSpan) -> Vec<StructField> {
    let Some(start) = struct_source.find('{') else {
        return Vec::new();
    };
    let Some(end) = struct_source.rfind('}') else {
        return Vec::new();
    };

    struct_source[start + 1..end]
        .lines()
        .filter_map(|line| parse_struct_field(line, parent_span))
        .collect()
}

fn parse_interface_methods(interface_source: &str) -> Vec<String> {
    let Some(start) = interface_source.find('{') else {
        return Vec::new();
    };
    let Some(end) = interface_source.rfind('}') else {
        return Vec::new();
    };

    interface_source[start + 1..end]
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with("//"))
        .filter_map(|line| {
            line.split_once('(')
                .map(|(name, _)| name.trim().to_string())
                .filter(|name| {
                    !name.is_empty() && name.chars().next().is_some_and(char::is_uppercase)
                })
        })
        .collect()
}

fn parse_struct_field(line: &str, parent_span: &SourceSpan) -> Option<StructField> {
    let line = line.trim();
    if line.is_empty() || line.starts_with("//") {
        return None;
    }

    let (field_part, tag) = if let Some(start) = line.find('`') {
        let end = line[start + 1..].find('`').map(|end| start + 1 + end)?;
        (&line[..start], Some(&line[start + 1..end]))
    } else {
        (line, None)
    };

    let tags = parse_struct_tags(tag);
    let tokens = field_part.split_whitespace().collect::<Vec<_>>();
    let (go_name, go_type, embedded) = match tokens.as_slice() {
        [embedded_type] => {
            let clean = embedded_type.trim_start_matches('*');
            let name = clean.rsplit('.').next().unwrap_or(clean).to_string();
            (name, embedded_type.to_string(), true)
        }
        [name, go_type, ..] => (
            name.trim_end_matches(',').to_string(),
            go_type.to_string(),
            false,
        ),
        _ => return None,
    };

    if !embedded && !go_name.chars().next().is_some_and(char::is_uppercase) {
        return None;
    }

    let (json_name, required) = parse_json_tag_from_tags(&tags, &go_name);

    if json_name.as_deref() == Some("-") {
        return None;
    }

    Some(StructField {
        go_name,
        json_name,
        go_type,
        required,
        embedded,
        tags,
        source_span: SourceSpan {
            extraction_reason: "go_struct_field".to_string(),
            ..parent_span.clone()
        },
    })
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

fn parse_package_name(source: &str) -> Option<String> {
    source.lines().map(str::trim).find_map(|line| {
        line.strip_prefix("package ")
            .map(|name| name.trim().to_string())
    })
}

fn parse_function_name(source: &str) -> Option<String> {
    let rest = source.strip_prefix("func ")?.trim_start();
    let rest = if rest.starts_with('(') {
        let end = rest.find(')')?;
        rest[end + 1..].trim_start()
    } else {
        rest
    };
    rest.split_once('(')
        .map(|(name, _)| name.trim().to_string())
        .filter(|name| !name.is_empty())
}

fn parse_receiver_type(source: &str) -> Option<String> {
    let rest = source.strip_prefix("func ")?.trim_start();
    if !rest.starts_with('(') {
        return None;
    }
    let end = rest.find(')')?;
    rest[1..end]
        .split_whitespace()
        .last()
        .map(|value| value.trim_start_matches('*').to_string())
        .filter(|value| !value.is_empty())
}

fn parse_function_return_types(source: &str) -> Vec<String> {
    let Some(returns) = function_return_clause(source) else {
        return Vec::new();
    };
    if returns.is_empty() {
        return Vec::new();
    }

    let returns = returns
        .strip_prefix('(')
        .and_then(|value| value.strip_suffix(')'))
        .unwrap_or(returns);
    returns
        .split(',')
        .filter_map(normalize_return_type)
        .filter(|return_type| return_type != "error")
        .collect()
}

fn parse_function_parameter_types(source: &str) -> Vec<String> {
    let Some(parameters) = function_parameter_clause(source) else {
        return Vec::new();
    };

    parameters
        .split(',')
        .filter_map(normalize_parameter_type)
        .collect()
}

fn function_parameter_clause(source: &str) -> Option<&str> {
    let signature = source.split('{').next().unwrap_or(source).trim();
    let mut rest = signature.strip_prefix("func ")?.trim_start();
    if rest.starts_with('(') {
        let receiver_end = matching_paren_end(rest)?;
        rest = rest[receiver_end + 1..].trim_start();
    }
    let params_start = rest.find('(')?;
    let params = &rest[params_start..];
    let params_end = matching_paren_end(params)?;
    Some(&params[1..params_end])
}

fn function_return_clause(source: &str) -> Option<&str> {
    let signature = source.split('{').next().unwrap_or(source).trim();
    let mut rest = signature.strip_prefix("func ")?.trim_start();
    if rest.starts_with('(') {
        let receiver_end = matching_paren_end(rest)?;
        rest = rest[receiver_end + 1..].trim_start();
    }
    let params_start = rest.find('(')?;
    let params = &rest[params_start..];
    let params_end = matching_paren_end(params)?;
    Some(params[params_end + 1..].trim())
}

fn matching_paren_end(input: &str) -> Option<usize> {
    let mut depth = 0usize;
    for (index, ch) in input.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
    }
    None
}

fn normalize_return_type(return_type: &str) -> Option<String> {
    let return_type = return_type.trim();
    if return_type.is_empty() {
        return None;
    }
    Some(
        return_type
            .split_whitespace()
            .last()
            .unwrap_or(return_type)
            .trim_start_matches('*')
            .to_string(),
    )
}

fn normalize_parameter_type(parameter: &str) -> Option<String> {
    let parameter = parameter.trim();
    if parameter.is_empty() {
        return None;
    }
    normalize_return_type(parameter)
}

fn parse_imports(source: &str) -> BTreeMap<String, String> {
    let mut imports = BTreeMap::new();
    let mut in_block = false;

    for line in source.lines().map(str::trim) {
        if line.starts_with("import (") {
            in_block = true;
            continue;
        }

        if in_block && line == ")" {
            in_block = false;
            continue;
        }

        if line.starts_with("import ") {
            parse_import_line(line.trim_start_matches("import "), &mut imports);
            continue;
        }

        if in_block {
            parse_import_line(line, &mut imports);
        }
    }

    imports
}

fn parse_import_line(line: &str, imports: &mut BTreeMap<String, String>) {
    let line = line.trim();
    if line.is_empty() || line.starts_with("//") {
        return;
    }

    let Some(start) = line.find('"') else {
        return;
    };
    let Some(end) = line[start + 1..].find('"').map(|end| start + 1 + end) else {
        return;
    };

    let path = line[start + 1..end].to_string();
    let alias = line[..start].trim();
    let import_name = if alias.is_empty() || alias == "_" || alias == "." {
        path.rsplit('/').next().unwrap_or(&path).to_string()
    } else {
        alias.to_string()
    };
    imports.insert(import_name, path);
}

fn assign_schema_names(packages: &mut BTreeMap<String, GoPackage>) {
    let mut groups: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    for (package_key, package) in packages.iter() {
        for type_name in package.types.keys() {
            groups
                .entry(type_name.clone())
                .or_default()
                .push((package_key.clone(), type_name.clone()));
        }
    }

    let mut assigned = BTreeMap::<String, (String, String)>::new();
    for entries in groups.into_values() {
        if entries.len() == 1 {
            let (package_key, type_name) = entries.into_iter().next().expect("one entry");
            if let Some(type_decl) = packages
                .get_mut(&package_key)
                .and_then(|package| package.types.get_mut(&type_name))
            {
                type_decl.schema_name = type_decl.name.clone();
                assigned.insert(
                    type_decl.schema_name.clone(),
                    (package_key.clone(), type_name.clone()),
                );
            }
            continue;
        }

        for (package_key, type_name) in entries {
            let Some(package) = packages.get(&package_key) else {
                continue;
            };
            let candidates = schema_name_candidates(package, &type_name);
            let mut selected = candidates
                .iter()
                .find(|candidate| !assigned.contains_key(*candidate))
                .cloned()
                .unwrap_or_else(|| disambiguated_schema_name(&candidates[0], &assigned));
            while assigned.contains_key(&selected) {
                selected = disambiguated_schema_name(&selected, &assigned);
            }
            assigned.insert(selected.clone(), (package_key.clone(), type_name.clone()));
            if let Some(type_decl) = packages
                .get_mut(&package_key)
                .and_then(|package| package.types.get_mut(&type_name))
            {
                type_decl.schema_name = selected;
            }
        }
    }
}

fn schema_name_candidates(package: &GoPackage, type_name: &str) -> Vec<String> {
    let mut candidates = Vec::new();
    let package_prefix = pascal_identifier(&package.name);
    if !package_prefix.is_empty() && package_prefix != type_name {
        candidates.push(format!("{package_prefix}{type_name}"));
    }

    let Some(import_path) = &package.import_path else {
        if candidates.is_empty() {
            candidates.push(type_name.to_string());
        }
        return candidates;
    };

    let path_parts = import_path
        .split('/')
        .filter(|part| !part.is_empty() && *part != "internal")
        .collect::<Vec<_>>();
    for width in 2..=path_parts.len().min(4) {
        let prefix = path_parts[path_parts.len() - width..]
            .iter()
            .map(|part| pascal_identifier(part))
            .collect::<String>();
        if !prefix.is_empty() {
            candidates.push(format!("{prefix}{type_name}"));
        }
    }

    let mut seen = BTreeSet::new();
    candidates.retain(|candidate| seen.insert(candidate.clone()));
    if candidates.is_empty() {
        candidates.push(type_name.to_string());
    }
    candidates
}

fn disambiguated_schema_name(base: &str, assigned: &BTreeMap<String, (String, String)>) -> String {
    let mut index = 2;
    loop {
        let candidate = format!("{base}{index}");
        if !assigned.contains_key(&candidate) {
            return candidate;
        }
        index += 1;
    }
}

fn pascal_identifier(value: &str) -> String {
    value
        .split(|ch: char| !(ch.is_ascii_alphanumeric()))
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            let Some(first) = chars.next() else {
                return String::new();
            };
            format!(
                "{}{}",
                first.to_ascii_uppercase(),
                chars
                    .map(|ch| { if ch == '_' || ch == '-' { ' ' } else { ch } })
                    .collect::<String>()
            )
        })
        .collect::<String>()
        .replace(' ', "")
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GoTypeHelperRequest<'a> {
    dir: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    goos: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    goarch: Option<&'a str>,
    tags: &'a [String],
    patterns: Vec<&'a str>,
    queries: Vec<GoTypeHelperQuery>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GoTypeHelperQuery {
    import_path: String,
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GoTypeHelperResponse {
    #[serde(default)]
    facts: Vec<GoTypeHelperFact>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GoTypeHelperFact {
    import_path: String,
    name: String,
    kind: String,
    underlying: String,
    #[serde(default)]
    fields: Vec<GoTypeHelperField>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GoTypeHelperField {
    name: String,
    #[serde(rename = "type")]
    go_type: String,
    #[serde(default)]
    tag: String,
    #[serde(default)]
    embedded: bool,
}

fn merge_go_type_helper_facts(
    root: &Path,
    options: &GenerateOptions,
    packages: &mut BTreeMap<String, GoPackage>,
) {
    let Some(response) = run_go_type_helper(root, options) else {
        return;
    };

    for fact in response.facts {
        if fact.kind != "struct"
            && fact.kind != "basic"
            && fact.kind != "map"
            && fact.kind != "array"
        {
            continue;
        }

        let package_name = fact
            .import_path
            .rsplit('/')
            .next()
            .unwrap_or(&fact.import_path)
            .to_string();
        let package = packages
            .entry(fact.import_path.clone())
            .or_insert_with(|| GoPackage {
                name: package_name.clone(),
                import_path: Some(fact.import_path.clone()),
                directory: fact.import_path.clone(),
                imports: BTreeMap::new(),
                functions: BTreeMap::new(),
                types: BTreeMap::new(),
                enum_values_by_type: BTreeMap::new(),
            });
        package.types.entry(fact.name.clone()).or_insert_with(|| {
            let source_span =
                synthetic_source_span(&fact.import_path, &fact.name, "go_packages_type_helper");
            TypeDecl {
                name: fact.name.clone(),
                package: package.name.clone(),
                package_import_path: Some(fact.import_path.clone()),
                schema_name: String::new(),
                kind: if fact.kind == "struct" {
                    TypeKind::Struct {
                        fields: fact
                            .fields
                            .iter()
                            .filter_map(|field| helper_struct_field(field, &source_span))
                            .collect(),
                    }
                } else {
                    TypeKind::Alias {
                        target: fact.underlying.clone(),
                    }
                },
                source_span,
            }
        });
    }
}

fn run_go_type_helper(root: &Path, options: &GenerateOptions) -> Option<GoTypeHelperResponse> {
    let root = root.canonicalize().ok()?;
    let request = GoTypeHelperRequest {
        dir: root.to_str()?,
        goos: options.goos.as_deref(),
        goarch: options.goarch.as_deref(),
        tags: &options.go_build_tags,
        patterns: vec!["./..."],
        queries: Vec::new(),
    };
    let input = serde_json::to_vec(&request).ok()?;
    let output = run_go_helper(&input)?;
    serde_json::from_slice(&output).ok()
}

fn helper_struct_field(field: &GoTypeHelperField, parent_span: &SourceSpan) -> Option<StructField> {
    let tags = parse_struct_tags((!field.tag.is_empty()).then_some(field.tag.as_str()));
    if !field.embedded && !field.name.chars().next().is_some_and(char::is_uppercase) {
        return None;
    }
    let (json_name, required) = parse_json_tag_from_tags(&tags, &field.name);
    if json_name.as_deref() == Some("-") {
        return None;
    }
    Some(StructField {
        go_name: field.name.clone(),
        json_name,
        go_type: field.go_type.clone(),
        required,
        embedded: field.embedded,
        tags,
        source_span: SourceSpan {
            extraction_reason: "go_packages_struct_field".to_string(),
            ..parent_span.clone()
        },
    })
}

fn synthetic_source_span(import_path: &str, name: &str, reason: &str) -> SourceSpan {
    SourceSpan {
        file: format!("go/packages:{import_path}.{name}"),
        byte_start: 0,
        byte_end: 0,
        start_line: 0,
        start_column: 0,
        end_line: 0,
        end_column: 0,
        node_kind: "go_packages_type".to_string(),
        extraction_reason: reason.to_string(),
    }
}

fn index_const_enums(source: &str, package: &mut GoPackage) {
    let mut in_const_block = false;

    for line in source.lines().map(str::trim) {
        if line.starts_with("const (") {
            in_const_block = true;
            continue;
        }

        if in_const_block && line == ")" {
            in_const_block = false;
            continue;
        }

        if in_const_block {
            parse_const_enum_line(line, package);
            continue;
        }

        if let Some(line) = line.strip_prefix("const ") {
            parse_const_enum_line(line, package);
        }
    }
}

fn parse_const_enum_line(line: &str, package: &mut GoPackage) {
    let line = line.split("//").next().unwrap_or("").trim();
    if line.is_empty() {
        return;
    }

    let parts = line.split_whitespace().collect::<Vec<_>>();
    if parts.len() < 4 || parts[2] != "=" || !parts[3].starts_with('"') {
        return;
    }

    let value = parts[3].trim_matches('"').to_string();
    package
        .enum_values_by_type
        .entry(parts[1].to_string())
        .or_default()
        .push(value);
}

fn read_module_path(go_mod_path: &Path) -> Option<String> {
    let source = fs::read_to_string(go_mod_path).ok()?;
    source.lines().map(str::trim).find_map(|line| {
        line.strip_prefix("module ")
            .map(str::trim)
            .map(str::to_string)
            .filter(|module| !module.is_empty())
    })
}

fn import_path_for(
    root: &Path,
    directory: &Path,
    module_graph: &GoModuleGraph,
    fallback_module_path: Option<&str>,
) -> Option<String> {
    if let Some(vendor_index) = directory
        .components()
        .position(|component| component.as_os_str() == "vendor")
    {
        let suffix = directory
            .components()
            .skip(vendor_index + 1)
            .collect::<PathBuf>();
        return Some(suffix.to_string_lossy().replace('\\', "/"));
    }

    let module = module_graph.module_for_dir(directory);
    let module_path = module
        .map(|module| module.module_path.as_str())
        .or(fallback_module_path)?;
    let module_root = module.map(|module| module.root.as_path()).unwrap_or(root);
    let relative = directory.strip_prefix(root).ok()?;
    let relative = directory.strip_prefix(module_root).unwrap_or(relative);
    if relative.as_os_str().is_empty() {
        Some(module_path.to_string())
    } else {
        Some(format!(
            "{module_path}/{}",
            relative.to_string_lossy().replace('\\', "/")
        ))
    }
}

fn lower_first(value: &str) -> String {
    let mut chars = value.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    format!(
        "{}{}",
        first.to_ascii_lowercase(),
        chars.collect::<String>()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_json_tags() {
        assert_eq!(
            parse_json_tag_from_tags(
                &parse_struct_tags(Some(r#"json:"email,omitempty""#)),
                "Email"
            ),
            (Some("email".to_string()), false)
        );
        assert_eq!(
            parse_json_tag_from_tags(&parse_struct_tags(Some(r#"json:"-""#)), "Secret"),
            (Some("-".to_string()), true)
        );
    }
}
