use actix_web::{
    App, HttpRequest, HttpResponse, HttpServer, Responder, delete, get, post, put,
    web::{self, Json, Path, Query},
};
use actix_web::http::StatusCode;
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

#[get("/health")]
async fn health() -> impl Responder {
    HttpResponse::NoContent().finish()
}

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

fn dynamic_resource_path() -> String {
    "/dynamic".to_string()
}

#[actix_web::main]
async fn main() -> std::io::Result<()> {
    let api_scope = web::scope("/api")
        .service(web::resource("/teams").route(web::get().to(list_teams)))
        .route("/teams/{id}", web::delete().to(delete_team))
        .service(web::scope("/admin").route("/stats", web::get().to(admin_stats)));

    HttpServer::new(|| {
        App::new()
            .service(health)
            .service(create_user)
            .service(get_user)
            .service(update_user)
            .service(delete_user)
            .service(api_scope)
            .service(web::resource(dynamic_resource_path()).route(web::post().to(create_user)))
            .service(unknown_service)
            .route("/legacy", web::get().to(metrics))
    })
    .bind(("127.0.0.1", 8080))?
    .run()
    .await
}
