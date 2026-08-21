# python/flask Fixtures

These fixtures define the current supported surface for the `python/flask` adapter.

## Supported In This Pass

- `@app.route(path)` and `@blueprint.route(path)` decorators with literal URL rules; `methods=[...]` is honored, and routes without `methods` default to `GET` (Flask's implicit `HEAD`/`OPTIONS` additions are intentionally not expanded; only `GET` is emitted).
- `app.add_url_rule(rule, endpoint?, view_func, methods=[...])` with positional or keyword arguments; `view_func` is resolved to a local function definition for request/response analysis.
- `Blueprint("name", __name__, url_prefix="/x")` prefixes composed with `app.register_blueprint(bp, url_prefix="/y")` (the registration prefix is prepended to the blueprint's own prefix). The first registration of a blueprint wins.
- Nested blueprint registration: a blueprint registered onto another blueprint (`parent.register_blueprint(child, url_prefix="/z")`) accumulates the parent's effective prefix plus the registration prefix plus its own `url_prefix`. Repeated registrations still use the first registration's prefix.
- Flask rule tokens (`<id>`, `<converter:id>`) are normalized to OpenAPI `{id}` path parameters; the IR derives required string path parameters from the template.
- `request.args.get("x")` / `request.args["x"]` as optional query parameters.
- `request.headers.get("x")` as optional header parameters.
- `request.cookies.get("x")` as optional cookie parameters.
- `request.view_args["x"]` as required path parameters.
- `request.get_json()` and `request.json` as `application/json` request bodies; the schema stays unknown unless the target variable carries an annotation (`str`, `int`, `float`, `bool`, `bytes`, bare `dict`/`list`, or parameterized forms like `list[User]`/`dict[str, int]`). An annotation naming a known model (`payload: User = request.get_json()`) produces a `$ref` body.
- `request.form`, `request.form.get("x")`, and `request.form["x"]` as `application/x-www-form-urlencoded` bodies with the accessed fields as properties.
- `request.files`, `request.files.get("x")`, and `request.files["x"]` as `multipart/form-data` bodies; accessed form fields are merged into the multipart schema.
- `jsonify(value)` responses with inline schemas inferred from dict/list/scalar literals, `$ref`s for model instantiations (`jsonify(Item(...))`, including through tracked variables like `order = Order(...)` and lists of models), and fallback to a typed return annotation (`-> UserEnvelope`) when the JSON schema is otherwise unknown (200, `application/json`).
- Tuple returns: `return value, status` and `return value, status, {header: value, ...}` with literal integer statuses and literal header values.
- `make_response(value, status)` including `make_response(jsonify(...), status)`.
- `Response(status=...)` responses without content.
- `redirect(url, code=...)` responses with a `Location` response header.
- `abort(status)` error responses without content.
- Variables assigned from `jsonify(...)`/`make_response(...)` tracked through `return variable`, including `<variable>.headers["Name"] = value` response headers.
- Bare string returns (`return "", 204` becomes a 204 without content; non-empty strings become `text/html`).
- Unrecognized return values still produce a default response with the tuple status (or 200) and no content.
- Handler docstrings (the first plain string statement of a named, locally-defined view function, including handlers resolved through `view_func=`) are lifted into the OpenAPI operation `description`; common indentation and outer blank lines are stripped.
- `@app.before_request` / `@bp.before_request` decorated functions (bare attribute form and call form) become `MiddlewareFact`s applied to every route of their scope: app hooks apply to all routes whose registration root is that app (including routes on blueprints mounted onto it, directly or transitively), blueprint hooks only to routes registered on that blueprint or on blueprints mounted beneath it. Middleware `order` follows source order of the hook declarations, and each fact records the owning app/blueprint as its `router`.
- Security promotion is a documented NAME HEURISTIC (not explicit metadata): a before-request hook whose function name contains `auth`, `login_required`, `permission`, `token`, `jwt`, or `api_key` (case-insensitive) additionally promotes every affected route with a `SecurityFact` using an implicit session-cookie scheme (`apiKey` type, cookie named `session`) named after the hook function. Hooks without a matching name (e.g. `logging_hook`, `audit_hook`) stay middleware-only.

## Named Component Schemas

- `@dataclass`-decorated classes and Pydantic `BaseModel` subclasses are extracted as named schemas into `components.schemas`. Fields need type annotations; primitives map to OpenAPI primitives, `Optional[X]`/`X | None` become nullable and never required, nested model-typed fields become `$ref`s, collections parameterize their items, and fields with defaults are not required.
- Model classes are collected from every Python file in the workspace, including modules that do not import Flask themselves.

## Known Unsupported Or Partial Cases

- Dynamic URL rules (variables, f-strings, concatenated non-literals, or any non-literal first argument to `route`/`add_url_rule`) emit `CHARTE_RS_FLASK_DYNAMIC_RULE` and the route is skipped; the `dynamic_route` route in `basic-service` locks this in.
- Flask's implicit `HEAD`/`OPTIONS` methods are documented behavior but are not expanded into operations.
- `endpoint=` names are ignored for operation identity; the view function name is used as the handler.
