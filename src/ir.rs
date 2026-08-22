use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use crate::{
    diagnostics::Diagnostic,
    facts::{
        ClaimMappingFact, Confidence, ExtractionFact, ParameterLocation, RequestSignatureFact,
        RouteConstraintKind, SchemaDiscriminatorFact, SchemaFactShape, SchemaPropertyFact,
        SchemaRefFact, SecurityMetadataFact, SecuritySchemeFact, SourceSpan, TokenSourceFact,
        TokenValidationFact,
    },
};

#[derive(Clone, Debug, Serialize)]
pub struct ApiDocument {
    pub schema_version: u16,
    pub operations: Vec<Operation>,
    pub schemas: BTreeMap<String, ComponentSchema>,
    pub security_schemes: BTreeMap<String, SecurityScheme>,
    pub diagnostics: Vec<Diagnostic>,
}

impl ApiDocument {
    pub fn from_facts(facts: Vec<ExtractionFact>, mut diagnostics: Vec<Diagnostic>) -> Self {
        let mut operations_by_key: BTreeMap<(String, String), Operation> = BTreeMap::new();
        let mut route_keys_by_id: BTreeMap<String, (String, String)> = BTreeMap::new();
        let mut handlers_by_key: BTreeMap<(String, String), BTreeSet<String>> = BTreeMap::new();
        let mut spans_by_key: BTreeMap<(String, String), SourceSpan> = BTreeMap::new();
        let mut schemas = BTreeMap::new();
        let mut security_schemes = BTreeMap::new();

        for fact in &facts {
            if let ExtractionFact::Route(fact) = fact {
                let key = (fact.path.clone(), fact.method.clone());
                route_keys_by_id.insert(fact.id.clone(), key.clone());
                handlers_by_key
                    .entry(key.clone())
                    .or_default()
                    .insert(fact.handler.clone());
                spans_by_key
                    .entry(key.clone())
                    .or_insert_with(|| fact.source_span.clone());
                operations_by_key
                    .entry(key)
                    .and_modify(|operation| {
                        operation.source_spans.push(fact.source_span.clone());
                        operation.source_spans.sort();
                    })
                    .or_insert_with(|| Operation {
                        method: fact.method.clone(),
                        path: fact.path.clone(),
                        operation_id: operation_id_from_handler(&fact.handler),
                        handler: fact.handler.clone(),
                        parameters: path_parameters_from_template(
                            &fact.id,
                            &fact.handler,
                            &fact.path,
                            &fact.source_span,
                        ),
                        request_body: None,
                        responses: Vec::new(),
                        middleware: Vec::new(),
                        route_constraints: Vec::new(),
                        servers: Vec::new(),
                        security: Vec::new(),
                        security_metadata: Vec::new(),
                        route_name: None,
                        tags: Vec::new(),
                        description: None,
                        deprecated: false,
                        confidence: fact.confidence.clone(),
                        source_spans: vec![fact.source_span.clone()],
                    });
            }
        }

        for ((path, method), handlers) in &handlers_by_key {
            if handlers.len() > 1 {
                let listed = handlers
                    .iter()
                    .map(|handler| format!("`{handler}`"))
                    .collect::<Vec<_>>()
                    .join(", ");
                diagnostics.push(Diagnostic::warning(
                    "CHARTE_RS_IR_CONFLICTING_ROUTES",
                    format!(
                        "{method} {path} is declared by multiple distinct handlers: {listed}; \
                         their sub-facts were merged"
                    ),
                    None,
                    spans_by_key.get(&(path.clone(), method.clone())).cloned(),
                ));
            }
        }
        diagnostics.sort();
        for fact in facts {
            match fact {
                ExtractionFact::Route(_) | ExtractionFact::Handler(_) => {}
                ExtractionFact::RouteConstraint(fact) => {
                    if let Some(operation) = operation_for_route(
                        &mut operations_by_key,
                        &route_keys_by_id,
                        &fact.route_id,
                    ) {
                        match &fact.constraint {
                            RouteConstraintKind::Query { name, .. } => merge_parameter(
                                &mut operation.parameters,
                                Parameter {
                                    name: name.clone(),
                                    location: ParameterLocation::Query,
                                    required: true,
                                    schema: parameter_schema_for_constraint(&fact.constraint),
                                    confidence: fact.confidence.clone(),
                                    source_spans: vec![fact.source_span.clone()],
                                },
                            ),
                            RouteConstraintKind::Header { name, .. } => merge_parameter(
                                &mut operation.parameters,
                                Parameter {
                                    name: name.clone(),
                                    location: ParameterLocation::Header,
                                    required: true,
                                    schema: parameter_schema_for_constraint(&fact.constraint),
                                    confidence: fact.confidence.clone(),
                                    source_spans: vec![fact.source_span.clone()],
                                },
                            ),
                            RouteConstraintKind::PathPattern { name, .. } => merge_parameter(
                                &mut operation.parameters,
                                Parameter {
                                    name: name.clone(),
                                    location: ParameterLocation::Path,
                                    required: true,
                                    schema: parameter_schema_for_constraint(&fact.constraint),
                                    confidence: fact.confidence.clone(),
                                    source_spans: vec![fact.source_span.clone()],
                                },
                            ),
                            RouteConstraintKind::Name { value } => {
                                operation.route_name = Some(value.clone());
                            }
                            _ => {}
                        }
                        operation.route_constraints.push(RouteConstraint {
                            constraint: fact.constraint,
                            confidence: fact.confidence,
                            source_spans: vec![fact.source_span],
                        });
                    }
                }
                ExtractionFact::Security(fact) => {
                    security_schemes
                        .entry(fact.scheme_name.clone())
                        .or_insert_with(|| convert_security_scheme(fact.scheme.clone()));
                    if let Some(operation) = operation_for_route(
                        &mut operations_by_key,
                        &route_keys_by_id,
                        &fact.route_id,
                    ) {
                        operation.security.push(SecurityRequirement {
                            scheme_name: fact.scheme_name,
                            confidence: fact.confidence,
                            source_spans: vec![fact.source_span],
                        });
                        if let Some(metadata) = fact.metadata {
                            operation
                                .security_metadata
                                .push(convert_security_metadata(metadata));
                        }
                    }
                }
                ExtractionFact::Deprecation(fact) => {
                    if let Some(operation) = operation_for_route(
                        &mut operations_by_key,
                        &route_keys_by_id,
                        &fact.route_id,
                    ) {
                        operation.deprecated = true;
                    }
                }
                ExtractionFact::Description(fact) => {
                    if let Some(operation) = operation_for_route(
                        &mut operations_by_key,
                        &route_keys_by_id,
                        &fact.route_id,
                    ) {
                        // First documented text wins; facts are globally
                        // sorted, so this is deterministic.
                        operation
                            .description
                            .get_or_insert_with(|| fact.text.clone());
                    }
                }
                ExtractionFact::Tag(fact) => {
                    if let Some(operation) = operation_for_route(
                        &mut operations_by_key,
                        &route_keys_by_id,
                        &fact.route_id,
                    ) {
                        operation.tags.push(fact.name);
                    }
                }
                ExtractionFact::Middleware(fact) => {
                    if let Some(operation) = operation_for_route(
                        &mut operations_by_key,
                        &route_keys_by_id,
                        &fact.route_id,
                    ) {
                        operation.middleware.push(Middleware {
                            name: fact.middleware,
                            router: fact.router,
                            order: fact.order,
                            confidence: fact.confidence,
                            source_spans: vec![fact.source_span],
                        });
                    }
                }
                ExtractionFact::Parameter(fact) => {
                    if let Some(operation) = operation_for_route(
                        &mut operations_by_key,
                        &route_keys_by_id,
                        &fact.route_id,
                    ) {
                        let parameter = Parameter {
                            name: fact.name,
                            location: fact.location,
                            required: fact.required,
                            schema: convert_schema_ref(fact.schema),
                            confidence: fact.confidence,
                            source_spans: vec![fact.source_span],
                        };
                        merge_parameter(&mut operation.parameters, parameter);
                    }
                }
                ExtractionFact::RequestBody(fact) => {
                    if let Some(operation) = operation_for_route(
                        &mut operations_by_key,
                        &route_keys_by_id,
                        &fact.route_id,
                    ) {
                        operation.request_body = Some(RequestBody {
                            media_type: fact.media_type,
                            schema: convert_schema_ref(fact.schema),
                            required: fact.required,
                            confidence: fact.confidence,
                            source_spans: vec![fact.source_span],
                        });
                    }
                }
                ExtractionFact::Response(fact) => {
                    if let Some(operation) = operation_for_route(
                        &mut operations_by_key,
                        &route_keys_by_id,
                        &fact.route_id,
                    ) {
                        let response = Response {
                            status: fact.status,
                            description: fact.description,
                            media_type: fact.media_type,
                            body: convert_schema_ref(fact.schema),
                            headers: fact
                                .headers
                                .into_iter()
                                .map(|header| ResponseHeader {
                                    name: header.name,
                                    value: header.value,
                                    source_spans: vec![header.source_span],
                                })
                                .collect(),
                            confidence: fact.confidence,
                            source_spans: vec![fact.source_span],
                        };
                        merge_response(&mut operation.responses, response);
                    }
                }
                ExtractionFact::Schema(fact) => {
                    schemas.insert(
                        fact.name,
                        ComponentSchema {
                            schema: convert_schema(fact.schema),
                            confidence: fact.confidence,
                            source_spans: vec![fact.source_span],
                        },
                    );
                }
            }
        }

        for operation in operations_by_key.values_mut() {
            if operation.responses.is_empty() {
                operation.responses.push(Response {
                    status: "default".to_string(),
                    description: "Response schema unknown".to_string(),
                    media_type: None,
                    body: SchemaRef::Unknown,
                    headers: Vec::new(),
                    confidence: Confidence::Unknown,
                    source_spans: operation.source_spans.clone(),
                });
            }

            operation.parameters.sort();
            operation.responses.sort();
            operation.middleware.sort();
            operation.tags.sort();
            operation.tags.dedup();
            operation.route_constraints.sort();
            operation.servers = servers_from_constraints(&operation.route_constraints);
            operation.servers.sort();
            operation.security.sort();
        }
        apply_route_names(&mut operations_by_key);
        dedupe_operation_ids(&mut operations_by_key);
        let mut schemas = reachable_component_schemas(&operations_by_key, schemas);
        remove_dangling_schema_refs(&mut operations_by_key, &mut schemas);

        Self {
            schema_version: 1,
            operations: operations_by_key.into_values().collect(),
            schemas,
            security_schemes,
            diagnostics,
        }
    }
}

