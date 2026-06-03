use std::cmp::Ordering;

use serde::Serialize;

use crate::facts::SourceSpan;

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Error,
    Warning,
    Info,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Diagnostic {
    pub schema_version: u16,
    pub code: String,
    pub severity: Severity,
    pub message: String,
    pub adapter_id: Option<String>,
    pub source_span: Option<SourceSpan>,
    pub affects_output_validity: bool,
}

impl Diagnostic {
    pub fn warning(
        code: impl Into<String>,
        message: impl Into<String>,
        adapter_id: Option<String>,
        source_span: Option<SourceSpan>,
    ) -> Self {
        Self {
            schema_version: 1,
            code: code.into(),
            severity: Severity::Warning,
            message: message.into(),
            adapter_id,
            source_span,
            affects_output_validity: false,
        }
    }
}

impl Ord for Diagnostic {
    fn cmp(&self, other: &Self) -> Ordering {
        (
            self.source_span.as_ref(),
            &self.code,
            &self.message,
            &self.adapter_id,
        )
            .cmp(&(
                other.source_span.as_ref(),
                &other.code,
                &other.message,
                &other.adapter_id,
            ))
    }
}

impl PartialOrd for Diagnostic {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
