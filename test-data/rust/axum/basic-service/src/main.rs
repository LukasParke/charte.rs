use axum::{
    Json, Router,
    extract::{Form, Path, Query, State, TypedHeader},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{any, get, head, options, patch, post, put},
};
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

#[tokio::main]
async fn main() {
    let state = AppState {
        service_name: "axum-fixture".to_string(),
    };

    let admin = Router::new()
        .route("/metrics", get(metrics))
        .route_layer(require_admin);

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
        .merge(billing)
        .with_state(state);

    let _ = app;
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

async fn me(TypedHeader(authorization): TypedHeader<Authorization>) -> Json<UserResponse> {
    Json(UserResponse {
        id: authorization.to_string(),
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
