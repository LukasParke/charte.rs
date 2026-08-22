use std::{collections::BTreeMap, ops::Range};

use serde::Serialize;
use tree_sitter::Node;

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct SourceSpan {
    pub file: String,
    pub byte_start: usize,
    pub byte_end: usize,
    pub start_line: usize,
    pub start_column: usize,
    pub end_line: usize,
    pub end_column: usize,
    pub node_kind: String,
    pub extraction_reason: String,
}

impl SourceSpan {
    pub fn from_node(
        file: impl Into<String>,
        node: Node<'_>,
        extraction_reason: impl Into<String>,
    ) -> Self {
        let start = node.start_position();
        let end = node.end_position();

        Self {
            file: file.into(),
            byte_start: node.start_byte(),
            byte_end: node.end_byte(),
            start_line: start.row + 1,
            start_column: start.column + 1,
            end_line: end.row + 1,
            end_column: end.column + 1,
            node_kind: node.kind().to_string(),
            extraction_reason: extraction_reason.into(),
        }
    }
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Confidence {
    Exact,
    Inferred,
    Partial,
    Unknown,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExtractionFact {
    Route(RouteFact),
    RouteConstraint(RouteConstraintFact),
    Security(SecurityFact),
    Handler(HandlerFact),
    Middleware(MiddlewareFact),
    Parameter(ParameterFact),
    RequestBody(RequestBodyFact),
    Response(ResponseFact),
    Schema(SchemaFact),
    Tag(TagFact),
    Description(DescriptionFact),
    Deprecation(DeprecationFact),
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct RouteConstraintFact {
    pub schema_version: u16,
    pub id: String,
    pub adapter_id: String,
    pub route_id: String,
    pub constraint: RouteConstraintKind,
    pub confidence: Confidence,
    pub source_span: SourceSpan,
    pub extraction_reason: String,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RouteConstraintKind {
    Host { value: String },
    Scheme { value: String },
    Query { name: String, value: Option<String> },
    Header { name: String, value: Option<String> },
    PathPattern { name: String, pattern: String },
    Name { value: String },
    CustomMatcher { name: String },
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct SecurityFact {
    pub schema_version: u16,
    pub id: String,
    pub adapter_id: String,
    pub route_id: String,
    pub scheme_name: String,
    pub scheme: SecuritySchemeFact,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<SecurityMetadataFact>,
    pub confidence: Confidence,
    pub source_span: SourceSpan,
    pub extraction_reason: String,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct SecurityMetadataFact {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_source: Option<TokenSourceFact>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub required_claims: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub claim_mappings: Vec<ClaimMappingFact>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_validation: Option<TokenValidationFact>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_signature: Option<RequestSignatureFact>,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct TokenSourceFact {
    pub location: ParameterLocation,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct ClaimMappingFact {
    pub claim: String,
    pub target: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value_type: Option<String>,
    pub required: bool,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct TokenValidationFact {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parser: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub algorithm: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key_source: Option<String>,
    pub validates_expiration: bool,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct RequestSignatureFact {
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
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SecuritySchemeFact {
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
pub struct MiddlewareFact {
    pub schema_version: u16,
    pub id: String,
    pub adapter_id: String,
    pub route_id: String,
    pub router: String,
    pub middleware: String,
    pub order: usize,
    pub confidence: Confidence,
    pub source_span: SourceSpan,
    pub extraction_reason: String,
}

/// A grouping tag attached to a route (e.g. FastAPI `tags=[...]`, NestJS
/// `@ApiTags`). Rendered as OpenAPI operation and document tags.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct TagFact {
    pub schema_version: u16,
    pub id: String,
    pub adapter_id: String,
    pub route_id: String,
    pub name: String,
    pub confidence: Confidence,
    pub source_span: SourceSpan,
    pub extraction_reason: String,
}

/// Marks a route as deprecated, from source signals (`@Deprecated`,
/// `deprecated: true` decorator options). Rendered as OpenAPI `deprecated`.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct DeprecationFact {
    pub schema_version: u16,
    pub id: String,
    pub adapter_id: String,
    pub route_id: String,
    pub note: Option<String>,
    pub source_span: SourceSpan,
    pub extraction_reason: String,
}

/// Handler documentation lifted into an operation description (doc comments,
/// JSDoc, docstrings). Rendered as the OpenAPI operation `description`.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct DescriptionFact {
    pub schema_version: u16,
    pub id: String,
    pub adapter_id: String,
    pub route_id: String,
    pub text: String,
    pub source_span: SourceSpan,
    pub extraction_reason: String,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct RouteFact {
    pub schema_version: u16,
    pub id: String,
    pub adapter_id: String,
    pub method: String,
    pub path: String,
    pub handler: String,
    pub confidence: Confidence,
    pub source_span: SourceSpan,
    pub extraction_reason: String,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct HandlerFact {
    pub schema_version: u16,
    pub id: String,
    pub adapter_id: String,
    pub handler: String,
    pub package: String,
    pub confidence: Confidence,
    pub source_span: SourceSpan,
    pub extraction_reason: String,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct ParameterFact {
    pub schema_version: u16,
    pub id: String,
    pub adapter_id: String,
    pub route_id: String,
    pub handler: String,
    pub name: String,
    pub location: ParameterLocation,
    pub required: bool,
    pub schema: SchemaRefFact,
    pub confidence: Confidence,
    pub source_span: SourceSpan,
    pub extraction_reason: String,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ParameterLocation {
    Path,
    Query,
    Header,
    Cookie,
    Form,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct RequestBodyFact {
    pub schema_version: u16,
    pub id: String,
    pub adapter_id: String,
    pub route_id: String,
    pub handler: String,
    pub media_type: String,
    pub schema: SchemaRefFact,
    pub required: bool,
    pub confidence: Confidence,
    pub source_span: SourceSpan,
    pub extraction_reason: String,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct ResponseFact {
    pub schema_version: u16,
    pub id: String,
    pub adapter_id: String,
    pub route_id: String,
    pub handler: String,
    pub status: String,
    pub description: String,
    pub media_type: Option<String>,
    pub schema: SchemaRefFact,
    pub headers: Vec<ResponseHeaderFact>,
    pub confidence: Confidence,
    pub source_span: SourceSpan,
    pub extraction_reason: String,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct ResponseHeaderFact {
    pub name: String,
    pub value: Option<String>,
    pub source_span: SourceSpan,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct SchemaFact {
    pub schema_version: u16,
    pub id: String,
    pub adapter_id: String,
    pub name: String,
    pub schema: SchemaFactShape,
    pub confidence: Confidence,
    pub source_span: SourceSpan,
    pub extraction_reason: String,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SchemaRefFact {
    Unknown,
    Ref { name: String },
    Inline { schema: SchemaFactShape },
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SchemaFactShape {
    Primitive {
        name: String,
        format: Option<String>,
    },
    Array {
        items: Box<SchemaRefFact>,
    },
    Map {
        additional_properties: Box<SchemaRefFact>,
    },
    Nullable {
        schema: Box<SchemaRefFact>,
    },
    Enum {
        base: Box<SchemaFactShape>,
        values: Vec<String>,
    },
    Constrained {
        schema: Box<SchemaFactShape>,
        constraints: BTreeMap<String, String>,
    },
    Object {
        properties: BTreeMap<String, SchemaPropertyFact>,
        required: Vec<String>,
    },
    AllOf {
        schemas: Vec<SchemaRefFact>,
    },
    OneOf {
        variants: Vec<SchemaRefFact>,
        #[serde(skip_serializing_if = "Option::is_none")]
        discriminator: Option<SchemaDiscriminatorFact>,
    },
    AnyOf {
        variants: Vec<SchemaRefFact>,
    },
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct SchemaDiscriminatorFact {
    pub property_name: String,
    pub mapping: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct SchemaPropertyFact {
    pub schema: SchemaRefFact,
    pub required: bool,
    pub source_span: SourceSpan,
}

pub fn node_text<'a>(source: &'a str, node: Node<'_>) -> &'a str {
    let Range { start, end } = node.byte_range();
    &source[start..end]
}
