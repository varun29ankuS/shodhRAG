//! The email tools' reach into the Library: the files a draft may attach, and where a
//! message's attachment is saved. The same rules as `download_file`: only inside an indexed
//! folder, never over a file, and only the kinds of file Shodh reads, by their content too.

use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;

use sha2::{Digest, Sha256};
use shodh_rag::audit::payload::{source_change, ChangeOrigin};
use shodh_rag::audit::AuditEventType;
use shodh_rag::connectors::email::tools::EMAIL_SAVE_ATTACHMENT;
use shodh_rag::connectors::email::{LibraryFile, SavePlan};
use shodh_rag::harness::tools::{ToolContext, ToolError};
use shodh_rag::RAGEngine;
use tokio::sync::RwLock;

use super::files::{create_unique, sanitize_name, SourceRoots};
use super::research::{create_planned, folder_arg, magic_matches, plan_folder, split_name};
use super::{FileIndexJob, HostEffects};

/// The kinds of attachment that are saved. Nothing that runs or opens in a browser.
const KINDS: [&str; 13] = [
    "pdf", "docx", "xlsx", "pptx", "csv", "txt", "md", "png", "jpg", "jpeg", "gif", "webp", "tiff",
];

/// The Library as the email tools see it.
pub struct EmailFiles {
    pub rag: Arc<RwLock<RAGEngine>>,
    pub roots: Arc<dyn SourceRoots>,
    pub effects: Arc<dyn HostEffects>,
}

/// The name and ending an attachment is saved with, or why it is not.
fn checked_name(name: &str, content: &[u8]) -> Result<(String, String), ToolError> {
    let (stem, ending) = split_name(&sanitize_name(name, "attachment"));
    let ending = ending.filter(|e| KINDS.contains(&e.as_str()));
    let Some(ending) = ending else {
        return Err(ToolError::Forbidden(
            "Only documents and pictures are saved (PDF, Word, Excel, PowerPoint, CSV, text, PNG, JPEG, GIF, WebP, TIFF). The user can save this one from their mail app.".into(),
        ));
    };
    let looks_like = if ending == "pptx" { "docx" } else { &ending };
    if !magic_matches(looks_like, &content[..content.len().min(4096)]) {
        return Err(ToolError::Forbidden(
            "The attachment is not the kind of file its name says, so it is not saved.".into(),
        ));
    }
    Ok((stem, ending))
}

impl EmailFiles {
    /// The one Library file called `name`. The errors never name it: they are logged.
    pub async fn find(&self, name: &str) -> Result<LibraryFile, ToolError> {
        let name = name.trim();
        if name.contains(['/', '\\']) {
            return Err(ToolError::Forbidden(
                "Give the file's name as the Library shows it, not a path.".into(),
            ));
        }
        let found = {
            let rag = self.rag.read().await;
            rag.find_indexed_sources(name)
                .await
                .map_err(|e| ToolError::Failed(format!("Could not read the index: {e}")))?
        };
        let source = match found.as_slice() {
            [one] => crate::research_commands::disk_spelling(one),
            [] => {
                return Err(ToolError::NotFound(
                    "The Library has no file with that name, so it cannot be attached.".into(),
                ))
            }
            many => {
                return Err(ToolError::NotFound(format!(
                    "The Library has {} files with that name. The user can rename one.",
                    many.len()
                )))
            }
        };
        let path = PathBuf::from(&source);
        if source.contains("://") || !path.is_file() {
            return Err(ToolError::NotFound(
                "That is not a file that can be attached.".into(),
            ));
        }
        Ok(LibraryFile {
            name: shodh_rag::research::file_name(&source).to_string(),
            path,
        })
    }

    pub async fn plan(
        &self,
        folder: &str,
        name: &str,
        content: &[u8],
    ) -> Result<SavePlan, ToolError> {
        let (stem, ending) = checked_name(name, content)?;
        let folder = folder_arg(&self.rag, EMAIL_SAVE_ATTACHMENT, folder).await?;
        let plan = plan_folder(EMAIL_SAVE_ATTACHMENT, &folder, &self.roots.roots().await?)?;
        Ok(SavePlan {
            folder: plan.target().display().to_string(),
            name: format!("{stem}.{ending}"),
        })
    }

