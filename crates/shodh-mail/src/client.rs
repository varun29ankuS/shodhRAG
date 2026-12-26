//! One mailbox, connected when it is used and let go when it is not.
//!
//! There is at most one reading connection. It is opened by the first call, kept for a minute
//! after the last one, and dropped at once when a call is cancelled or fails: a connection
//! with half an answer on it is never used again. Nothing read is kept.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{Mutex, OwnedMutexGuard};

use crate::compose::Ready;
use crate::imap::{self, Folder, Hits, Mailbox, MessageRef, Place, Query, Raw};
use crate::settings::{Credential, Settings};
use crate::{smtp, Result};

/// How long an unused connection is kept.
const IDLE: Duration = Duration::from_secs(60);

#[derive(Default)]
struct Slot {
    mailbox: Option<Mailbox>,
    /// Counts uses, so that an old idle timer does not close a connection used since.
    uses: u64,
}

/// A mailbox to read from and send with.
pub struct MailClient {
    settings: Settings,
    credential: Credential,
    slot: Arc<Mutex<Slot>>,
}

impl std::fmt::Debug for MailClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MailClient").finish_non_exhaustive()
    }
}

/// The connection while one call uses it. Dropped without [`Lease::done`], it is closed.
struct Lease {
    slot: OwnedMutexGuard<Slot>,
    shared: Arc<Mutex<Slot>>,
    mailbox: Mailbox,
}

impl Lease {
    /// Keep the connection for the next call, for a while.
    fn done(mut self) {
        self.slot.uses += 1;
        let uses = self.slot.uses;
        self.slot.mailbox = Some(self.mailbox);
        let shared = self.shared;
        drop(self.slot);
        tokio::spawn(async move {
            tokio::time::sleep(IDLE).await;
            let idle = {
                let mut slot = shared.lock().await;
                if slot.uses == uses {
                    slot.mailbox.take()
                } else {
                    None
                }
            };
            if let Some(mailbox) = idle {
                mailbox.close().await;
            }
        });
    }
}

impl MailClient {
    /// A client for `settings`. Connects to nothing yet.
    pub fn new(settings: Settings, credential: Credential) -> Self {
        Self {
            settings,
            credential,
            slot: Arc::new(Mutex::new(Slot::default())),
        }
    }

    /// Whose mailbox it is.
    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// Sign in to both servers once, before anything is saved.
    pub async fn check(&self) -> Result<()> {
        self.lease().await?.done();
        smtp::check(&self.settings.smtp, &self.settings.user, &self.credential).await
    }

    async fn lease(&self) -> Result<Lease> {
        let mut slot = self.slot.clone().lock_owned().await;
        if let Some(mut mailbox) = slot.mailbox.take() {
            if mailbox.alive().await {
                return Ok(Lease {
                    slot,
                    shared: self.slot.clone(),
                    mailbox,
                });
            }
        }
        let mailbox =
            imap::connect(&self.settings.imap, &self.settings.user, &self.credential).await?;
        Ok(Lease {
            slot,
            shared: self.slot.clone(),
            mailbox,
        })
    }

    /// The mailbox's folders.
    pub async fn folders(&self) -> Result<Vec<Folder>> {
        let mut lease = self.lease().await?;
        let folders = lease.mailbox.folders().await?;
        lease.done();
        Ok(folders)
    }

    /// See [`Mailbox::search`].
    pub async fn search(&self, place: &Place, query: &Query, limit: usize) -> Result<Hits> {
        let mut lease = self.lease().await?;
        let hits = lease.mailbox.search(place, query, limit).await?;
        lease.done();
        Ok(hits)
    }

    /// The beginning of a message, enough for its text.
    pub async fn read(&self, at: &MessageRef) -> Result<Raw> {
        let mut lease = self.lease().await?;
        let raw = lease.mailbox.read(at, imap::READ_BYTES).await?;
        lease.done();
        Ok(raw)
    }

    /// A whole message, for its attachments.
    pub async fn read_whole(&self, at: &MessageRef) -> Result<Vec<u8>> {
        let mut lease = self.lease().await?;
        let raw = lease.mailbox.read_whole(at).await?;
        lease.done();
        Ok(raw)
    }

    /// Put a finished message into the mailbox's Drafts.
    pub async fn save_draft(&self, message: &Ready) -> Result<()> {
        let mut lease = self.lease().await?;
        lease.mailbox.save_draft(&message.for_drafts()).await?;
        lease.done();
        Ok(())
    }

    /// Send a finished message, exactly as it is. Never retried.
    pub async fn send(&self, message: &Ready) -> Result<()> {
        smtp::send(
            &self.settings.smtp,
            &self.settings.user,
            &self.credential,
            &message.from,
            &message.recipients,
            &message.bytes,
        )
        .await
    }

    /// Make sure Sent has a copy of a message just sent.
    pub async fn keep_sent_copy(&self, message: &Ready) -> Result<()> {
        // A provider that keeps one itself needs a moment.
        tokio::time::sleep(Duration::from_secs(3)).await;
        let mut lease = self.lease().await?;
        lease
            .mailbox
            .keep_sent_copy(&message.message_id, &message.bytes)
            .await?;
        lease.done();
        Ok(())
    }

    /// Close the connection now, once a running call is through.
    pub async fn disconnect(&self) {
        let mailbox = self.slot.lock().await.mailbox.take();
        if let Some(mailbox) = mailbox {
            mailbox.close().await;
        }
    }
}
