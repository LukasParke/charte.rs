use clap::ValueEnum;
use serde::Serialize;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum ResolverMode {
    SourceOnly,
    ManifestAware,
    VendoredSource,
    Resolved,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum GoAnalyzerMode {
    Legacy,
    Semantic,
}

impl Default for GoAnalyzerMode {
    fn default() -> Self {
        Self::Semantic
    }
}

impl Default for ResolverMode {
    fn default() -> Self {
        Self::ManifestAware
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct GenerateOptions {
    pub resolver_mode: ResolverMode,
    pub go_analyzer_mode: GoAnalyzerMode,
    pub goos: Option<String>,
    pub goarch: Option<String>,
    pub go_build_tags: Vec<String>,
    pub generated_source_policy: GeneratedSourcePolicy,
}

impl GenerateOptions {
    pub fn include_vendor(&self) -> bool {
        matches!(self.resolver_mode, ResolverMode::VendoredSource)
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum GeneratedSourcePolicy {
    Include,
    Exclude,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum OutputFormat {
    Json,
    Yaml,
}

impl Default for OutputFormat {
    fn default() -> Self {
        Self::Json
    }
}
impl Default for GeneratedSourcePolicy {
    fn default() -> Self {
        Self::Include
    }
}