    /// Saves to exactly the folder that was shown; the name gets a number when it is taken.
    pub async fn save(
        &self,
        ctx: &ToolContext,
        folder: &str,
        shown: &SavePlan,
        content: Vec<u8>,
    ) -> Result<String, ToolError> {
        let (stem, ending) = checked_name(&shown.name, &content)?;
        let folder = folder_arg(&self.rag, EMAIL_SAVE_ATTACHMENT, folder).await?;
        let plan = plan_folder(EMAIL_SAVE_ATTACHMENT, &folder, &self.roots.roots().await?)?;
        if plan.target().display().to_string() != shown.folder {
            return Err(ToolError::Failed(
                "The folder changed after it was shown, so nothing was saved.".into(),
            ));
        }
        let source_id = plan.root.source_id.clone();
        let (path, bytes, sha256) = tokio::task::spawn_blocking(move || {
            let target = create_planned(&plan)?;
            let failed = |e: std::io::Error| {
                ToolError::Unavailable(format!("The attachment could not be saved: {e}"))
            };
            let (path, mut file) = create_unique(&target, &stem, &ending).map_err(failed)?;
            if let Err(e) = file.write_all(&content).and_then(|()| file.sync_all()) {
                drop(file);
                let _ = std::fs::remove_file(&path);
                return Err(failed(e));
            }
            let digest = Sha256::digest(&content);
            let sha256: String = digest.iter().map(|b| format!("{b:02x}")).collect();
            Ok((path, content.len(), sha256))
        })
        .await
        .map_err(|e| ToolError::Failed(format!("The attachment could not be saved: {e}")))??;
        let shown_path = path.display().to_string();
        ctx.audit(
            AuditEventType::SourceChange,
            source_change(
                "email_attachment",
                ChangeOrigin::Agent,
                Some(&source_id),
                None,
                serde_json::json!({ "ok": true, "sha256": sha256, "bytes": bytes }),
            ),
        );
        self.effects.index_file(
            ctx,
            FileIndexJob {
                path: shown_path.clone(),
                source_id,
            },
        );
        Ok(shodh_rag::research::file_name(&shown_path).to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing;
    use super::*;

    #[test]
    fn only_documents_that_are_what_they_say_are_saved() {
        assert_eq!(
            checked_name("bill.PDF", b"%PDF-1.7").unwrap(),
            ("bill".to_string(), "pdf".to_string())
        );
        for (name, content) in [
            ("bill.pdf.exe", b"MZ".as_slice()),
            ("run.ps1", b"rm"),
            ("page.html", b"<script>"),
            ("macro.docm", b"PK\x03\x04"),
            ("archive.zip", b"PK\x03\x04"),
            ("noending", b"%PDF-1.7"),
            ("bill.pdf", b"MZ\x90"),
            ("notes.txt", b"MZ\x00\x00"),
        ] {
            assert!(checked_name(name, content).is_err(), "{name}");
        }
        // Folders and device names in a name are only letters.
        let (stem, _) = checked_name("..\\..\\Startup\\x.txt", b"hi").unwrap();
        assert!(!stem.contains(['\\', '/']), "{stem}");
        assert_eq!(checked_name("CON.txt", b"hi").unwrap().0, "_CON");
    }

    #[tokio::test]
    async fn an_attachment_goes_only_into_a_library_folder_and_never_over_a_file() {
        let t = testing::host().await;
        let files = EmailFiles {
            rag: t.host.rag.clone(),
            roots: t.host.roots.clone(),
            effects: t.effects.clone(),
        };
        let root = t.dir.path().join("Papers");
        std::fs::create_dir_all(&root).unwrap();
        testing::index_folder(&t, &root).await;
        std::fs::write(root.join("bill.pdf"), "mine").unwrap();
        let folder = root.display().to_string();
        let (ctx, _events) = testing::ctx();
        let content = b"%PDF-1.7 theirs".to_vec();
        let plan = files.plan(&folder, "bill.pdf", &content).await.unwrap();
        let saved = files
            .save(&ctx, &folder, &plan, content.clone())
            .await
            .unwrap();
        assert_eq!(saved, "bill (2).pdf");
        assert_eq!(
            std::fs::read_to_string(root.join("bill.pdf")).unwrap(),
            "mine"
        );
        assert_eq!(std::fs::read(root.join("bill (2).pdf")).unwrap(), content);
        assert_eq!(t.effects.indexed_files.lock().unwrap().len(), 1);

        let outside = tempfile::tempdir().unwrap();
        let outside = outside.path().display().to_string();
        assert!(files.plan(&outside, "bill.pdf", &content).await.is_err());
        let moved = SavePlan {
            folder: outside,
            name: "bill.pdf".into(),
        };
        assert!(files.save(&ctx, &folder, &moved, content).await.is_err());
        assert!(files.find("../bill.pdf").await.is_err());
        assert!(files.find("nothing.pdf").await.is_err());
    }
}
