pub mod csharp;
pub mod go;
pub mod java;
pub mod python;
pub mod rust;
pub mod typescript;

use crate::{
    config::GenerateOptions,
    diagnostics::Diagnostic,
    facts::ExtractionFact,
    parser::ParsedFile,
    workspace::{Language, Workspace},
};

/// Shared context handed to every framework adapter.
///
/// Adapters filter [`ParsedFile`]s down to the language they support and detect
/// framework usage via [`FrameworkAdapter::matches`]. Go adapters (mux, chi) do not
/// use this path: they run on a dedicated branch because they need the Go module
/// graph and semantic index.
pub struct AdapterContext<'a> {
    pub workspace: &'a Workspace,
    pub options: &'a GenerateOptions,
    pub parsed_files: &'a [ParsedFile],
}

/// Allocates deterministic, zero-padded fact IDs that continue from any facts
/// already emitted earlier in the run. Every adapter seeds one of these from
/// `facts.len()` so IDs are stable and collision-free across adapters.
///
/// Route facts use the prefix `"route"`; sub-facts use their kind
/// (`"parameter"`, `"request-body"`, `"response"`, `"schema"`, `"middleware"`,
/// `"handler"`, `"security"`, `"route-constraint"`), matching the go/mux reference.
#[derive(Debug)]
pub struct FactIdAllocator {
    next: usize,
}

impl FactIdAllocator {
    pub fn new(existing_fact_count: usize) -> Self {
        Self {
            next: existing_fact_count + 1,
        }
    }

    pub fn next_id(&mut self, prefix: &str) -> String {
        let id = format!("{prefix}-{:04}", self.next);
        self.next += 1;
        id
    }
}

/// A framework adapter turns parsed source into language-agnostic
/// [`ExtractionFact`]s. Adapters never emit OpenAPI directly; the shared IR and
/// renderer handle that.
pub trait FrameworkAdapter {
    /// Stable identifier, e.g. `"typescript/express"`.
    fn id(&self) -> &'static str;
    fn language(&self) -> Language;
    /// Framework name, e.g. `"express"`.
    fn framework(&self) -> &'static str;
    /// True when the workspace actually uses this framework.
    fn matches(&self, context: &AdapterContext<'_>) -> bool;
    fn extract(
        &self,
        context: &AdapterContext<'_>,
        facts: &mut Vec<ExtractionFact>,
        diagnostics: &mut Vec<Diagnostic>,
    );
}

/// All non-Go framework adapters. Go adapters (mux, chi) run on a dedicated path.
pub fn framework_adapters() -> Vec<Box<dyn FrameworkAdapter>> {
    vec![
        Box::new(typescript::express::ExpressAdapter),
        Box::new(typescript::fastify::FastifyAdapter),
        Box::new(typescript::hono::HonoAdapter),
        Box::new(typescript::nestjs::NestjsAdapter),
        Box::new(typescript::koa::KoaAdapter),
        Box::new(typescript::nextjs::NextjsAdapter),
        Box::new(csharp::aspnet::AspnetAdapter),
        Box::new(typescript::sveltekit::SveltekitAdapter),
        Box::new(python::fastapi::FastapiAdapter),
        Box::new(python::flask::FlaskAdapter),
        Box::new(java::jaxrs::JaxrsAdapter),
        Box::new(java::spring::SpringAdapter),
        Box::new(rust::axum::AxumAdapter),
        Box::new(rust::actix::ActixAdapter),
    ]
}
