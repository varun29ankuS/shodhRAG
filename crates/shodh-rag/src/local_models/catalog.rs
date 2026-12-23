//! What Shodh downloads for its built-in models, pinned: one llama.cpp release
//! for the server, and a short list of models with the revision, size and
//! SHA-256 of each file.
//!
//! The server's hashes are GitHub's published asset digests, compared with the
//! downloaded archives when the pin was made. The models' hashes are Hugging
//! Face's LFS object ids (SHA-256 of the file) at the pinned revisions.

use crate::embeddings::model_store::ModelArtifact;

const GIB: u64 = 1024 * 1024 * 1024;

/// The pinned llama.cpp release (<https://github.com/ggml-org/llama.cpp>, MIT).
pub const SERVER_BUILD: &str = "b13642";

/// Tokens a built-in model works with at once: the prompt, what its tools
/// return, and its answer. Shodh's own instructions and tools take about a third.
pub const CONTEXT_TOKENS: u32 = 32_768;

/// The server's archive for one platform.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServerArchive {
    /// The release asset's name.
    pub file: &'static str,
    pub sha256: &'static str,
    pub size: u64,
}

/// Every archive Shodh installs. On Windows and Linux it is the Vulkan build:
/// the CPU build's files plus one Vulkan library, so one download serves both.
/// The macOS build has Metal.
pub const SERVER_ARCHIVES: [(&str, &str, ServerArchive); 5] = [
    (
        "windows",
        "x86_64",
        ServerArchive {
            file: "llama-b13642-bin-win-vulkan-x64.zip",
            sha256: "bc28e0f0d391e16449a807cea6ff3ab49b036aaab85c621f5e629d81a30db3b8",
            size: 31_158_122,
        },
    ),
    (
        "windows",
        "aarch64",
        ServerArchive {
            file: "llama-b13642-bin-win-vulkan-arm64.zip",
            sha256: "561f0c28623f736c405e1cbb3bd2ee2d87a55532c8a3cdb24515713319bdf48d",
            size: 20_311_225,
        },
    ),
    (
        "macos",
        "aarch64",
        ServerArchive {
            file: "llama-b13642-bin-macos-arm64.tar.gz",
            sha256: "cd5db71ee7df422755713c3d94a3efd8d4bc4c4f58b8ec16f9dc8df11273ebcc",
            size: 17_904_610,
        },
    ),
    (
        "linux",
        "x86_64",
        ServerArchive {
            file: "llama-b13642-bin-ubuntu-vulkan-x64.tar.gz",
            sha256: "67486149d89cde5212721e86f3fb8fa10a6f9355162f908f5e93db69fb76d1bc",
            size: 29_499_136,
        },
    ),
    (
        "linux",
        "aarch64",
        ServerArchive {
            file: "llama-b13642-bin-ubuntu-vulkan-arm64.tar.gz",
            sha256: "319cf1e3ead78006cb7e8a9455dc1eca3cf6bf3beac0748b42e7b4486d3998fc",
            size: 24_925_266,
        },
    ),
];

/// The server's archive for this computer, if there is one.
pub fn server_archive() -> Option<ServerArchive> {
    SERVER_ARCHIVES
        .iter()
        .find(|(os, arch, _)| *os == std::env::consts::OS && *arch == std::env::consts::ARCH)
        .map(|(_, _, archive)| *archive)
}

impl ServerArchive {
    /// The archive as a pinned download into the store's `runtime` folder.
    pub fn artifact(&self) -> ModelArtifact {
        ModelArtifact {
            name: "Local model engine".to_string(),
            url: format!(
                "https://github.com/ggml-org/llama.cpp/releases/download/{SERVER_BUILD}/{}",
                self.file
            ),
            sha256: self.sha256.to_string(),
            size: self.size,
            relative_path: format!("runtime/{}", self.file),
        }
    }
}

/// How a model picks its next word: its card's values for answers without a
/// reasoning part.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sampling {
    pub temperature: f32,
    pub top_p: f32,
    pub top_k: u32,
    pub min_p: f32,
    pub presence_penalty: f32,
}

