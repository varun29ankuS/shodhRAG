//! The connector against a real HTTP server that answers as Zotero does, a real index and
//! real PDF files.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::json;
use tokio::sync::RwLock;

use super::api::{bibtex_key, parse_link, Key, Library, Listed, Style, ZoteroApi, ZoteroError};
use super::kept::{FileState, Kept};
use super::paper::{papers, Part};
use super::sync::{Report, Sync, SyncError};
use super::testing::{
    article, collection, highlight, linked_pdf, note, stored_pdf, write_pdf, FakeZotero, Mood,
};
use super::{record, SPACE};
use crate::indexing::IndexingState;
use crate::RAGEngine;

const DELTA: &str = "Parallelizing linear transformers with the delta rule";
const DELTA_LINK: &str = "zotero://select/library/items/AAAAAAA1";

fn key(text: &str) -> Key {
    text.parse().expect("a key")
}

/// A Zotero, a Library and a folder for both.
struct Desk {
    zotero: FakeZotero,
    rag: Arc<RwLock<RAGEngine>>,
    state: IndexingState,
    choice: BTreeMap<Library, Part>,
    dois: Vec<(String, String)>,
    dir: tempfile::TempDir,
}

impl Desk {
    async fn new() -> Self {
        let dir = tempfile::tempdir().expect("a folder");
        let mut config = crate::config::RAGConfig::default();
        config.data_dir = dir.path().join("data");
        config.embedding.model_dir = dir.path().join("models");
        config.embedding.use_e5 = false;
        config.embedding.dimension = crate::statements::testing::DIM;
        config.search.min_score_threshold = 0.0;
        let mut engine = RAGEngine::new(config).await.expect("engine");
        engine
            .attach_search_models(crate::rag_engine::SearchModels::from_embedder(Arc::new(
                crate::statements::testing::WordEmbedder::default(),
            )))
            .expect("models");
        Self {
            zotero: FakeZotero::open().await,
            rag: Arc::new(RwLock::new(engine)),
            state: IndexingState::default(),
            choice: BTreeMap::from([(Library::Mine, Part::Whole)]),
            dois: Vec::new(),
            dir,
        }
    }

    /// Zotero's own copy of a PDF.
    fn storage(&self, key: &str) -> PathBuf {
        self.dir
            .path()
            .join("Zotero/storage")
            .join(key)
            .join("paper.pdf")
    }

    fn file(&self) -> PathBuf {
        self.dir.path().join("app/zotero.json")
    }

    async fn sync(&self) -> Result<Report, SyncError> {
        self.sync_with(false, &|_| {}).await
    }

    async fn sync_with(
        &self,
        retry: bool,
        progress: &(dyn Fn(super::sync::Progress) + Send + std::marker::Sync),
    ) -> Result<Report, SyncError> {
        let run = self.state.begin_run(SPACE).expect("a run");
        let api = self.zotero.api();
        Sync {
            api: &api,
            rag: &self.rag,
            run: &run,
            file: &self.file(),
            choice: &self.choice,
            dois: self.dois.clone(),
            retry,
            progress,
        }
        .run()
        .await
    }

    /// Everything indexed: its source and whose it is, sorted.
    async fn holds(&self) -> Vec<(String, String)> {
        let rows = self
            .rag
            .read()
            .await
            .document_sources()
            .await
            .expect("rows");
        let mut all: Vec<_> = rows.into_iter().map(|r| (r.source, r.space_id)).collect();
        all.sort();
        all
    }

    async fn text_of(&self, source: &str) -> String {
        let chunks = self.rag.read().await.chunks_of_source(source).await;
        let chunks = chunks.expect("chunks");
        chunks.iter().map(|c| c.text.clone()).collect()
    }

    fn states(&self) -> Vec<FileState> {
        Kept::load(&self.file())
            .papers()
            .flat_map(|(_, _, p)| p.files.iter().map(|f| f.state.clone()))
            .collect()
    }

