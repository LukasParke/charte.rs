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
- Pydantic `BaseModel` request bodies referencing named component schemas;
  model fields with `Optional[...]` render not-required.
- Responses from `response_model` (primary source), literal dict/list returns
  (low-confidence inline schemas), and `response_class=` media types via the
  response-class table (`JSONResponse` -> `application/json`,
  `PlainTextResponse` -> `text/plain`, ...).

## Known Unsupported Or Partial Cases

- Dynamic path expressions (`f"/x/{var}"`, variables) are skipped with
  `CHARTE_RS_FASTAPI_DYNAMIC_PATH`.
- `Depends(...)` dependencies are skipped silently (no request-body impact);
  documented as out of scope.
- Validation constraints from `Field(...)` are recorded as constraint evidence
  but only partially mapped to OpenAPI keywords.
