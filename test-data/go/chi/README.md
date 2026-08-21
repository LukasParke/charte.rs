# go/chi Fixtures

These fixtures define the current supported surface for the `go/chi` adapter.

## Supported In This Pass

- `chi.NewRouter()` router detection and per-file route collection.
- Direct method registrations `r.Get/Post/Put/Patch/Delete/Options/Head/Connect/Trace(path, handler)`.
- `r.Method(method, path, handler)` and `r.MethodFunc(method, path, handlerFunc)` with literal HTTP methods.
- `r.Route(prefix, func(r chi.Router) { ... })` prefix composition, including nested `Route` groups.
- `r.Group(func(r chi.Router) { ... })` middleware-scoped groups (no prefix change).
- `r.Mount(prefix, childRouter)` for child routers created in the same file via `chi.NewRouter()`, including multiple mounts of the same child.
- Router middleware evidence from `r.Use(middleware...)`, inherited by nested `Route`/`Group` scopes and by mounted children when the `Use` precedes the `Mount` statement.
- Per-route middleware evidence from `r.With(middleware...).Get(path, handler)` chains.
- Middleware short-circuit effects analyzed before the obvious `ServeHTTP` handoff: `WriteHeader` statuses, `http.Error` statuses as `text/plain` responses, and header-only default responses.
- Bearer-auth promotion (heuristic): middleware whose NAME hints at auth (`auth`, `bearer`, `token`, `claim`, ...) or whose source reads `Authorization`/`Bearer` tokens yields `bearerAuth` SecurityFacts; API-key promotion from middleware that reads an api-key-shaped header.
- Go `//` doc comment runs directly above handler functions lifted into operation descriptions (`chi_doc_comment`); every route referencing a documented handler inherits the text. This is an explicit-comment lift, not a heuristic.
- Handler usage for `chi.URLParam(r, "id")` (required path parameters), `r.URL.Query().Get("name")`, `r.Header.Get("name")`, and `r.Cookie("name")`.
- Typed parameter inference from obvious `strconv` conversion calls.
- JSON request bodies from `json.NewDecoder(r.Body).Decode(&target)` and `json.Unmarshal(..., &target)` when the target variable type is locally resolvable.
- Form request bodies from `FormValue`, `PostFormValue`, `ParseForm`, `ParseMultipartForm`, and `FormFile` (`multipart/form-data` when multipart parsing or file fields are present).
- Raw request bodies from `io.ReadAll(r.Body)` as `application/octet-stream` binary schemas when no JSON unmarshal follows.
- Response statuses from `w.WriteHeader`, `http.Error`, and `http.Redirect` (with a `Location` response header).
- JSON responses from `json.NewEncoder(w).Encode(value)` and `json.Marshal(value)` plus `w.Write(bytes)` when the value type or composite literal type is locally resolvable.
- Literal raw JSON responses written with `w.Write([]byte(...))`.
- Text responses from `fmt.Fprint` and `fmt.Fprintf`.
- Response headers and static header values from `w.Header().Set` and `w.Header().Add`.
- Go model schemas from local module source: structs with JSON tags, nullable pointers, slices, maps, primitive aliases, embedded-field promotion (`allOf`), validation/binding tag constraints, well-known `time`, `json.RawMessage`, and UUID-shaped types.
- Anonymous inline handlers (`r.Get("/", func(w http.ResponseWriter, r *http.Request) { ... })`) with synthetic ids and full request/response analysis through the normal scanners.
- Package-level string constants, simple local string variables, and simple string concatenations for route paths.
- Chi regex path templates such as `{id:[0-9]+}` normalized to OpenAPI `{id}`, with the regex preserved as a path parameter `pattern` constraint.
- Qualified local-package function handlers resolved through the Go module index.

## Known Unsupported Or Partial Cases

- Dynamic path construction such as `fmt.Sprintf`, environment-driven paths, and function-call-derived paths emit `CHARTE_RS_CHI_DYNAMIC_PATH`; no route fact is produced.
- `Mount` of a router variable that is not a `chi.NewRouter()` value defined in the same file emits `CHARTE_RS_CHI_UNRESOLVED_MOUNT`; cross-file mount composition is not modeled.
- Handlers that cannot be statically named emit `CHARTE_RS_CHI_UNRESOLVED_HANDLER`; handlers matching multiple indexed functions emit `CHARTE_RS_CHI_AMBIGUOUS_HANDLER`.
- Request body decode targets whose variable type cannot be resolved locally emit `CHARTE_RS_CHI_UNRESOLVED_REQUEST_BODY_TARGET`.
- Middleware functions that cannot be resolved in the index emit `CHARTE_RS_CHI_UNRESOLVED_MIDDLEWARE_EFFECTS` unless the name alone indicates auth.
- Middleware analysis only scans behavior before an obvious `ServeHTTP` handoff; claim mappings and token-validation metadata beyond bearer/API-key detection are not modeled for chi.
- Routers created inside one function and registered in another are not correlated; scope tracking is per function body.
- Function literals other than `Route`/`Group` closures and inline route handlers (for example goroutine bodies) are not traversed for chi constructs.
