pub mod openapi;
pub mod yaml;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum RenderError {
    #[error("failed to render JSON value: {0}")]
    Json(#[from] serde_json::Error),
}
