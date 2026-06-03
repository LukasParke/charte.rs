use axum::{
    Json, Router,
    extract::{Form, Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{get, post},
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

    let admin = Router::new().route("/metrics", get(metrics));

    let app: Router = Router::new()
        .route("/health", get(health))
        .route("/users", post(create_user))
        .route(
            "/users/:id",
            get(get_user).put(update_user).delete(delete_user),
        )
        .nest("/admin", admin)
        .with_state(state);

    let _ = app;
}

async fn health() -> StatusCode {
    StatusCode::NO_CONTENT
}

async fn get_user(
    Path(id): Path<String>,
    Query(query): Query<UserQuery>,
    headers: HeaderMap,
    State(state): State<AppState>,
) -> impl IntoResponse {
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

async fn delete_user(Path(_id): Path<String>) -> StatusCode {
    StatusCode::NO_CONTENT
}

async fn metrics() -> Json<UserResponse> {
    Json(UserResponse {
        id: "metrics".to_string(),
        name: "ok".to_string(),
    })
}
