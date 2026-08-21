#![allow(dead_code)]
use axum::{
    Json, Router,
    extract::{Form, FromRequestParts, Multipart, Path, Query, Request, State},
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode, request::Parts},
    middleware::Next,
    response::{IntoResponse, Response},
    routing::{any, get, head, options, patch, post},
};
use axum_extra::typed_header::TypedHeader;
use headers::{Authorization, authorization::Bearer};
use serde::{Deserialize, Serialize};

#[derive(Clone)]
struct AppState {
    service_name: String,
}

#[derive(Deserialize)]
struct UserQuery {
    include: Option<String>,
}

#[derive(Deserialize)]
struct CreateUserRequest {
    name: String,
    email: String,
}

#[derive(Deserialize)]
struct UpdateUserRequest {
    email: String,
    display_name: Option<String>,
}

/// Wire shape of a team member; serialized fields are camelCase.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TeamUser {
    user_id: String,
    #[serde(rename = "displayName")]
    display_name: String,
    role: String,
    #[serde(skip)]
    internal_notes: Option<String>,
}

#[derive(Serialize)]
struct ApiError {
    message: String,
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (StatusCode::UNAUTHORIZED, Json(self)).into_response()
    }
}

#[derive(Clone)]
struct Admin(String);

impl<S> FromRequestParts<S> for Admin
where
    S: Send + Sync,
{
    type Rejection = StatusCode;

    async fn from_request_parts(_parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        Ok(Admin(String::new()))
    }
}

#[derive(Clone)]
struct Operator(String);

impl<S> FromRequestParts<S> for Operator
where
    S: Send + Sync,
{
    type Rejection = StatusCode;

    async fn from_request_parts(_parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        Ok(Operator(String::new()))
    }
}

#[derive(Serialize)]
struct Money {
    currency: String,
    amount_cents: i64,
}

#[derive(Serialize)]
struct Invoice {
    id: String,
    total: Money,
}

#[derive(Serialize)]
struct InvoiceList {
    invoices: Vec<Invoice>,
    next_cursor: Option<String>,
}

#[derive(Deserialize)]
struct InvoiceQuery {
    status: Option<String>,
    limit: Option<u64>,
}

#[derive(Serialize)]
struct UserResponse {
    id: String,
    name: String,
}

#[derive(Deserialize)]
struct ReportFilter {
    status: Option<String>,
}

#[derive(Deserialize)]
struct ReportQuery {
    tags: Option<Vec<String>>,
    filter: Option<ReportFilter>,
}

#[derive(Clone)]
struct RequestIdHeader(String);

impl headers::Header for RequestIdHeader {
    fn name() -> &'static HeaderName {
        static NAME: HeaderName = HeaderName::from_static("x-request-id");
        &NAME
    }
    fn decode<'i, I>(values: &mut I) -> Result<Self, headers::Error>
    where
        I: Iterator<Item = &'i HeaderValue>,
    {
        values
            .next()
            .and_then(|value| value.to_str().ok())
            .map(|value| Self(value.to_string()))
            .ok_or_else(headers::Error::invalid)
    }
    fn encode<E: Extend<HeaderValue>>(&self, values: &mut E) {
        let value = HeaderValue::from_str(&self.0).unwrap();
        values.extend([value]);
    }
}

#[derive(Clone)]
struct TraceIdHeader(String);

impl headers::Header for TraceIdHeader {
    fn name() -> &'static HeaderName {
        static NAME: HeaderName = HeaderName::from_static("x-trace-id");
        &NAME
    }
    fn decode<'i, I>(values: &mut I) -> Result<Self, headers::Error>
    where
        I: Iterator<Item = &'i HeaderValue>,
    {
        values
            .next()
            .and_then(|value| value.to_str().ok())
            .map(|value| Self(value.to_string()))
            .ok_or_else(headers::Error::invalid)
    }
    fn encode<E: Extend<HeaderValue>>(&self, values: &mut E) {
        let value = HeaderValue::from_str(&self.0).unwrap();
        values.extend([value]);
    }
}

#[tokio::main]
async fn main() {
    let state = AppState {
        service_name: "axum-fixture".to_string(),
    };

    let admin = Router::new()
        .route("/metrics", get(metrics))
        .route_layer(axum::middleware::from_fn(require_admin));

    let legacy_router =
        Router::new().route("/v1/status", get(health)).route("/v1/ping", get(not_found));
    let billing = Router::new().route("/invoices", get(list_invoices));
    let app: Router = Router::new()
        .route("/health", get(health))
        .route("/health", head(health))
        .route("/users", post(create_user))
        .route("/users", options(user_options))
        .route(
            "/users/{id}",
            get(get_user).put(update_user).delete(delete_user),
        )
        .route("/users/{id}", patch(patch_user))
        .route("/me", get(me))
        .route("/version", get(version))
        .route("/fallback", any(not_found))
        .route(&format!("{}/openapi.json", "/docs"), get(openapi_docs))
        .nest("/admin", admin)
        .nest("/legacy", legacy_router)
        .route("/bearer-me", get(bearer_me))
        .route("/reports", get(list_reports))
        .route("/custom-headers", post(custom_headers))
        .route("/uploads", post(upload))
        .route("/duplicate", get(duplicate_a))
        .route("/duplicate", get(duplicate_b))
        .merge(billing)
        .with_state(state);

    let _ = app;

    let _ = versioned_router();
}