    /// One paper with its PDF, two highlights and a note.
    async fn with_delta() -> Self {
        let desk = Self::new().await;
        let pdf = desk.storage("BBBBBBB1");
        write_pdf(&pdf, "Householder products give an efficient algorithm.");
        let mut paper = article(
            "AAAAAAA1",
            DELTA,
            "10.48550/arXiv.2406.06484",
            &["CCCCCCC1"],
        );
        paper["data"]["tags"] = json!([{"tag": "linear attention"}]);
        paper["data"]["extra"] = json!("Citation Key: yang2024delta\nnot a field");
        desk.zotero.world().items = vec![
            paper,
            stored_pdf("BBBBBBB1", "AAAAAAA1", &pdf),
            highlight("DDDDDDD1", "BBBBBBB1", "5", "retrieval gets harder", ""),
            highlight(
                "DDDDDDD2",
                "BBBBBBB1",
                "2",
                "the delta rule",
                "compare with gating",
            ),
            note(
                "EEEEEEE1",
                "AAAAAAA1",
                "<p>Ask <b>Priya</b> about section 4</p>",
            ),
        ];
        desk
    }
}

fn source(path: &Path) -> String {
    crate::rag_engine::normalize_source_path(path)
}

async fn listed(api: &ZoteroApi) -> Result<usize, ZoteroError> {
    api.items(Library::Mine, None).await.map(|l| match l {
        Listed::All(l) => l.items.len(),
        Listed::Unchanged { .. } => 0,
    })
}

#[tokio::test]
async fn a_paper_comes_with_its_pdf_its_data_and_its_highlights_and_nothing_is_copied() {
    let desk = Desk::with_delta().await;
    let report = desk.sync().await.expect("a sync");
    assert_eq!((report.records, report.files, report.removed), (1, 1, 0));
    assert!(report.citations);
    let pdf = source(&desk.storage("BBBBBBB1"));
    let mut expected = vec![
        (pdf.clone(), SPACE.to_string()),
        (DELTA_LINK.to_string(), SPACE.to_string()),
    ];
    expected.sort();
    assert_eq!(
        desk.holds().await,
        expected,
        "the PDF is read where Zotero keeps it"
    );
    assert!(desk.text_of(&pdf).await.contains("Householder"));

    let record = desk.text_of(DELTA_LINK).await;
    for part in [
        DELTA,
        "Authors: Songlin Yang, Bailin Wang",
        "Year: 2024",
        "Published in: Journal of Rows",
        "DOI: 10.48550/arxiv.2406.06484",
        "arXiv: 2406.06484",
        "Cited as: yang2024delta",
        "Tags: linear attention",
        "Priya",
        "Page 2: “the delta rule” (compare with gating)",
        "Page 5: “retrieval gets harder”",
    ] {
        assert!(record.contains(part), "{part} is missing from:\n{record}");
    }
    assert!(record.find("Page 2") < record.find("Page 5"));
    assert!(!record.contains("Itor") && !record.contains("<b>"));

    let about = desk.rag.read().await.document_metadata(&pdf).await;
    let about = about.expect("metadata");
    for (name, value) in [
        ("title", DELTA),
        ("authors", "Songlin Yang, Bailin Wang"),
        ("year", "2024"),
        ("doi", "10.48550/arxiv.2406.06484"),
        ("tags", "linear attention"),
        ("zotero_item", DELTA_LINK),
    ] {
        assert_eq!(about.get(name).map(String::as_str), Some(value), "{name}");
    }

    // Only Zotero's folder and the app's own were used, and Zotero's is as it was.
    let kept: Vec<_> = walkdir::WalkDir::new(desk.dir.path().join("Zotero"))
        .into_iter()
        .filter_map(|e| e.ok().filter(|e| e.file_type().is_file()))
        .collect();
    assert_eq!(kept.len(), 1);

    // Nothing changed: nothing is read again.
    let again = desk.sync().await.expect("a sync");
    assert_eq!(again, Report::default());
}

