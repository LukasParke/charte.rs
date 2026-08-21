use clap::ValueEnum;
use serde::Serialize;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, ValueEnum)]
#[serde(rename_all = "kebab-case")]
#[derive(Default)]
pub enum ResolverMode {
    SourceOnly,
    #[default]
    ManifestAware,
    VendoredSource,
    Resolved,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, ValueEnum)]
#[serde(rename_all = "kebab-case")]
#[derive(Default)]
pub enum GoAnalyzerMode {
    Legacy,
    #[default]
    Semantic,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct GenerateOptions {
    pub resolver_mode: ResolverMode,
    pub go_analyzer_mode: GoAnalyzerMode,
    pub goos: Option<String>,
    pub goarch: Option<String>,
    pub go_build_tags: Vec<String>,
    pub generated_source_policy: GeneratedSourcePolicy,
    /// Global URL prefix prepended to every rendered path (also emitted as
    /// the document's `servers` entry), e.g. `/api/v1`.
    pub base_path: Option<String>,
}
impl GenerateOptions {
    pub fn include_vendor(&self) -> bool {
        matches!(self.resolver_mode, ResolverMode::VendoredSource)
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, ValueEnum)]
#[serde(rename_all = "kebab-case")]
#[derive(Default)]
pub enum GeneratedSourcePolicy {
    #[default]
    Include,
    Exclude,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, ValueEnum)]
#[serde(rename_all = "kebab-case")]
#[derive(Default)]
pub enum OutputFormat {
    #[default]
    Json,
    Yaml,
}
