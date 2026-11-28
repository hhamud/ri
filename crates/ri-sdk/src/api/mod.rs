//! API client for local or OpenAI-compatible chat providers.

pub mod client;
mod error;
pub mod models;
pub mod sse;

pub use client::{Client, ClientBuilder};
pub use error::{context_length_rejection, provider_error_detail, ContextLengthRejection};
pub use models::{
    CachedModelInfo, ModelCapabilities, ModelDescriptor, ModelMetadata, ModelPricing,
    ModelsResponse,
};