#[tokio::test]
async fn a_change_in_zotero_reads_again_only_what_it_touches() {
    let desk = Desk::with_delta().await;
    desk.sync().await.expect("a sync");
    // A new note: the record alone.
    desk.zotero
        .world()
        .items
        .push(note("EEEEEEE2", "AAAAAAA1", "Second thoughts"));
    let report = desk.sync().await.expect("a sync");
    assert_eq!((report.records, report.files), (1, 0));
    assert!(!report.citations);
    assert!(desk.text_of(DELTA_LINK).await.contains("Second thoughts"));
    // A corrected title: also the PDF, which is cited by it, and the citation graph.
    desk.zotero.world().items[0]["data"]["title"] = json!("Delta rule, corrected");
    let report = desk.sync().await.expect("a sync");
    assert_eq!((report.records, report.files), (1, 1));
    assert!(report.citations);
    let pdf = source(&desk.storage("BBBBBBB1"));
    let about = desk.rag.read().await.document_metadata(&pdf).await;
    assert_eq!(about.expect("metadata")["title"], "Delta rule, corrected");
    let known = Kept::load(&desk.file()).known_papers();
    assert_eq!(known[&pdf].title, "Delta rule, corrected");
    assert_eq!(known[&pdf].arxiv_id.as_deref(), Some("2406.06484"));
    // A new file under the same item.
    write_pdf(
        &desk.storage("BBBBBBB1"),
        "A second version was published with more tables.",
    );
    let report = desk.sync().await.expect("a sync");
    assert_eq!((report.records, report.files), (0, 1));
    assert!(desk.text_of(&pdf).await.contains("second version"));
}

#[tokio::test]
async fn an_item_removed_in_zotero_leaves_the_library_and_its_file_stays() {
    let desk = Desk::with_delta().await;
    let other = desk.storage("BBBBBBB2");
    write_pdf(&other, "Gating is another way to forget.");
    desk.zotero.world().items.extend([
        article("AAAAAAA2", "Gating", "10.1000/gating", &[]),
        stored_pdf("BBBBBBB2", "AAAAAAA2", &other),
    ]);
    desk.sync().await.expect("a sync");
    assert_eq!(desk.holds().await.len(), 4);
    // Into the trash, as Zotero 7 to 10 may still list it.
    desk.zotero.world().items[5]["data"]["deleted"] = json!(1);
    let report = desk.sync().await.expect("a sync");
    assert_eq!(report.removed, 2);
    assert!(other.is_file(), "the person's file is not touched");
    let left = desk.holds().await;
    assert_eq!(left.len(), 2);
    assert!(left
        .iter()
        .all(|(s, _)| !s.contains("AAAAAAA2") && *s != source(&other)));
    // Emptied from the trash: nothing more to do.
    desk.zotero.world().items.truncate(5);
    assert_eq!(desk.sync().await.expect("a sync"), Report::default());
}

#[tokio::test]
async fn trouble_with_zotero_takes_nothing_out() {
    let mut desk = Desk::with_delta().await;
    desk.sync().await.expect("a sync");
    let before = desk.holds().await;
    let kept = Kept::load(&desk.file());
    desk.zotero.world().items.clear();
    for (mood, error) in [
        (Mood::Off, ZoteroError::Off),
        (Mood::Old, ZoteroError::TooOld),
        (Mood::CutShort, ZoteroError::Unreadable),
        (Mood::Partial, ZoteroError::Unreadable),
    ] {
        desk.zotero.world().mood = mood;
        assert_eq!(desk.sync().await, Err(SyncError::Zotero(error)), "{mood:?}");
        assert_eq!(desk.holds().await, before, "{mood:?}");
    }
    // Another person's library, or an empty new one: whole, and not the one known.
    desk.zotero.world().mood = Mood::Answers;
    assert_eq!(desk.sync().await, Err(SyncError::AnotherLibrary));
    desk.zotero.world().items = vec![article("ZZZZZZZ9", "Cooking", "", &[])];
    assert_eq!(desk.sync().await, Err(SyncError::AnotherLibrary));
    // Zotero closed: nobody listens on its port.
    let closed = FakeZotero::open().await;
    let base = closed.base.clone();
    drop(closed);
    desk.zotero.base = base;
    tokio::task::yield_now().await;
    assert_eq!(
        desk.sync().await,
        Err(SyncError::Zotero(ZoteroError::Closed))
    );
    assert_eq!(desk.holds().await, before);
    assert_eq!(Kept::load(&desk.file()), kept);
}

#[tokio::test]
async fn zotero_10_says_which_library_it_is_and_whether_it_changed() {
    let desk = Desk::with_delta().await;
    {
        let mut world = desk.zotero.world();
        world.server_id = Some("one".into());
        world.version = 40;
    }
    desk.sync().await.expect("a sync");
    // Same version: one short question, no list.
    desk.zotero.requests();
    desk.zotero.world().items.clear();
    assert_eq!(desk.sync().await.expect("a sync"), Report::default());
    assert_eq!(desk.zotero.requests(), ["GET /api/users/0/items"]);
    assert_eq!(desk.holds().await.len(), 2);
    // Another profile, even at the same version.
    desk.zotero.world().server_id = Some("two".into());
    assert_eq!(desk.sync().await, Err(SyncError::AnotherLibrary));
    // The person's own library, emptied by them: this Zotero can be believed.
    {
        let mut world = desk.zotero.world();
        world.server_id = Some("one".into());
        world.version = 41;
    }
    assert_eq!(desk.sync().await.expect("a sync").removed, 2);
    assert!(desk.holds().await.is_empty());
}