fn dedupe_operation_ids(operations_by_key: &mut BTreeMap<(String, String), Operation>) {
    let mut counts = BTreeMap::<String, usize>::new();
    for operation in operations_by_key.values() {
        *counts.entry(operation.operation_id.clone()).or_default() += 1;
    }

    for ((path, method), operation) in operations_by_key.iter_mut() {
        if counts
            .get(&operation.operation_id)
            .copied()
            .unwrap_or_default()
            <= 1
        {
            continue;
        }
        operation.operation_id = format!(
            "{}_{}_{}",
            operation.operation_id,
            method.to_ascii_lowercase(),
            path.replace(['/', '{', '}'], "_")
                .replace("__", "_")
                .trim_matches('_')
        );
    }
}

fn operation_id_from_handler(handler: &str) -> String {
    // Qualified handler paths (`routes::metrics::metrics_handler`,
    // `Controller.method`) normalize to their final segment so every
    // document uses one consistent id style; the IR deduplicates
    // collisions with deterministic numeric suffixes.
    let name = handler.rsplit([':', '.']).next().unwrap_or(handler);
    sanitize_operation_id(name)
}

fn reachable_component_schemas(
    operations_by_key: &BTreeMap<(String, String), Operation>,
    schemas: BTreeMap<String, ComponentSchema>,
) -> BTreeMap<String, ComponentSchema> {
    let mut reachable = BTreeSet::new();
    let mut queue = Vec::new();

    for operation in operations_by_key.values() {
        for parameter in &operation.parameters {
            collect_schema_ref_names(&parameter.schema, &mut reachable, &mut queue);
        }
        if let Some(request_body) = &operation.request_body {
            collect_schema_ref_names(&request_body.schema, &mut reachable, &mut queue);
        }
        for response in &operation.responses {
            collect_schema_ref_names(&response.body, &mut reachable, &mut queue);
        }
    }

    while let Some(name) = queue.pop() {
        let Some(component) = schemas.get(&name) else {
            continue;
        };
        collect_schema_names(&component.schema, &mut reachable, &mut queue);
    }

    schemas
        .into_iter()
        .filter(|(name, _)| reachable.contains(name))
        .collect()
}

