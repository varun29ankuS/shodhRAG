//! The recent reads, in memory only: a read's text and positions, and the
//! live elements and window to find them again (Show me). Nothing here is
//! ever written to disk; quitting forgets every read.

use std::collections::VecDeque;
use std::sync::Mutex;

use super::platform::NativeWindow;
use super::{ElementHandle, WindowRead};

/// How many reads are kept; the oldest goes first.
pub const KEPT_READS: usize = 8;

/// One read, with what it takes to point at its elements later.
#[derive(Debug, Clone)]
#[cfg_attr(not(test), allow(dead_code))] // Show me reads the handles and window
pub struct StoredRead {
    pub read: WindowRead,
    /// One per element of `read.elements`, in the same order.
    pub handles: Vec<Option<ElementHandle>>,
    pub native: NativeWindow,
}

/// The recent reads (managed state).
#[derive(Debug, Default)]
pub struct ReadStore {
    reads: Mutex<VecDeque<StoredRead>>,
}

impl ReadStore {
    /// Keeps `read` under a new id, which it returns (and writes into the
    /// stored read); the oldest read beyond [`KEPT_READS`] is forgotten.
    pub fn put(
        &self,
        mut read: WindowRead,
        handles: Vec<Option<ElementHandle>>,
        native: NativeWindow,
    ) -> String {
        let read_id = uuid::Uuid::new_v4().to_string();
        read.read_id = read_id.clone();
        let mut reads = self.reads.lock().unwrap_or_else(|e| e.into_inner());
        reads.push_back(StoredRead {
            read,
            handles,
            native,
        });
        while reads.len() > KEPT_READS {
            reads.pop_front();
        }
        read_id
    }

    /// The read with this id, while it is kept.
    #[cfg_attr(not(test), allow(dead_code))] // hotkey chats and Show me look reads up
    pub fn get(&self, read_id: &str) -> Option<StoredRead> {
        self.reads
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|stored| stored.read.read_id == read_id)
            .cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screen_context::{ReadMethod, ScreenRect};

    fn read(app: &str) -> WindowRead {
        WindowRead {
            read_id: String::new(),
            app: app.to_string(),
            title: "A window".to_string(),
            window: ScreenRect::new(0.0, 0.0, 100.0, 100.0),
            selection: None,
            elements: Vec::new(),
            method: ReadMethod::Accessibility,
            words: 0,
        }
    }

    #[test]
    fn store_keeps_eight_newest() {
        let store = ReadStore::default();
        let ids: Vec<String> = (0..10)
            .map(|i| {
                store.put(
                    read(&format!("App {i}")),
                    Vec::new(),
                    NativeWindow::default(),
                )
            })
            .collect();
        assert!(store.get(&ids[0]).is_none());
        assert!(store.get(&ids[1]).is_none());
        for (i, id) in ids.iter().enumerate().skip(2) {
            let stored = store.get(id).expect("kept");
            assert_eq!(stored.read.app, format!("App {i}"));
            assert_eq!(&stored.read.read_id, id);
        }
        assert!(store.get("not-a-read").is_none());
        // Ids are distinct.
        let mut unique = ids.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), ids.len());
    }
}
