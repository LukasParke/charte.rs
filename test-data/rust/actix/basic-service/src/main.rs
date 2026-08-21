use actix_web::{
    App, HttpRequest, HttpResponse, HttpServer, Responder, delete, get, post, put,
    web::{self, Json, Path, Query},
};
use actix_web::http::{header::LOCATION, StatusCode};
use actix_web::middleware::{Compress, DefaultHeaders, Logger};
use serde::{Deserialize, Serialize};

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

#[derive(Serialize)]
struct TeamResponse {
    id: String,
    members: Vec<UserResponse>,
    owner: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SearchResponse {
    page_size: u32,
    query_text: String,
    #[serde(rename = "matchedIDs")]
    matched_ids: Vec<String>,
}

struct AuthMiddleware;

struct AdminGuard;

 #[get("/health")]
async fn health() -> impl Responder {
    HttpResponse::NoContent().finish()
}

/// Fetch a single user by id.
#[get("/users/{id}")]
async fn get_user(path: Path<String>, query: Query<UserQuery>, req: HttpRequest) -> impl Responder {
    let trace_id = req
        .headers()
        .get("x-trace-id")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("missing");

    HttpResponse::Ok()
        .append_header(("X-Trace-ID", trace_id))
        .json(UserResponse {
            id: path.into_inner(),
            name: query.include.clone().unwrap_or_else(|| "Ada".to_string()),
        })
}

/// Create a new user from a JSON body.
/// Returns the stored record.
#[post("/users")]
async fn create_user(body: Json<CreateUserRequest>) -> impl Responder {
    HttpResponse::Created().json(UserResponse {
        id: "u_123".to_string(),
        name: body.name.clone(),
    })
}

#[put("/users/{id}")]
async fn update_user(path: Path<String>, form: web::Form<CreateUserRequest>) -> impl Responder {
    HttpResponse::Accepted().json(UserResponse {
        id: path.into_inner(),
        name: form.email.clone(),
    })
}

#[delete("/users/{id}")]
async fn delete_user(path: Path<String>) -> impl Responder {
    let _id = path.into_inner();
    HttpResponse::NoContent().finish()
}

async fn metrics() -> HttpResponse {
    HttpResponse::Ok().json(UserResponse {
        id: "metrics".to_string(),
        name: "ok".to_string(),
    })
}

async fn list_teams(_query: Query<UserQuery>) -> web::Json<Vec<TeamResponse>> {
    web::Json(Vec::new())
}

async fn delete_team(path: Path<(String,)>) -> Result<impl Responder, std::convert::Infallible> {
    let _id = path.into_inner();
    Ok(HttpResponse::NoContent().finish())
}

async fn admin_stats() -> HttpResponse {
    HttpResponse::build(StatusCode::CONFLICT).finish()
}

#[get("/admin-summary")]
async fn admin_summary(_guard: AdminGuard) -> impl Responder {
    HttpResponse::Ok().finish()
}

#[actix_web::route("/docs/{page}", method = "GET", method = "HEAD")]
async fn docs_page(path: Path<String>) -> impl Responder {
    HttpResponse::Ok().json(SearchResponse {
        page_size: 1,
        query_text: path.into_inner(),
        matched_ids: Vec::new(),
    })
}

#[actix_web::route("/unsupported-method", method = "CONNECT")]
async fn unsupported_method() -> impl Responder {
    HttpResponse::NotImplemented().finish()
}

#[get("/legacy-login")]
async fn legacy_login() -> impl Responder {
    HttpResponse::Found()
        .append_header((LOCATION, "/login"))
        .finish()
}

fn dynamic_resource_path() -> String {
    "/dynamic".to_string()
}

#[actix_web::main]
async fn main() -> std::io::Result<()> {
    let api_scope = web::scope("/api")
        .wrap(DefaultHeaders::new())
        .service(web::resource("/teams").route(web::get().to(list_teams)))
        .route("/teams/{id}", web::delete().to(delete_team))
        .service(web::scope("/admin").wrap(AuthMiddleware).route("/stats", web::get().to(admin_stats)))
        .service(web::redirect("/old-admin", "/new-admin"));

    HttpServer::new(|| {
        App::new()
            .wrap(Logger::default())
            .wrap(Compress::default())
            .service(health)
            .service(create_user)
            .service(get_user)
            .service(update_user)
            .service(delete_user)
            .service(docs_page)
            .service(legacy_login)
            .service(admin_summary)
            .service(api_scope)
            .service(web::redirect("/old-wiki", "/wiki"))
            .service(web::resource(dynamic_resource_path()).route(web::post().to(create_user)))
            .service(unknown_service)
            .route("/legacy", web::get().to(metrics))
    })
    .bind(("127.0.0.1", 8080))?
    .run()
    .await
}