fn collect_schema_ref_names(
    schema_ref: &SchemaRef,
    reachable: &mut BTreeSet<String>,
    queue: &mut Vec<String>,
) {
    match schema_ref {
        SchemaRef::Unknown => {}
        SchemaRef::Ref { name } => {
            if reachable.insert(name.clone()) {
                queue.push(name.clone());
            }
        }
        SchemaRef::Inline { schema } => collect_schema_names(schema, reachable, queue),
    }
}

fn collect_schema_names(
    schema: &Schema,
    reachable: &mut BTreeSet<String>,
    queue: &mut Vec<String>,
) {
    match schema {
        Schema::Primitive { .. } => {}
        Schema::Array { items } => collect_schema_ref_names(items, reachable, queue),
        Schema::Map {
            additional_properties,
        } => collect_schema_ref_names(additional_properties, reachable, queue),
        Schema::Nullable { schema } => collect_schema_ref_names(schema, reachable, queue),
        Schema::Enum { base, .. } | Schema::Constrained { schema: base, .. } => {
            collect_schema_names(base, reachable, queue);
        }
        Schema::Object { properties, .. } => {
            for property in properties.values() {
                collect_schema_ref_names(&property.schema, reachable, queue);
            }
        }
        Schema::AllOf { schemas } => {
            for schema_ref in schemas {
                collect_schema_ref_names(schema_ref, reachable, queue);
            }
        }
        Schema::OneOf { variants, .. } | Schema::AnyOf { variants } => {
            for schema_ref in variants {
                collect_schema_ref_names(schema_ref, reachable, queue);
            }
        }
    }
}