#[tokio::test]
async fn a_paper_the_library_has_is_pointed_at_and_not_read_twice() {
    let mut desk = Desk::with_delta().await;
    let folder = desk.dir.path().join("papers");
    let index = |path: PathBuf, space: &'static str| {
        let rag = desk.rag.clone();
        async move {
            let about = HashMap::from([("space_id".to_string(), space.to_string())]);
            crate::indexing::index_file(&rag, &path, about)
                .await
                .expect("indexed");
        }
    };
    // Zotero's own file in a folder the Library watches.
    let watched = desk.storage("BBBBBBB1");
    index(watched.clone(), "folder").await;
    // The same bytes under another name.
    let bytes = (desk.storage("BBBBBBB2"), folder.join("copy of gating.pdf"));
    write_pdf(&bytes.0, "Gating is another way to forget.");
    std::fs::create_dir_all(&folder).expect("a folder");
    std::fs::copy(&bytes.0, &bytes.1).expect("a copy");
    index(bytes.1.clone(), "folder").await;
    // Another file of the same work, known by its DOI, and a supplement that is new.
    let work = (desk.storage("BBBBBBB3"), folder.join("lstm.pdf"));
    write_pdf(
        &work.0,
        "Long short term memory, as the publisher prints it.",
    );
    write_pdf(&work.1, "Long short term memory, a preprint of the same.");
    index(work.1.clone(), "folder").await;
    // Also scanned under that DOI: Zotero's own file, and one that has left the Library.
    let gone = folder.join("lstm draft.pdf");
    for path in [&work.1, &work.0, &gone] {
        let doi = "10.1162/neco.1997.9.8.1735".to_string();
        desk.dois.push((doi, source(path)));
    }
    let supplement = desk.storage("BBBBBBB4");
    write_pdf(&supplement, "Supplement with the proofs of the paper.");
    let mut extra = stored_pdf("BBBBBBB4", "AAAAAAA3", &supplement);
    extra["data"]["dateAdded"] = json!("2026-02-01T00:00:00Z");
    desk.zotero.world().items.extend([
        article("AAAAAAA2", "Gating", "", &[]),
        stored_pdf("BBBBBBB2", "AAAAAAA2", &bytes.0),
        article(
            "AAAAAAA3",
            "LSTM",
            "https://doi.org/10.1162/NECO.1997.9.8.1735",
            &[],
        ),
        extra,
        stored_pdf("BBBBBBB3", "AAAAAAA3", &work.0),
    ]);
    let report = desk.sync().await.expect("a sync");
    assert_eq!((report.records, report.files), (3, 1));
    let own: Vec<String> = desk
        .holds()
        .await
        .into_iter()
        .filter(|(s, space)| space == SPACE && !s.starts_with("zotero://"))
        .map(|(s, _)| s)
        .collect();
    assert_eq!(own, [source(&supplement)]);
    let in_library = |path: &Path| FileState::InLibrary {
        source: source(path),
    };
    assert_eq!(
        desk.states(),
        [
            in_library(&watched),
            in_library(&bytes.1),
            in_library(&work.1),
            FileState::Read,
        ]
    );
    // Zotero's data goes with the file that is there.
    let known = Kept::load(&desk.file()).known_papers();
    assert_eq!(known[&source(&work.1)].title, "LSTM");
    assert_eq!(desk.sync().await.expect("a sync"), Report::default());

    // The folder goes: what only it held is read from Zotero now.
    let gone = desk.rag.write().await.delete_by_space_id("folder").await;
    gone.expect("removed");
    let report = desk.sync().await.expect("a sync");
    assert_eq!((report.records, report.files, report.removed), (0, 3, 0));
}