/// Liveness probe for load balancers.
/// Route layer guarding admin-only endpoints.
async fn require_admin(request: Request, next: Next) -> Response {
    next.run(request).await
}

async fn health() -> StatusCode {
    StatusCode::NO_CONTENT
}

async fn user_options() -> StatusCode {
    StatusCode::OK
}

async fn version() -> impl IntoResponse {
    StatusCode::OK
}

async fn openapi_docs() -> impl IntoResponse {
    StatusCode::OK
}

async fn not_found() -> impl IntoResponse {
    StatusCode::NOT_FOUND
}

async fn me(TypedHeader(authorization): TypedHeader<Authorization<Bearer>>) -> Json<UserResponse> {
    Json(UserResponse {
        id: authorization.token().to_string(),
        name: "current-user".to_string(),
    })
}

async fn get_user(
    Path(id): Path<String>,
    Query(query): Query<UserQuery>,
    headers: HeaderMap,
    State(state): State<AppState>,
) -> (StatusCode, HeaderMap, Json<UserResponse>) {
    let mut response_headers = HeaderMap::new();
    if let Some(trace_id) = headers.get("x-trace-id") {
        response_headers.insert("x-trace-id", trace_id.clone());
    }

    (
        StatusCode::OK,
        response_headers,
        Json(UserResponse {
            id,
            name: query.include.unwrap_or(state.service_name),
        }),
    )
}

/// Create a user account.
///
/// Returns 201 with the created representation on success.
async fn create_user(Json(input): Json<CreateUserRequest>) -> (StatusCode, Json<UserResponse>) {
    (
        StatusCode::CREATED,
        Json(UserResponse {
            id: "u_123".to_string(),
            name: input.name,
        }),
    )
}

async fn update_user(
    Path(id): Path<String>,
    Form(input): Form<CreateUserRequest>,
) -> (StatusCode, Json<UserResponse>) {
    (
        StatusCode::ACCEPTED,
        Json(UserResponse {
            id,
            name: input.email,
        }),
    )
}

async fn patch_user(
    Path(id): Path<u64>,
    Json(input): Json<UpdateUserRequest>,
) -> Json<UserResponse> {
    Json(UserResponse {
        id: id.to_string(),
        name: input.email,
    })
}

async fn delete_user(Path(_id): Path<String>) -> StatusCode {
    StatusCode::NO_CONTENT
}

async fn metrics() -> Json<UserResponse> {
    Json(UserResponse {
        id: "metrics".to_string(),
        name: "ok".to_string(),
    })
}

async fn list_invoices(Query(query): Query<InvoiceQuery>) -> Json<InvoiceList> {
    let _ = query;
    Json(InvoiceList {
        invoices: Vec::new(),
        next_cursor: None,
    })
}

async fn bearer_me(
    TypedHeader(token): TypedHeader<Authorization<Bearer>>,
) -> Json<UserResponse> {
    Json(UserResponse {
        id: token.token().to_string(),
        name: "bearer-user".to_string(),
    })
}

async fn list_reports(Query(query): Query<ReportQuery>) -> Json<InvoiceList> {
    let _ = query;
    Json(InvoiceList {
        invoices: Vec::new(),
        next_cursor: None,
    })
}

async fn custom_headers(
    TypedHeader(request_id): TypedHeader<RequestIdHeader>,
    TypedHeader(trace_id): TypedHeader<TraceIdHeader>,
) -> Json<UserResponse> {
    Json(UserResponse {
        id: request_id.0,
        name: trace_id.0,
    })
}

async fn upload(multipart: Multipart) -> StatusCode {
    let _ = multipart;
    StatusCode::NO_CONTENT
}

async fn duplicate_a() -> StatusCode {
    StatusCode::OK
}

async fn duplicate_b() -> StatusCode {
    StatusCode::OK
}

/// Exchange credentials for an operator session token.
async fn login(Admin(user): Admin, Operator(_op): Operator) -> Json<UserResponse> {
    Json(UserResponse {
        id: user,
        name: "operator-session".to_string(),
    })
}

async fn list_team_users() -> Result<Json<Vec<TeamUser>>, ApiError> {
    Ok(Json(vec![TeamUser {
        user_id: "u_1".to_string(),
        display_name: "ada".to_string(),
        role: "admin".to_string(),
        internal_notes: None,
    }]))
}

/// The nested `api` group is bound after its use site, mirroring routers
/// assembled bottom-up inside one function.
fn versioned_router() -> Router {
    let api = Router::new()
        .route("/team/users", get(list_team_users))
        .route("/auth/login", axum::routing::post(login));
    Router::new().nest("/api/v1", api)
}