/// A model Shodh offers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CuratedModel {
    /// The id chats use (`qwen3.5-4b`), also its folder.
    pub id: &'static str,
    /// The name people see.
    pub name: &'static str,
    /// Its licence (SPDX), shown with it. Every one allows commercial use.
    pub license: &'static str,
    /// The Hugging Face repository and the pinned revision of it.
    pub repo: &'static str,
    pub revision: &'static str,
    pub file: &'static str,
    pub sha256: &'static str,
    pub size: u64,
    /// The computer memory it is meant for, as sold (8, 16, 32 GB).
    pub memory_gb: u32,
    pub sampling: Sampling,
}

/// Qwen3.5's and Qwen3.6's cards give the same values for answers without a
/// reasoning part.
const QWEN_SAMPLING: Sampling = Sampling {
    temperature: 0.7,
    top_p: 0.8,
    top_k: 20,
    min_p: 0.0,
    presence_penalty: 1.5,
};

/// The models Shodh offers, smallest first.
pub const MODELS: [CuratedModel; 3] = [
    CuratedModel {
        id: "qwen3.5-4b",
        name: "Qwen3.5 4B",
        license: "Apache-2.0",
        repo: "ggml-org/Qwen3.5-4B-GGUF",
        revision: "8d43d974efc48399cb58957ad49c8b26bf5a109c",
        file: "Qwen3.5-4B-Q4_K_M.gguf",
        sha256: "217002fa8008ef4fc6d548353a3aebef055a96e6ff8e0e2c0953ef8254a89c14",
        size: 3_032_091_584,
        memory_gb: 8,
        sampling: QWEN_SAMPLING,
    },
    CuratedModel {
        id: "qwen3.5-9b",
        name: "Qwen3.5 9B",
        license: "Apache-2.0",
        repo: "unsloth/Qwen3.5-9B-GGUF",
        revision: "3885219b6810b007914f3a7950a8d1b469d598a5",
        file: "Qwen3.5-9B-Q4_K_M.gguf",
        sha256: "03b74727a860a56338e042c4420bb3f04b2fec5734175f4cb9fa853daf52b7e8",
        size: 5_680_522_464,
        memory_gb: 16,
        sampling: QWEN_SAMPLING,
    },
    CuratedModel {
        id: "qwen3.6-35b-a3b",
        name: "Qwen3.6 35B",
        license: "Apache-2.0",
        repo: "ggml-org/Qwen3.6-35B-A3B-GGUF",
        revision: "52f9f9b8052fb9c8b69bba4a95eda0f319ac3d2a",
        file: "Qwen3.6-35B-A3B-Q4_K_M.gguf",
        sha256: "f4ffe03c9139e6a905a5d346f77d9fabdd179367c3280dfd005d1e75ca5ed8c8",
        size: 20_542_732_576,
        memory_gb: 32,
        sampling: QWEN_SAMPLING,
    },
];

/// The offered model called `id`.
pub fn curated(id: &str) -> Option<&'static CuratedModel> {
    MODELS.iter().find(|m| m.id == id)
}

impl CuratedModel {
    /// The model's file as a pinned download.
    pub fn artifact(&self) -> ModelArtifact {
        ModelArtifact {
            name: self.name.to_string(),
            url: format!(
                "https://huggingface.co/{}/resolve/{}/{}",
                self.repo, self.revision, self.file
            ),
            sha256: self.sha256.to_string(),
            size: self.size,
            relative_path: format!("models/{}/{}", self.id, self.file),
        }
    }

    /// Whether a computer has the memory for it: its own, or a graphics card
    /// that holds the whole model. A computer reports a little less than it is
    /// sold with (firmware and graphics keep some), hence the eighth.
    pub fn fits(&self, computer: &Computer) -> bool {
        let sold = u64::from(self.memory_gb) * GIB;
        computer.memory_bytes >= sold - sold / 8 || self.fits_on_card(computer)
    }

    /// Whether a graphics card with its own memory holds the model and its
    /// working memory.
    fn fits_on_card(&self, computer: &Computer) -> bool {
        computer
            .graphics_memory_bytes
            .is_some_and(|card| card >= self.size + self.size / 8 + GIB)
    }
}