#[tokio::test]
async fn the_same_paper_twice_in_zotero_is_read_once() {
    let mut desk = Desk::with_delta().await;
    let shared = desk.storage("BBBBBBB9");
    write_pdf(&shared, "The publisher's version of the same paper.");
    desk.zotero.world().groups = vec![(
        77,
        "Reading group".into(),
        vec![
            article("AAAAAAA1", DELTA, "10.48550/arXiv.2406.06484", &[]),
            stored_pdf("BBBBBBB9", "AAAAAAA1", &shared),
        ],
    )];
    desk.choice.insert(Library::Group(77), Part::Whole);
    let report = desk.sync().await.expect("a sync");
    assert_eq!((report.records, report.files), (2, 1));
    let link = "zotero://select/groups/77/items/AAAAAAA1";
    assert!(desk.holds().await.iter().any(|(s, _)| s == link));
    // Left the group: its item goes, the person's own stays.
    desk.zotero.world().groups.clear();
    let report = desk.sync().await.expect("a sync");
    assert_eq!(report.removed, 1);
    assert_eq!(desk.holds().await.len(), 2);
}

#[tokio::test]
async fn files_that_are_not_there_are_told_apart_and_read_when_they_come() {
    let desk = Desk::new().await;
    let (stored, linked) = (desk.storage("BBBBBBB1"), desk.dir.path().join("far/b.pdf"));
    let mut web = stored_pdf("BBBBBBB3", "AAAAAAA1", Path::new("/x/page.html"));
    web["data"]["linkMode"] = json!("linked_url");
    web["data"]["contentType"] = json!("");
    desk.zotero.world().items = vec![
        article("AAAAAAA1", "One", "", &[]),
        stored_pdf("BBBBBBB1", "AAAAAAA1", &stored),
        article("AAAAAAA2", "Two", "", &[]),
        linked_pdf("BBBBBBB2", "AAAAAAA2", &linked),
        web,
    ];
    let report = desk.sync().await.expect("a sync");
    assert_eq!((report.records, report.files), (2, 0));
    assert_eq!(desk.states(), [FileState::NotDownloaded, FileState::Moved]);
    write_pdf(&stored, "Downloaded at last, with all of its words.");
    write_pdf(&linked, "The drive is back, with all of its words.");
    let report = desk.sync().await.expect("a sync");
    assert_eq!((report.records, report.files), (0, 2));
    // Unplugged again: what was read stays searchable while the item is in Zotero.
    std::fs::remove_file(&linked).expect("removed");
    let report = desk.sync().await.expect("a sync");
    assert_eq!(report.removed, 0);
    assert_eq!(desk.states(), [FileState::Read, FileState::Moved]);
    assert_eq!(desk.holds().await.len(), 4);
}

#[tokio::test]
async fn a_file_that_cannot_be_read_does_not_hold_up_the_others() {
    let desk = Desk::with_delta().await;
    let broken = desk.storage("BBBBBBB2");
    std::fs::create_dir_all(broken.parent().expect("a folder")).expect("a folder");
    std::fs::write(&broken, "not a PDF at all").expect("a file");
    desk.zotero.world().items.splice(
        0..0,
        [
            article("AAAAAAA0", "Broken", "", &[]),
            stored_pdf("BBBBBBB2", "AAAAAAA0", &broken),
        ],
    );
    let report = desk.sync().await.expect("a sync");
    assert_eq!((report.records, report.files), (2, 1));
    assert!(matches!(desk.states()[0], FileState::Failed { .. }));
    // Not tried again by itself; when asked, or when it changes, it is.
    assert_eq!(desk.sync().await.expect("a sync"), Report::default());
    write_pdf(&broken, "Mended, and long enough to be read.");
    assert_eq!(
        desk.sync_with(true, &|_| {}).await.expect("a sync").files,
        1
    );
}

#[tokio::test]
async fn a_stopped_sync_goes_on_where_it_was() {
    let desk = Desk::with_delta().await;
    let stop = |progress: super::sync::Progress| {
        if progress.done == 1 {
            desk.state.cancel_source(SPACE);
        }
    };
    assert_eq!(desk.sync_with(false, &stop).await, Err(SyncError::Stopped));
    assert_eq!(desk.states(), [FileState::Waiting]);
    let kept = Kept::load(&desk.file());
    assert!(kept.updated.is_none());
    let report = desk.sync().await.expect("a sync");
    assert_eq!((report.records, report.files), (0, 1));
    assert!(Kept::load(&desk.file()).updated.is_some());

    // What was kept is lost: the documents are recognised, not read or removed.
    std::fs::remove_file(desk.file()).expect("removed");
    let report = desk.sync().await.expect("a sync");
    assert_eq!((report.files, report.removed), (0, 0));
}