fn remove_dangling_schema_refs(
    operations_by_key: &mut BTreeMap<(String, String), Operation>,
    schemas: &mut BTreeMap<String, ComponentSchema>,
) {
    let available = schemas.keys().cloned().collect::<BTreeSet<_>>();

    for operation in operations_by_key.values_mut() {
        for parameter in &mut operation.parameters {
            remove_missing_refs_from_schema_ref(&mut parameter.schema, &available);
        }
        if let Some(request_body) = &mut operation.request_body {
            remove_missing_refs_from_schema_ref(&mut request_body.schema, &available);
        }
        for response in &mut operation.responses {
            remove_missing_refs_from_schema_ref(&mut response.body, &available);
        }
    }

    for component in schemas.values_mut() {
        remove_missing_refs_from_schema(&mut component.schema, &available);
    }
}

fn remove_missing_refs_from_schema_ref(schema_ref: &mut SchemaRef, available: &BTreeSet<String>) {
    match schema_ref {
        SchemaRef::Unknown => {}
        SchemaRef::Ref { name } if !available.contains(name) => {
            *schema_ref = SchemaRef::Unknown;
        }
        SchemaRef::Ref { .. } => {}
        SchemaRef::Inline { schema } => remove_missing_refs_from_schema(schema, available),
    }
}