/// What this computer has, for choosing a model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Computer {
    pub memory_bytes: u64,
    /// The memory of its largest graphics card with memory of its own.
    pub graphics_memory_bytes: Option<u64>,
    /// Apple silicon: the graphics processor uses the computer's memory.
    pub unified_memory: bool,
}

/// The model to suggest for `computer`; `None` when it has too little memory for
/// any.
///
/// The largest that fits, except that the 9B model needs a graphics processor to
/// answer at a comfortable speed: every word reads all of it, while the 35B one
/// reads about a tenth of its weights (a mixture of experts). Without one, a
/// 16 GB computer is offered the 4B model.
pub fn recommended(computer: &Computer) -> Option<&'static CuratedModel> {
    MODELS.iter().rev().find(|model| {
        model.fits(computer)
            && (model.id != "qwen3.5-9b" || computer.unified_memory || model.fits_on_card(computer))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn computer(memory_gb: u64, card_gb: Option<u64>, unified: bool) -> Computer {
        Computer {
            // As Windows reports it: a few hundred MB short of what is sold.
            memory_bytes: memory_gb * GIB - 300 * 1024 * 1024,
            graphics_memory_bytes: card_gb.map(|gb| gb * GIB),
            unified_memory: unified,
        }
    }

    fn pick(memory_gb: u64, card_gb: Option<u64>, unified: bool) -> Option<&'static str> {
        recommended(&computer(memory_gb, card_gb, unified)).map(|m| m.id)
    }

    #[test]
    fn the_suggestion_follows_memory_and_graphics() {
        assert_eq!(pick(4, None, false), None);
        assert_eq!(pick(8, None, false), Some("qwen3.5-4b"));
        assert_eq!(pick(8, None, true), Some("qwen3.5-4b"));
        // 16 GB: the 9B model only where a graphics processor runs it.
        assert_eq!(pick(16, None, false), Some("qwen3.5-4b"));
        assert_eq!(pick(16, Some(4), false), Some("qwen3.5-4b"));
        assert_eq!(pick(16, Some(8), false), Some("qwen3.5-9b"));
        assert_eq!(pick(16, None, true), Some("qwen3.5-9b"));
        assert_eq!(pick(24, None, true), Some("qwen3.5-9b"));
        assert_eq!(pick(32, None, false), Some("qwen3.6-35b-a3b"));
        assert_eq!(pick(64, Some(8), false), Some("qwen3.6-35b-a3b"));
        // A large card holds the large model whatever the computer's memory.
        assert_eq!(pick(16, Some(32), false), Some("qwen3.6-35b-a3b"));
    }

    #[test]
    fn every_download_is_pinned() {
        let artifacts: Vec<ModelArtifact> = MODELS
            .iter()
            .map(CuratedModel::artifact)
            .chain(SERVER_ARCHIVES.iter().map(|(_, _, a)| a.artifact()))
            .collect();
        let mut paths = std::collections::BTreeSet::new();
        for artifact in &artifacts {
            assert_eq!(artifact.sha256.len(), 64, "{}", artifact.name);
            assert!(
                artifact
                    .sha256
                    .chars()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
                "{}",
                artifact.name
            );
            assert!(artifact.size > 1_000_000, "{}", artifact.name);
            assert!(artifact.url.starts_with("https://"), "{}", artifact.url);
            assert!(!artifact.url.contains("/resolve/main/"), "{}", artifact.url);
            assert!(paths.insert(artifact.relative_path.clone()));
        }
        for (_, _, archive) in &SERVER_ARCHIVES {
            assert!(archive.file.contains(SERVER_BUILD), "{}", archive.file);
        }
        for model in &MODELS {
            assert_eq!(model.revision.len(), 40, "{}", model.id);
            assert_eq!(model.license, "Apache-2.0");
            assert!(crate::harness::model::is_valid_model_id(model.id));
        }
        assert!(MODELS.windows(2).all(|m| m[0].size < m[1].size));
        assert!(
            server_archive().is_some(),
            "this platform has a server build"
        );
    }
}