#[tokio::test]
async fn chosen_collections_bring_what_is_inside_them_and_no_more() {
    let mut desk = Desk::new().await;
    {
        let mut world = desk.zotero.world();
        world.collections = vec![
            collection("CCCCCCC3", "Deepest", Some("CCCCCCC2")),
            collection("CCCCCCC1", "Thesis", None),
            collection("CCCCCCC2", "Chapter 1", Some("CCCCCCC1")),
            collection("CCCCCCC4", "Recipes", None),
        ];
        world.items = vec![
            article("AAAAAAA1", "In a chapter", "", &["CCCCCCC3"]),
            article("AAAAAAA2", "In recipes", "", &["CCCCCCC4"]),
            article("AAAAAAA3", "In none", "", &[]),
        ];
    }
    let part = |key_: &str| Part::Collections(vec![key(key_)]);
    desk.choice.insert(Library::Mine, part("CCCCCCC1"));
    desk.sync().await.expect("a sync");
    assert_eq!(desk.holds().await[0].0, DELTA_LINK);
    assert_eq!(desk.holds().await.len(), 1);
    // Another choice: a different paper, and no mistaking it for another library.
    desk.choice.insert(Library::Mine, part("CCCCCCC4"));
    let report = desk.sync().await.expect("a sync");
    assert_eq!((report.records, report.removed), (1, 1));
    let api = desk.zotero.api();
    let read = api.collections(Library::Mine).await.expect("collections");
    assert_eq!(read[1].parent, None);
    assert_eq!(read[2].parent, Some(key("CCCCCCC1")));
}

#[tokio::test]
async fn a_reference_comes_from_zotero_in_a_style_it_has() {
    let desk = Desk::with_delta().await;
    let mut api = desk.zotero.api();
    let item = key("AAAAAAA1");
    let reference = api
        .reference(Library::Mine, &item, Style::Mla)
        .await
        .expect("a reference");
    assert_eq!(
        reference.entry,
        format!("Yang & Wang (2024). {DELTA}. [modern-language-association]")
    );
    assert_eq!(reference.in_text, "(Yang & Wang, 2024)");
    assert_eq!(
        reference.bibtex.as_deref().and_then(bibtex_key),
        Some("yang_delta_2024")
    );
    let missing = key("AAAAAAA7");
    let gone = api.reference(Library::Mine, &missing, Style::Apa).await;
    assert_eq!(gone, Err(ZoteroError::Missing));
    desk.zotero.world().mood = Mood::Opening;
    let early = api.reference(Library::Mine, &item, Style::Apa).await;
    assert_eq!(early, Err(ZoteroError::NotReady));
    assert!(listed(&api).await.is_ok());
    // Nobody waits long for an answer that does not come, and the reference does not wait
    // for its BibTeX.
    api.patience = std::time::Duration::from_millis(500);
    desk.zotero.world().mood = Mood::Loading;
    let half = api.reference(Library::Mine, &item, Style::Mla).await;
    assert_eq!(
        half,
        Ok(super::api::Reference {
            bibtex: None,
            ..reference
        })
    );
    desk.zotero.world().mood = Mood::Stuck;
    let stuck = api.reference(Library::Mine, &item, Style::Mla).await;
    assert_eq!(stuck, Err(ZoteroError::NotReady));
    // The names offered are the styles there are; an address is not one.
    for name in Style::NAMES {
        serde_json::from_value::<Style>(json!(name)).expect(name);
    }
    assert!(serde_json::from_value::<Style>(json!("https://evil.example/s.csl")).is_err());
}

#[tokio::test]
async fn another_program_on_the_port_is_not_zotero() {
    let desk = Desk::new().await;
    desk.zotero.world().mood = Mood::Old;
    assert_eq!(listed(&desk.zotero.api()).await, Err(ZoteroError::TooOld));
    let elsewhere = ZoteroApi::at(&desk.zotero.base.replace("/api/", "/other/")).expect("an API");
    desk.zotero.world().mood = Mood::Answers;
    assert_eq!(listed(&elsewhere).await, Err(ZoteroError::TooOld));
}