fn remove_missing_refs_from_schema(schema: &mut Schema, available: &BTreeSet<String>) {
    match schema {
        Schema::Primitive { .. } => {}
        Schema::Array { items } => remove_missing_refs_from_schema_ref(items, available),
        Schema::Map {
            additional_properties,
        } => remove_missing_refs_from_schema_ref(additional_properties, available),
        Schema::Nullable { schema } => remove_missing_refs_from_schema_ref(schema, available),
        Schema::Enum { base, .. } | Schema::Constrained { schema: base, .. } => {
            remove_missing_refs_from_schema(base, available);
        }
        Schema::Object { properties, .. } => {
            for property in properties.values_mut() {
                remove_missing_refs_from_schema_ref(&mut property.schema, available);
            }
        }
        Schema::AllOf { schemas } => {
            for schema_ref in schemas {
                remove_missing_refs_from_schema_ref(schema_ref, available);
            }
        }
        Schema::OneOf { variants, .. } | Schema::AnyOf { variants } => {
            for schema_ref in variants {
                remove_missing_refs_from_schema_ref(schema_ref, available);
            }
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Operation {
    pub method: String,
    pub path: String,
    pub operation_id: String,
    pub handler: String,
    pub parameters: Vec<Parameter>,
    pub request_body: Option<RequestBody>,
    pub responses: Vec<Response>,
    pub middleware: Vec<Middleware>,
    pub route_constraints: Vec<RouteConstraint>,
    pub servers: Vec<Server>,
    pub security: Vec<SecurityRequirement>,
    pub security_metadata: Vec<SecurityMetadata>,
    pub route_name: Option<String>,
    pub tags: Vec<String>,
    pub description: Option<String>,
    pub deprecated: bool,
    pub confidence: Confidence,
    pub source_spans: Vec<SourceSpan>,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct Server {
    pub url: String,
    pub variables: BTreeMap<String, ServerVariable>,
    pub confidence: Confidence,
    pub source_spans: Vec<SourceSpan>,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct ServerVariable {
    pub default: String,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct SecurityRequirement {
    pub scheme_name: String,
    pub confidence: Confidence,
    pub source_spans: Vec<SourceSpan>,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub enum SecurityScheme {
    Http {
        scheme: String,
        bearer_format: Option<String>,
    },
    ApiKey {
        name: String,
        location: ParameterLocation,
    },
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct SecurityMetadata {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_source: Option<TokenSource>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub required_claims: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub claim_mappings: Vec<ClaimMapping>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_validation: Option<TokenValidation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_signature: Option<RequestSignature>,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct TokenSource {
    pub location: ParameterLocation,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct ClaimMapping {
    pub claim: String,
    pub target: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value_type: Option<String>,
    pub required: bool,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct TokenValidation {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parser: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub algorithm: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key_source: Option<String>,
    pub validates_expiration: bool,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct RequestSignature {
    pub header: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timestamp_header: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_age: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub algorithm: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub canonical_inputs: Vec<String>,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct RouteConstraint {
    pub constraint: RouteConstraintKind,
    pub confidence: Confidence,
    pub source_spans: Vec<SourceSpan>,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct Middleware {
    pub name: String,
    pub router: String,
    pub order: usize,
    pub confidence: Confidence,
    pub source_spans: Vec<SourceSpan>,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct Parameter {
    pub name: String,
    pub location: ParameterLocation,
    pub required: bool,
    pub schema: SchemaRef,
    pub confidence: Confidence,
    pub source_spans: Vec<SourceSpan>,
}

#[derive(Clone, Debug, Serialize)]
pub struct RequestBody {
    pub media_type: String,
    pub schema: SchemaRef,
    pub required: bool,
    pub confidence: Confidence,
    pub source_spans: Vec<SourceSpan>,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SchemaRef {
    Unknown,
    Ref { name: String },
    Inline { schema: Schema },
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Schema {
    Primitive {
        name: String,
        format: Option<String>,
    },
    Array {
        items: Box<SchemaRef>,
    },
    Map {
        additional_properties: Box<SchemaRef>,
    },
    Nullable {
        schema: Box<SchemaRef>,
    },
    Enum {
        base: Box<Schema>,
        values: Vec<String>,
    },
    Constrained {
        schema: Box<Schema>,
        constraints: BTreeMap<String, String>,
    },
    Object {
        properties: BTreeMap<String, SchemaProperty>,
        required: Vec<String>,
    },
    AllOf {
        schemas: Vec<SchemaRef>,
    },
    OneOf {
        variants: Vec<SchemaRef>,
        discriminator: Option<SchemaDiscriminator>,
    },
    AnyOf {
        variants: Vec<SchemaRef>,
    },
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct SchemaDiscriminator {
    pub property_name: String,
    pub mapping: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct ComponentSchema {
    pub schema: Schema,
    pub confidence: Confidence,
    pub source_spans: Vec<SourceSpan>,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct SchemaProperty {
    pub schema: SchemaRef,
    pub required: bool,
    pub source_spans: Vec<SourceSpan>,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct Response {
    pub status: String,
    pub description: String,
    pub media_type: Option<String>,
    pub body: SchemaRef,
    pub headers: Vec<ResponseHeader>,
    pub confidence: Confidence,
    pub source_spans: Vec<SourceSpan>,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct ResponseHeader {
    pub name: String,
    pub value: Option<String>,
    pub source_spans: Vec<SourceSpan>,
}

fn operation_for_route<'a>(
    operations_by_key: &'a mut BTreeMap<(String, String), Operation>,
    route_keys_by_id: &BTreeMap<String, (String, String)>,
    route_id: &str,
) -> Option<&'a mut Operation> {
    let key = route_keys_by_id.get(route_id)?;
    operations_by_key.get_mut(key)
}

fn apply_route_names(operations_by_key: &mut BTreeMap<(String, String), Operation>) {
    let mut name_counts = BTreeMap::<String, usize>::new();
    for operation in operations_by_key.values() {
        if let Some(name) = &operation.route_name {
            *name_counts.entry(name.clone()).or_default() += 1;
        }
    }

    for operation in operations_by_key.values_mut() {
        let Some(name) = &operation.route_name else {
            continue;
        };
        if name_counts.get(name).copied().unwrap_or_default() == 1 {
            operation.operation_id = sanitize_operation_id(name);
        }
    }
}

fn sanitize_operation_id(value: &str) -> String {
    let mut output = String::new();
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            output.push(ch);
        } else if ch == '-' || ch == '.' || ch == ' ' {
            output.push('_');
        }
    }
    if output.is_empty() {
        "operation".to_string()
    } else {
        output
    }
}

fn servers_from_constraints(constraints: &[RouteConstraint]) -> Vec<Server> {
    let hosts = constraints
        .iter()
        .filter_map(|constraint| match &constraint.constraint {
            RouteConstraintKind::Host { value } => Some((value.clone(), constraint)),
            _ => None,
        })
        .collect::<Vec<_>>();
    let schemes = constraints
        .iter()
        .filter_map(|constraint| match &constraint.constraint {
            RouteConstraintKind::Scheme { value } => Some((value.clone(), constraint)),
            _ => None,
        })
        .collect::<Vec<_>>();

    if hosts.is_empty() && schemes.is_empty() {
        return Vec::new();
    }

    let hosts = if hosts.is_empty() {
        vec![("{host}".to_string(), synthetic_constraint(constraints))]
    } else {
        hosts
    };
    let schemes = if schemes.is_empty() {
        vec![("https".to_string(), synthetic_constraint(constraints))]
    } else {
        schemes
    };

    let mut servers = Vec::new();
    for (host, host_constraint) in hosts {
        if !host.contains('.') && host != "{host}" {
            continue;
        }
        for (scheme, scheme_constraint) in &schemes {
            let mut source_spans = host_constraint.source_spans.clone();
            source_spans.extend(scheme_constraint.source_spans.clone());
            source_spans.sort();
            let variables = server_variables(&host);
            servers.push(Server {
                url: format!("{scheme}://{host}"),
                variables,
                confidence: if host == "{host}" {
                    Confidence::Partial
                } else {
                    Confidence::Inferred
                },
                source_spans,
            });
        }
    }
    servers.sort();
    servers.dedup();
    servers
}

fn synthetic_constraint(constraints: &[RouteConstraint]) -> &RouteConstraint {
    constraints.first().unwrap_or_else(|| {
        panic!("servers_from_constraints should only synthesize with at least one constraint")
    })
}

fn server_variables(host: &str) -> BTreeMap<String, ServerVariable> {
    let mut variables = BTreeMap::new();
    let mut rest = host;
    while let Some(start) = rest.find('{') {
        let after_start = &rest[start + 1..];
        let Some(end) = after_start.find('}') else {
            break;
        };
        let name = &after_start[..end];
        if !name.is_empty() {
            variables.insert(
                name.to_string(),
                ServerVariable {
                    default: if name == "host" {
                        "localhost".to_string()
                    } else {
                        "example".to_string()
                    },
                },
            );
        }
        rest = &after_start[end + 1..];
    }
    variables
}

fn parameter_schema_for_constraint(constraint: &RouteConstraintKind) -> SchemaRef {
    let mut constraints = BTreeMap::new();
    match constraint {
        RouteConstraintKind::Query {
            value: Some(value), ..
        }
        | RouteConstraintKind::Header {
            value: Some(value), ..
        } => {
            constraints.insert("const".to_string(), value.clone());
        }
        RouteConstraintKind::PathPattern { pattern, .. } => {
            constraints.insert("pattern".to_string(), pattern.clone());
        }
        _ => {}
    }

    let schema = Schema::Primitive {
        name: "string".to_string(),
        format: None,
    };
    if constraints.is_empty() {
        SchemaRef::Inline { schema }
    } else {
        SchemaRef::Inline {
            schema: Schema::Constrained {
                schema: Box::new(schema),
                constraints,
            },
        }
    }
}

fn convert_security_scheme(scheme: SecuritySchemeFact) -> SecurityScheme {
    match scheme {
        SecuritySchemeFact::Http {
            scheme,
            bearer_format,
        } => SecurityScheme::Http {
            scheme,
            bearer_format,
        },
        SecuritySchemeFact::ApiKey { name, location } => SecurityScheme::ApiKey { name, location },
    }
}

fn convert_security_metadata(metadata: SecurityMetadataFact) -> SecurityMetadata {
    SecurityMetadata {
        token_source: metadata.token_source.map(convert_token_source),
        required_claims: metadata.required_claims,
        claim_mappings: metadata
            .claim_mappings
            .into_iter()
            .map(convert_claim_mapping)
            .collect(),
        token_validation: metadata.token_validation.map(convert_token_validation),
        request_signature: metadata.request_signature.map(convert_request_signature),
    }
}

fn convert_token_source(source: TokenSourceFact) -> TokenSource {
    TokenSource {
        location: source.location,
        name: source.name,
        prefix: source.prefix,
    }
}

fn convert_claim_mapping(mapping: ClaimMappingFact) -> ClaimMapping {
    ClaimMapping {
        claim: mapping.claim,
        target: mapping.target,
        value_type: mapping.value_type,
        required: mapping.required,
    }
}

fn convert_token_validation(validation: TokenValidationFact) -> TokenValidation {
    TokenValidation {
        parser: validation.parser,
        algorithm: validation.algorithm,
        key_source: validation.key_source,
        validates_expiration: validation.validates_expiration,
    }
}

fn convert_request_signature(signature: RequestSignatureFact) -> RequestSignature {
    RequestSignature {
        header: signature.header,
        timestamp_header: signature.timestamp_header,
        max_age: signature.max_age,
        algorithm: signature.algorithm,
        canonical_inputs: signature.canonical_inputs,
    }
}

fn merge_parameter(parameters: &mut Vec<Parameter>, parameter: Parameter) {
    if let Some(existing) = parameters
        .iter_mut()
        .find(|existing| existing.name == parameter.name && existing.location == parameter.location)
    {
        existing.source_spans.extend(parameter.source_spans);
        existing.source_spans.sort();
        existing.required |= parameter.required;
        existing.schema = merge_schema_ref(existing.schema.clone(), parameter.schema);
    } else {
        parameters.push(parameter);
    }
}

fn merge_schema_ref(existing: SchemaRef, incoming: SchemaRef) -> SchemaRef {
    match (&existing, &incoming) {
        (_, SchemaRef::Unknown) => existing,
        (SchemaRef::Unknown, _) => incoming,
        (
            SchemaRef::Inline {
                schema: Schema::Primitive { .. },
            },
            SchemaRef::Inline {
                schema: Schema::Constrained { .. },
            },
        ) => incoming,
        _ => existing,
    }
}

fn merge_response(responses: &mut Vec<Response>, response: Response) {
    if let Some(existing) = responses
        .iter_mut()
        .find(|existing| existing.status == response.status)
    {
        existing.source_spans.extend(response.source_spans);
        existing.source_spans.sort();

        if existing.body == SchemaRef::Unknown && response.body != SchemaRef::Unknown {
            existing.body = response.body;
            existing.media_type = response.media_type;
        }

        for header in response.headers {
            if !existing
                .headers
                .iter()
                .any(|existing| existing.name == header.name)
            {
                existing.headers.push(header);
            }
        }
        existing.headers.sort();
    } else {
        responses.push(response);
    }
}

fn path_parameters_from_template(
    route_id: &str,
    handler: &str,
    path: &str,
    source_span: &SourceSpan,
) -> Vec<Parameter> {
    let mut parameters = Vec::new();
    let mut rest = path;

    while let Some(start) = rest.find('{') {
        let after_start = &rest[start + 1..];
        let Some(end) = after_start.find('}') else {
            break;
        };
        let raw_name = &after_start[..end];
        let name = raw_name.split(':').next().unwrap_or(raw_name).to_string();

        if !name.is_empty()
            && !parameters
                .iter()
                .any(|param: &Parameter| param.name == name)
        {
            parameters.push(Parameter {
                name,
                location: ParameterLocation::Path,
                required: true,
                schema: SchemaRef::Inline {
                    schema: Schema::Primitive {
                        name: "string".to_string(),
                        format: None,
                    },
                },
                confidence: Confidence::Exact,
                source_spans: vec![SourceSpan {
                    extraction_reason: format!("path_template_parameter:{route_id}:{handler}"),
                    ..source_span.clone()
                }],
            });
        }
        rest = &after_start[end + 1..];
    }

    parameters
}

fn convert_schema_ref(schema: SchemaRefFact) -> SchemaRef {
    match schema {
        SchemaRefFact::Unknown => SchemaRef::Unknown,
        SchemaRefFact::Ref { name } => SchemaRef::Ref { name },
        SchemaRefFact::Inline { schema } => SchemaRef::Inline {
            schema: convert_schema(schema),
        },
    }
}

fn convert_schema(schema: SchemaFactShape) -> Schema {
    match schema {
        SchemaFactShape::Primitive { name, format } => Schema::Primitive { name, format },
        SchemaFactShape::Array { items } => Schema::Array {
            items: Box::new(convert_schema_ref(*items)),
        },
        SchemaFactShape::Map {
            additional_properties,
        } => Schema::Map {
            additional_properties: Box::new(convert_schema_ref(*additional_properties)),
        },
        SchemaFactShape::Nullable { schema } => Schema::Nullable {
            schema: Box::new(convert_schema_ref(*schema)),
        },
        SchemaFactShape::Enum { base, values } => Schema::Enum {
            base: Box::new(convert_schema(*base)),
            values,
        },
        SchemaFactShape::Constrained {
            schema,
            constraints,
        } => Schema::Constrained {
            schema: Box::new(convert_schema(*schema)),
            constraints,
        },
        SchemaFactShape::Object {
            properties,
            required,
        } => Schema::Object {
            properties: properties
                .into_iter()
                .map(|(name, property)| (name, convert_schema_property(property)))
                .collect(),
            required,
        },
        SchemaFactShape::AllOf { schemas } => Schema::AllOf {
            schemas: schemas.into_iter().map(convert_schema_ref).collect(),
        },
        SchemaFactShape::OneOf {
            variants,
            discriminator,
        } => Schema::OneOf {
            variants: variants.into_iter().map(convert_schema_ref).collect(),
            discriminator: discriminator.map(convert_schema_discriminator),
        },
        SchemaFactShape::AnyOf { variants } => Schema::AnyOf {
            variants: variants.into_iter().map(convert_schema_ref).collect(),
        },
    }
}

fn convert_schema_discriminator(discriminator: SchemaDiscriminatorFact) -> SchemaDiscriminator {
    SchemaDiscriminator {
        property_name: discriminator.property_name,
        mapping: discriminator.mapping,
    }
}

fn convert_schema_property(property: SchemaPropertyFact) -> SchemaProperty {
    SchemaProperty {
        schema: convert_schema_ref(property.schema),
        required: property.required,
        source_spans: vec![property.source_span],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagnostics::Diagnostic;
    use crate::facts::{
        Confidence, ExtractionFact, RequestBodyFact, RouteFact, SchemaFact, SchemaFactShape,
        SourceSpan, TagFact,
    };

    fn span() -> SourceSpan {
        SourceSpan {
            file: "a.ts".to_string(),
            byte_start: 0,
            byte_end: 1,
            start_line: 1,
            start_column: 1,
            end_line: 1,
            end_column: 2,
            node_kind: "test".to_string(),
            extraction_reason: "unit_test".to_string(),
        }
    }

    fn route_fact(id: &str, method: &str, path: &str, handler: &str) -> ExtractionFact {
        ExtractionFact::Route(RouteFact {
            schema_version: 1,
            id: id.to_string(),
            adapter_id: "test".to_string(),
            method: method.to_string(),
            path: path.to_string(),
            handler: handler.to_string(),
            confidence: Confidence::Exact,
            source_span: span(),
            extraction_reason: "unit_test".to_string(),
        })
    }

    fn tag_fact(id: &str, route_id: &str, name: &str) -> ExtractionFact {
        ExtractionFact::Tag(TagFact {
            schema_version: 1,
            id: id.to_string(),
            adapter_id: "test".to_string(),
            route_id: route_id.to_string(),
            name: name.to_string(),
            confidence: Confidence::Exact,
            source_span: span(),
            extraction_reason: "unit_test".to_string(),
        })
    }

    #[test]
    fn conflicting_routes_produce_diagnostic_and_merge() {
        let facts = vec![
            route_fact("r1", "get", "/users", "handler_a"),
            route_fact("r2", "get", "/users", "handler_b"),
        ];
        let document = ApiDocument::from_facts(facts, Vec::new());
        assert_eq!(document.operations.len(), 1);
        assert!(
            document
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == "CHARTE_RS_IR_CONFLICTING_ROUTES")
        );
    }

    #[test]
    fn identical_duplicate_routes_do_not_conflict() {
        let facts = vec![
            route_fact("r1", "get", "/users", "handler_a"),
            route_fact("r2", "get", "/users", "handler_a"),
        ];
        let document = ApiDocument::from_facts(facts, Vec::new());
        assert_eq!(document.operations.len(), 1);
        assert!(
            !document
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == "CHARTE_RS_IR_CONFLICTING_ROUTES")
        );
    }

    #[test]
    fn path_parameters_derived_from_template() {
        let document = ApiDocument::from_facts(
            vec![route_fact(
                "r1",
                "get",
                "/users/{userId}/posts/{postId}",
                "h",
            )],
            Vec::new(),
        );
        let parameters = &document.operations[0].parameters;
        let mut names: Vec<&str> = parameters
            .iter()
            .map(|parameter| parameter.name.as_str())
            .collect();
        names.sort_unstable();
        assert_eq!(names, ["postId", "userId"]);
        assert!(parameters.iter().all(|parameter| parameter.required));
    }

    #[test]
    fn unknown_response_added_when_route_has_none() {
        let document =
            ApiDocument::from_facts(vec![route_fact("r1", "get", "/ping", "h")], Vec::new());
        let responses = &document.operations[0].responses;
        assert_eq!(responses.len(), 1);
        assert_eq!(responses[0].status, "default");
    }

    #[test]
    fn tags_collect_sorted_and_deduplicated() {
        let facts = vec![
            route_fact("r1", "get", "/tagged", "h"),
            tag_fact("t1", "r1", "beta"),
            tag_fact("t2", "r1", "alpha"),
            tag_fact("t3", "r1", "alpha"),
        ];
        let document = ApiDocument::from_facts(facts, Vec::new());
        assert_eq!(document.operations[0].tags, ["alpha", "beta"]);
    }

    #[test]
    fn operation_ids_deduplicated_across_handlers_with_same_name() {
        let facts = vec![
            route_fact("r1", "get", "/a", "index"),
            route_fact("r2", "get", "/b", "index"),
        ];
        let document = ApiDocument::from_facts(facts, Vec::new());
        let mut ids: Vec<&str> = document
            .operations
            .iter()
            .map(|operation| operation.operation_id.as_str())
            .collect();
        ids.sort();
        assert_ne!(ids[0], ids[1], "operation ids must be unique: {ids:?}");
    }

    #[test]
    fn unreachable_component_schemas_are_pruned() {
        let mut facts = vec![route_fact("r1", "post", "/users", "h")];
        facts.push(ExtractionFact::RequestBody(RequestBodyFact {
            schema_version: 1,
            id: "b1".to_string(),
            adapter_id: "test".to_string(),
            route_id: "r1".to_string(),
            handler: "h".to_string(),
            media_type: "application/json".to_string(),
            schema: crate::facts::SchemaRefFact::Ref {
                name: "Used".to_string(),
            },
            required: true,
            confidence: Confidence::Exact,
            source_span: span(),
            extraction_reason: "unit_test".to_string(),
        }));
        for name in ["Used", "Orphan"] {
            facts.push(ExtractionFact::Schema(SchemaFact {
                schema_version: 1,
                id: format!("s-{name}"),
                adapter_id: "test".to_string(),
                name: name.to_string(),
                schema: SchemaFactShape::Primitive {
                    name: "string".to_string(),
                    format: None,
                },
                confidence: Confidence::Exact,
                source_span: span(),
                extraction_reason: "unit_test".to_string(),
            }));
        }
        let document = ApiDocument::from_facts(facts, Vec::new());
        assert!(document.schemas.contains_key("Used"));
        assert!(!document.schemas.contains_key("Orphan"));
    }

    #[test]
    fn diagnostics_stay_sorted_after_conflict_push() {
        let facts = vec![
            route_fact("r1", "get", "/z", "h1"),
            route_fact("r2", "get", "/a", "h2"),
            route_fact("r3", "get", "/z", "h2"),
        ];
        let diagnostics = vec![Diagnostic::warning(
            "CHARTE_RS_TEST_PREEXISTING",
            "pre-existing",
            None,
            None,
        )];
        let document = ApiDocument::from_facts(facts, diagnostics);
        // Diagnostics order by (source_span, code, ...): span-less entries
        // first, then span-anchored ones.
        let mut sorted = document.diagnostics.clone();
        sorted.sort();
        assert_eq!(document.diagnostics, sorted);
    }
}
