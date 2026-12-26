//! The email connector: what the assistant can do with the person's mailbox.
//!
//! `shodh_mail` speaks to the servers; this module is the assistant's side of it: the tools
//! ([`tools`]), the drafts Shodh keeps ([`drafts`]) and what the tools need from the app
//! ([`EmailHost`]). The design is in
//! `docs/superpowers/specs/2026-12-23-email-connector-design.md`.

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use shodh_mail::address::Person;
use shodh_mail::client::MailClient;
use shodh_mail::compose::Ready;
use shodh_mail::imap::{Folder, Hits, MessageRef, Place, Query, Raw};
use shodh_mail::MailError;

use crate::harness::tools::{ToolContext, ToolError};

pub mod drafts;
pub mod tools;

pub use shodh_mail;

/// What the tools do with a mailbox. [`MailClient`] is the one the app uses.
#[async_trait]
pub trait MailAccess: Send + Sync {
    async fn folders(&self) -> Result<Vec<Folder>, MailError>;
    async fn search(&self, place: &Place, query: &Query, limit: usize) -> Result<Hits, MailError>;
    /// The beginning of a message, enough for its text.
    async fn read(&self, at: &MessageRef) -> Result<Raw, MailError>;
    /// A whole message, for its attachments.
    async fn read_whole(&self, at: &MessageRef) -> Result<Vec<u8>, MailError>;
    async fn save_draft(&self, message: &Ready) -> Result<(), MailError>;
    async fn send(&self, message: &Ready) -> Result<(), MailError>;
    async fn keep_sent_copy(&self, message: &Ready) -> Result<(), MailError>;
}

#[async_trait]
impl MailAccess for MailClient {
    async fn folders(&self) -> Result<Vec<Folder>, MailError> {
        MailClient::folders(self).await
    }
    async fn search(&self, place: &Place, query: &Query, limit: usize) -> Result<Hits, MailError> {
        MailClient::search(self, place, query, limit).await
    }
    async fn read(&self, at: &MessageRef) -> Result<Raw, MailError> {
        MailClient::read(self, at).await
    }
    async fn read_whole(&self, at: &MessageRef) -> Result<Vec<u8>, MailError> {
        MailClient::read_whole(self, at).await
    }
    async fn save_draft(&self, message: &Ready) -> Result<(), MailError> {
        MailClient::save_draft(self, message).await
    }
    async fn send(&self, message: &Ready) -> Result<(), MailError> {
        MailClient::send(self, message).await
    }
    async fn keep_sent_copy(&self, message: &Ready) -> Result<(), MailError> {
        MailClient::keep_sent_copy(self, message).await
    }
}

/// The connected mailbox, as one call sees it.
#[derive(Clone)]
pub struct Account {
    pub mail: Arc<dyn MailAccess>,
    /// Who messages come from.
    pub from: Person,
    /// The provider puts sent mail into Sent by itself.
    pub keeps_sent_copy: bool,
}

/// A file of the Library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryFile {
    pub name: String,
    pub path: PathBuf,
}

/// Where an attachment would be saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavePlan {
    /// The folder, as the person reads it.
    pub folder: String,
    /// The file's name there.
    pub name: String,
}

/// What the tools need from the app.
#[async_trait]
pub trait EmailHost: Send + Sync {
    /// The mailbox now; `Err` with what to tell the model when none is connected, its sign-in
    /// was refused or Local-only mode is on. Read afresh for every call.
    async fn account(&self) -> Result<Account, String>;
    /// The account's page shows the last problem, and that it is over.
    fn outcome(&self, result: Result<(), &MailError>);
    fn drafts(&self) -> &drafts::DraftStore;
    /// The one Library file called `name`.
    async fn library_file(&self, name: &str) -> Result<LibraryFile, ToolError>;
    /// Where an attachment `name` with this content would go in `folder`; refuses kinds of
    /// files Shodh does not save and places outside the Library.
    async fn plan_save(
        &self,
        folder: &str,
        name: &str,
        content: &[u8],
    ) -> Result<SavePlan, ToolError>;
    /// Saves it there and indexes it. Never replaces a file; returns the name it got.
    async fn save(
        &self,
        ctx: &ToolContext,
        folder: &str,
        plan: &SavePlan,
        content: Vec<u8>,
    ) -> Result<String, ToolError>;
}