#[test]
fn a_link_opens_an_item_and_nothing_else() {
    for library in [Library::Mine, Library::Group(12)] {
        let link = library.link(&key("ABCD2345"));
        assert_eq!(parse_link(&link), Some((library, key("ABCD2345"))));
        let written = serde_json::to_value(library).expect("text");
        assert_eq!(
            serde_json::from_value::<Library>(written).expect("a library"),
            library
        );
    }
    for link in [
        "zotero://select/library/items/ABCD2345?x=1",
        "zotero://select/library/items/abcd2345",
        "zotero://select/groups/012/items/ABCD2345",
        "zotero://select/groups/x/items/ABCD2345",
        "zotero://select/elsewhere/items/ABCD2345",
        "zotero://open-pdf/library/items/ABCD2345",
        "https://example.com/items/ABCD2345",
    ] {
        assert_eq!(parse_link(link), None, "{link}");
    }
}

#[test]
fn loose_files_and_notes_and_odd_items_are_read_for_what_they_are() {
    let mut file = stored_pdf("BBBBBBB1", "", Path::new("/x/scan.pdf"));
    file["data"]["title"] = json!("scan.pdf");
    let loose = note("EEEEEEE1", "", "<h1>Plan</h1><p>First, read.</p>");
    let mut book = article("AAAAAAA1", "Handbook", "", &[]);
    book["data"]["creators"] = json!([
        {"creatorType": "editor", "name": "The Editors"},
        {"creatorType": "translator", "lastName": "Nobody"}
    ]);
    book["meta"] = json!({});
    book["data"]["date"] = json!("Spring 1997, reprinted 2004");
    let read = papers(&[file, loose, book], &Part::Whole, &[]).expect("papers");
    let titles: Vec<&str> = read.iter().map(|p| p.title.as_str()).collect();
    assert_eq!(titles[0], "scan.pdf");
    assert!(titles[1].contains("Plan"), "{titles:?}");
    assert!(!read[0].citable && !read[1].citable && read[2].citable);
    assert_eq!(read[0].pdfs.len(), 1);
    assert_eq!(read[2].year, Some(1997));
    assert_eq!(read[2].authors.len(), 1);
    assert!(record::text(&read[2]).contains("Authors: The Editors"));
    // Not what Zotero documents: better no list than a wrong one.
    assert_eq!(papers(&[json!({"error": "x"})], &Part::Whole, &[]), None);
}

#[tokio::test]
async fn a_scan_of_a_pdf_that_left_the_library_does_not_stand_for_the_paper() {
    let mut desk = Desk::with_delta().await;
    let doi = || "10.48550/arxiv.2406.06484".to_string();
    // Scans outlive their documents: one of a file taken out of the Library, and one of
    // Zotero's own from before it was disconnected.
    let gone = desk.dir.path().join("Papers/delta.pdf");
    let own = desk.storage("BBBBBBB1");
    desk.dois = vec![(doi(), source(&gone)), (doi(), source(&own))];
    let report = desk.sync().await.expect("a sync");
    assert_eq!((report.records, report.files), (1, 1));
    assert_eq!(desk.states(), [FileState::Read]);
}

