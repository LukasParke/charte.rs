# python/flask Fixtures

These fixtures define the current supported surface for the `python/flask` adapter.

## Supported In This Pass

- `@app.route(path)` and `@blueprint.route(path)` decorators with literal URL rules; `methods=[...]` is honored, and routes without `methods` default to `GET` (Flask's implicit `HEAD`/`OPTIONS` additions are intentionally not expanded; only `GET` is emitted).
- `app.add_url_rule(rule, endpoint?, view_func, methods=[...])` with positional or keyword arguments; `view_func` is resolved to a local function definition for request/response analysis.
- `Blueprint("name", __name__, url_prefix="/x")` prefixes composed with `app.register_blueprint(bp, url_prefix="/y")` (the registration prefix is prepended to the blueprint's own prefix). The first registration of a blueprint wins.
- Flask rule tokens (`<id>`, `<converter:id>`) are normalized to OpenAPI `{id}` path parameters; the IR derives required string path parameters from the template.
- `request.args.get("x")` / `request.args["x"]` as optional query parameters.
- `request.headers.get("x")` as optional header parameters.
- `request.cookies.get("x")` as optional cookie parameters.
- `request.view_args["x"]` as required path parameters.
- `request.get_json()` and `request.json` as `application/json` request bodies; the schema stays unknown unless the target variable carries a simple annotation (`str`, `int`, `float`, `bool`, `bytes`, `dict`, `list`).
- `request.form`, `request.form.get("x")`, and `request.form["x"]` as `application/x-www-form-urlencoded` bodies with the accessed fields as properties.
- `request.files`, `request.files.get("x")`, and `request.files["x"]` as `multipart/form-data` bodies; accessed form fields are merged into the multipart schema.
- `jsonify(value)` responses with inline schemas inferred from dict/list/scalar literals (200, `application/json`).
- Tuple returns: `return value, status` and `return value, status, {header: value, ...}` with literal integer statuses and literal header values.
- `make_response(value, status)` including `make_response(jsonify(...), status)`.
- `Response(status=...)` responses without content.
- `redirect(url, code=...)` responses with a `Location` response header.
- `abort(status)` error responses without content.
- Variables assigned from `jsonify(...)`/`make_response(...)` tracked through `return variable`, including `<variable>.headers["Name"] = value` response headers.
- Bare string returns (`return "", 204` becomes a 204 without content; non-empty strings become `text/html`).
- Unrecognized return values still produce a default response with the tuple status (or 200) and no content.

## Known Unsupported Or Partial Cases

- Dynamic URL rules (variables, f-strings, concatenated non-literals, or any non-literal first argument to `route`/`add_url_rule`) emit `CHARTE_RS_FLASK_DYNAMIC_RULE` and the route is skipped; the `dynamic_route` route in `basic-service` locks this in.
- Flask's implicit `HEAD`/`OPTIONS` methods are documented behavior but are not expanded into operations.
- Nested blueprint registration (a blueprint registered onto another blueprint) is not composed; only direct `app.register_blueprint` mounts are.
- Repeated `register_blueprint` calls for the same blueprint use the first registration's prefix.
- `endpoint=` names are ignored for operation identity; the view function name is used as the handler.
- Named DTO schemas (dataclasses, Pydantic models) are not extracted; response/request schemas are inline or unknown.
