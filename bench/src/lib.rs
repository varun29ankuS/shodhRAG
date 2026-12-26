//! Throwaway: the voice's own files, with only what they need round them.
pub mod embeddings {
    pub mod model_store {
        pub struct ModelArtifact { pub name: String, pub url: String, pub sha256: String, pub size: u64, pub relative_path: String }
        pub struct ModelStore(Vec<ModelArtifact>);
        impl ModelStore { pub fn with_artifacts(_: impl Into<std::path::PathBuf>, a: Vec<ModelArtifact>) -> Self { Self(a) }
            pub fn total_bytes(&self) -> u64 { self.0.iter().map(|a| a.size).sum() } }
    }
}
pub mod processing { pub mod ocr {
    #[path = "../../../../crates/shodh-rag/src/processing/ocr/priority.rs"]
    pub mod priority;
} }
#[path = "../../crates/shodh-rag/src/voice/mod.rs"]
pub mod voice;
