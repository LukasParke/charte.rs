# python/fastapi Fixtures

These fixtures define the current supported surface for the `python/fastapi`
adapter. The `basic-service` fixture is the reference contract for this
adapter.

## Supported In This Pass

- Route decorators on `FastAPI` apps and `APIRouter` instances:
  `@app.get/post/put/patch/delete/options/head(path)` and the `@router.*`
  equivalents.
- `@app.api_route(path, methods=[...])` / `@router.api_route(...)`.
- `APIRouter(prefix=..., tags=[...], responses=..., dependencies=...)` and
  `app.include_router(router, prefix="/api/v1", tags=...)` composition to a
  fixed point: mounted routes live under
  `<target-prefix>/<mount-prefix>/<router-own-prefix>`, inheriting the mount's
  and target's tags, extra responses, and dependencies.
- Metadata: decorator `summary`, `description`, `response_description`,
  `status_code`, `response_model`, `responses={...}`, `deprecated=True`
  (recorded in provenance; OpenAPI `deprecated` is not rendered).
- Parameters from function signatures with type annotations; `Path(...)`,
  `Query(...)`, `Header(...)`, `Cookie(...)`, `Body(...)`, `Form(...)`,
  `File(...)` markers set location/required/constraints, including
  `Annotated[Type, Query(...)]` form; defaults make parameters optional.
  Required (no-default) parameters are extracted as well.
- Pydantic `BaseModel` request bodies referencing named component schemas;
  model fields with `Optional[...]` render not-required.
- Responses from `response_model` (primary source), literal dict/list returns
  (low-confidence inline schemas), and `response_class=` media types via the
  response-class table (`JSONResponse` -> `application/json`,
  `PlainTextResponse` -> `text/plain`, ...).
- `response_model=list[Model]` renders an array-of-`$ref` response;
  `response_model=Model | None` (and `Optional[Model]`) renders a nullable
  `$ref` response.
- Grouping tags: router-level `APIRouter(tags=[...])`, decorator
  `tags=[...]`, and `include_router(tags=...)` all flow to each route and are
  emitted as `tag` facts (`fastapi_tags`); the renderer produces operation
  `tags` and the document-level `tags` array.
- Handler docstrings: the first string statement of a route handler's body is
  lifted as a `description` fact (`fastapi_doc_comment`, `inspect.cleandoc`-
  style dedent) and rendered as the OpenAPI operation `description`; an
  explicit decorator `description=` takes precedence.
- Validation constraints from `Field(...)` / `Query(...)` / `Path(...)`
  metadata map to OpenAPI keywords: `gt/ge/lt/le` ->
  `exclusiveMinimum`/`minimum`/`exclusiveMaximum`/`maximum`,
  `min_length/max_length` -> `minLength`/`maxLength`, `regex` -> `pattern`.
- Route/router dependencies: `dependencies=[Depends(fn)]` on
  `APIRouter(...)` / `FastAPI(...)` / route decorators and
  `include_router(..., dependencies=...)` emit a `middleware` fact per
  dependency callable (`fastapi_dependency`, name = callee identifier,
  order = list position); router-level dependencies are inherited down
  include chains like tags.
- Security dependencies: module-level `fastapi.security` instances —
  `OAuth2PasswordBearer`/`OAuth2AuthorizationCodeBearer`/`HTTPBearer` ->
  HTTP bearer scheme, `HTTPBasic` -> HTTP basic scheme, `APIKeyHeader` ->
  apiKey header scheme (explicit `name=` argument, falling back to the
  variable name) — used as `param = Depends(scheme_var)`,
  `param = Depends(Security(scheme_var))`, or
  `param = Security(scheme_var)` emit a `security` fact named after the
  variable (`fastapi_security_dependency`); the parameter itself is
  excluded from the operation's parameter list.
- Any other `Depends(...)` handler parameter stays injection wiring: it
  produces neither a parameter nor a security fact.

## Known Unsupported Or Partial Cases

- Dynamic path expressions (`f"/x/{var}"`, variables) are skipped with
  `CHARTE_RS_FASTAPI_DYNAMIC_PATH`; exercised by the negative case in
  `basic-service`.
- Non-security `Depends(...)` handler parameters produce no request-body
  impact and no API surface (locked by the negative case in
  `basic-service`).
