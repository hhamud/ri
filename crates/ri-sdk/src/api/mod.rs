//! API client for local or OpenAI-compatible chat providers.

pub mod client;
mod error;
pub mod models;
pub mod sse;

pub use client::{Client, ClientBuilder};
pub use error::provider_error_detail;
pub use models::{
    CachedModelInfo, ModelCapabilities, ModelDescriptor, ModelMetadata, ModelPricing,
    ModelsResponse,
};
