// Selective warning suppression for ported code
#![cfg_attr(not(feature = "strict"), allow(dead_code))]
#![cfg_attr(not(feature = "strict"), allow(unused_variables))]
#![cfg_attr(not(feature = "strict"), allow(unused_imports))]

pub mod appimage;
pub mod audit;
pub mod chat;
#[cfg(windows)]
pub(crate) mod child_job;
pub mod code_map;
pub mod code_review;
pub mod compute;
pub mod config;
pub mod connectors;
pub mod design_check;
pub mod download_retry;
pub mod embeddings;
pub mod engine;
pub mod folder_sync;
pub mod harness;
pub mod inbox;
pub mod indexing;
pub mod lazy_model;
pub mod library_mcp;
pub mod listen;
pub mod local_models;
pub mod log_safe;
pub mod path_case;
pub mod processing;
pub mod rag_engine;
pub mod recall;
pub mod reranking;
pub mod research;
pub mod search;
pub mod space;
pub mod statements;
pub mod storage;
pub mod table_refinement;
pub mod types;
pub mod user_memory;
pub mod visuals;
pub mod voice;
pub mod whats_new;
pub mod workspaces;

// Ported modules from old shodh-rag
pub mod agent;
pub mod llm;
pub mod rag;

// Re-export primary types for convenience
pub use config::RAGConfig;
pub use rag_engine::{RAGEngine, SearchModels};
pub use types::{
    Citation, ComprehensiveResult, DocumentFormat, MetadataFilter, SimpleSearchResult,
};

// Re-export comprehensive_system types for backward compatibility
pub mod comprehensive_system {
    pub use crate::config::RAGConfig as ComprehensiveRAGConfig;
    pub use crate::rag_engine::RAGEngine as ComprehensiveRAG;
    pub use crate::types::{Citation, ComprehensiveResult, DocumentFormat, SimpleSearchResult};
}

// Re-export LLM types
pub use llm::{
    ApiProvider, GenerationConfig, LLMConfig, LLMManager, LLMMode, MemoryUsage, ProviderInfo,
};

// Re-export common types
pub use anyhow::{Error, Result};
pub use uuid::Uuid;
