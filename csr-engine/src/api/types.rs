//! Types for the Anthropic Batch API.

use serde::{Deserialize, Serialize};

/// A single request in a batch.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchRequest {
    pub custom_id: String,
    pub prompt: String,
}

/// Batch status response.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchResponse {
    pub id: String,
    pub processing_status: String,
}

/// A single result item from a completed batch.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchResultItem {
    pub custom_id: String,
    pub narrative: String,
}
