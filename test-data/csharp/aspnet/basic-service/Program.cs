using BasicService.Controllers;
using Microsoft.AspNetCore.Builder;

var app = WebApplication.Create(args);

app.MapGet("/health", () => Results.Ok(new { status = "healthy" }));

var api = app.MapGroup("/api/v1");

api.MapGet("/users/{id}", (int id, string? search) =>
    Results.Ok(new { id, search }));

api.MapPost("/users", (CreateUserRequest request) =>
    Results.Created($"/api/v1/users/42", request));

api.MapPut("/users/{id}", (int id, UpdateUserRequest request) =>
    Results.NoContent());

api.MapDelete("/users/{id}", (int id) =>
    Results.NotFound());

api.MapPatch("/status/{code}", (int code) =>
    TypedResults.BadRequest());

app.Run();