/// Gives the Zotero on this computer [`DELTA`] with a PDF, as a browser's Zotero button does.
async fn give_the_real_zotero_a_paper() {
    let at = "http://127.0.0.1:23119/connector";
    let client = reqwest::Client::new();
    let open = async {
        while client.get(format!("{at}/ping")).send().await.is_err() {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
        // It answers before it has loaded, when saving can still fail. This answer waits for
        // the translators, which come last.
        let loaded = client
            .post(format!("{at}/getTranslators"))
            .json(&json!({}))
            .send()
            .await
            .expect("an answer");
        assert_eq!(loaded.status(), 200);
    };
    tokio::time::timeout(std::time::Duration::from_secs(120), open)
        .await
        .expect("Zotero opens");
    let page = json!({
        "sessionID": "shodh-test",
        "uri": "http://example.org/delta",
        "items": [{
            "id": "one",
            "itemType": "journalArticle",
            "title": DELTA,
            "DOI": "10.1000/delta",
            "date": "2024-06-10",
            "creators": [
                {"firstName": "Songlin", "lastName": "Yang", "creatorType": "author"},
                {"firstName": "Bailin", "lastName": "Wang", "creatorType": "author"},
            ],
            "tags": ["transformers"],
            "attachments": [],
            "notes": [],
        }],
    });
    let saved = client
        .post(format!("{at}/saveItems"))
        .json(&page)
        .send()
        .await
        .expect("an answer");
    assert_eq!(saved.status(), 201);
    let dir = tempfile::tempdir().expect("a folder");
    let pdf = dir.path().join("delta.pdf");
    write_pdf(&pdf, "Linear transformers learn with the delta rule.");
    let about = json!({
        "sessionID": "shodh-test",
        "parentItemID": "one",
        "title": "Delta",
        "url": "http://example.org/delta.pdf",
    });
    let saved = client
        .post(format!("{at}/saveAttachment"))
        .header("Content-Type", "application/pdf")
        .header("X-Metadata", about.to_string())
        .body(std::fs::read(&pdf).expect("the PDF"))
        .send()
        .await
        .expect("an answer");
    assert_eq!(saved.status(), 201);
}

/// Against the released Zotero app (the Linux tests of `ci.yml` start one).
#[tokio::test]
#[ignore = "puts a paper in the Zotero app that is open: only for CI"]
async fn the_real_zotero_answers_as_the_tests_say() {
    // Never a person's own Zotero.
    assert_eq!(std::env::var("CI").as_deref(), Ok("true"), "only for CI");
    give_the_real_zotero_a_paper().await;
    let api = ZoteroApi::local().expect("a client");
    assert_eq!(api.groups().await, Ok(Vec::new()));
    assert_eq!(api.collections(Library::Mine).await, Ok(Vec::new()));
    let Listed::All(listing) = api.items(Library::Mine, None).await.expect("items") else {
        panic!("nothing was known before");
    };
    let found = papers(&listing.items, &Part::Whole, &[]).expect("a listing");
    assert_eq!(found.len(), 1, "{:?}", listing.items);
    let paper = &found[0];
    assert_eq!(paper.title, DELTA);
    assert_eq!(paper.doi.as_deref(), Some("10.1000/delta"));
    assert_eq!(paper.year, Some(2024));
    assert_eq!(paper.authors[0].family, "Yang");
    assert_eq!(paper.tags, ["transformers"]);

    // Zotero has only just opened: it says so until its styles are loaded.
    let ready = async {
        loop {
            match api
                .reference(Library::Mine, &paper.key, Style::default())
                .await
            {
                Err(ZoteroError::NotReady) | Ok(super::api::Reference { bibtex: None, .. }) => {
                    tokio::time::sleep(std::time::Duration::from_secs(1)).await
                }
                answer => return answer,
            }
        }
    };
    let reference = tokio::time::timeout(std::time::Duration::from_secs(120), ready)
        .await
        .expect("Zotero gets ready")
        .expect("a reference");
    for name in Style::NAMES {
        let style = serde_json::from_value(json!(name)).expect(name);
        let entry = api.reference(Library::Mine, &paper.key, style).await;
        assert!(entry.is_ok_and(|e| e.entry.contains("Yang")), "{name}");
    }
    assert!(reference.entry.contains("Yang, S."), "{reference:?}");
    assert!(reference.entry.contains(DELTA), "{reference:?}");
    assert_eq!(reference.in_text, "(Yang & Wang, 2024)");
    let bibtex = reference.bibtex.as_deref().expect("BibTeX");
    assert!(bibtex_key(bibtex).is_some_and(|key| key.starts_with("yang")));

    // A sync puts the paper and its PDF, read where Zotero keeps it, in the Library.
    let desk = Desk::new().await;
    let run = desk.state.begin_run(SPACE).expect("a run");
    let report = Sync {
        api: &api,
        rag: &desk.rag,
        run: &run,
        file: &desk.file(),
        choice: &desk.choice,
        dois: Vec::new(),
        retry: false,
        progress: &|_| {},
    }
    .run()
    .await
    .expect("a sync");
    assert_eq!((report.records, report.files), (1, 1));
    let kept = Kept::load(&desk.file());
    let (_, _, paper) = kept.papers().next().expect("the paper");
    assert_eq!(paper.files[0].state, FileState::Read);
    assert!(paper.files[0].path.as_deref().is_some_and(Path::is_file));

    if listing.server.is_some() {
        let again = api.items(Library::Mine, listing.version).await;
        assert!(matches!(again, Ok(Listed::Unchanged { .. })), "{again:?}");
    }
}
