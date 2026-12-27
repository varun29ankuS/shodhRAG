//! The connector against a real HTTP server that answers as Google does, a real index and
//! real files. No test calls Google.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::json;
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

use super::api::{Choice, DriveApi, DriveError, Place, PlaceKind, Session};
use super::file::{safe_name, title};
use super::kept::{FileState, Kept};
use super::oauth::{challenge, Client, OAuthError, SignIn, PATIENCE, SCOPE};
use super::sync::{sweep, Report, Sync, SyncError};
use super::testing::{
    excel, file, folder, visit, word, FakeGoogle, Forced, ACCOUNT, DOCUMENT, REFRESH, ROOT,
    SPREADSHEET,
};
use super::token::{Access, Refresh};
use super::{file_of, google_link, link_of, source_of, SPACE};
use crate::indexing::IndexingState;
use crate::RAGEngine;

const FILES: &str = "/drive/v3/files";

fn place(kind: PlaceKind, id: &str, drive: Option<&str>) -> Place {
    Place {
        kind,
        id: id.to_string(),
        name: format!("The {id}"),
        drive: drive.map(str::to_string),
    }
}

fn a_folder(id: &str) -> Place {
    place(PlaceKind::Folder, id, None)
}

/// A Google, a Library and a folder for both. `papers` is chosen, and in it are a text
/// (`one`) and a folder `deep` with another (`two`). `other` is outside.
struct Desk {
    google: FakeGoogle,
    api: DriveApi,
    rag: Arc<RwLock<RAGEngine>>,
    state: IndexingState,
    choice: Choice,
    dir: tempfile::TempDir,
}

impl Desk {
    async fn new() -> Self {
        let dir = tempfile::tempdir().expect("a folder");
        let mut config = crate::config::RAGConfig {
            data_dir: dir.path().join("data"),
            ..Default::default()
        };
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
        let google = FakeGoogle::open().await;
        {
            let mut world = google.world();
            world.put(folder("papers", "Papers", ROOT));
            world.put(folder("deep", "Deep", "papers"));
            world.put(folder("other", "Other", ROOT));
            world.write("one", "One.txt", "papers", "The harbour opens at six.");
            world.write("two", "Two.txt", "deep", "Lanterns are lit at dusk.");
            world.write("three", "Three.txt", "other", "Nobody chose this one.");
        }
        Self {
            api: google.api(),
            google,
            rag: Arc::new(RwLock::new(engine)),
            state: IndexingState::default(),
            choice: Choice::Places(vec![a_folder("papers")]),
            dir,
        }
    }

    fn file(&self) -> PathBuf {
        self.dir.path().join("app/drive.json")
    }

    fn passing(&self) -> PathBuf {
        self.dir.path().join("app/passing")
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
        let report = Sync {
            api: &self.api,
            rag: &self.rag,
            run: &run,
            file: &self.file(),
            passing: &self.passing(),
            account: ACCOUNT,
            choice: &self.choice,
            retry,
            progress,
        }
        .run()
        .await;
        self.nothing_passing();
        report
    }

    fn nothing_passing(&self) {
        let left = std::fs::read_dir(self.passing()).map_or(0, Iterator::count);
        assert_eq!(left, 0, "a file of Drive was left on the disk");
    }

    /// The ids of the Drive files in the Library, sorted.
    async fn holds(&self) -> Vec<String> {
        let rows = self.rag.read().await.document_sources().await;
        let mut ids: Vec<String> = rows
            .expect("rows")
            .into_iter()
            .filter(|row| row.space_id == SPACE)
            .map(|row| file_of(&row.source).expect("a Drive source").to_string())
            .collect();
        ids.sort();
        ids
    }

    async fn text_of(&self, id: &str) -> String {
        let engine = self.rag.read().await;
        let chunks = engine.chunks_of_source(&source_of(id)).await;
        chunks
            .expect("chunks")
            .iter()
            .map(|chunk| chunk.text.clone())
            .collect()
    }

    fn state_of(&self, id: &str) -> FileState {
        Kept::load(&self.file()).files[id].state.clone()
    }

    fn reason_of(&self, id: &str) -> String {
        match self.state_of(id) {
            FileState::Skipped { reason } | FileState::Failed { reason } => reason,
            state => panic!("{id} is {state:?}"),
        }
    }

    /// How often files were listed since the last call.
    fn lists(&self) -> usize {
        let requests = self.google.requests();
        let list = format!("GET {FILES}?");
        requests.iter().filter(|r| r.starts_with(&list)).count()
    }
}

// ── Signing in ──────────────────────────────────────────────────────

async fn begun(google: &FakeGoogle) -> (super::oauth::OAuth, SignIn, String) {
    let oauth = google.oauth();
    let sign_in = oauth.begin().await.expect("a port");
    let address = sign_in.address().to_string();
    (oauth, sign_in, address)
}

#[test]
fn the_challenge_is_that_of_the_standard() {
    // RFC 7636, appendix B.
    assert_eq!(
        challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
        "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
    );
}

#[tokio::test]
async fn the_browser_brings_a_code_that_is_traded_with_the_secret() {
    let google = FakeGoogle::open().await;
    let (oauth, sign_in, address) = begun(&google).await;
    let page = url::Url::parse(&address).expect("an address");
    let asked: std::collections::HashMap<_, _> = page.query_pairs().into_owned().collect();
    assert_eq!(asked["scope"], SCOPE);
    assert_eq!(asked["code_challenge_method"], "S256");
    assert_eq!(asked["access_type"], "offline");
    assert!(asked["redirect_uri"].starts_with("http://127.0.0.1:"));
    assert!(asked["state"].len() >= 43 && asked["code_challenge"].len() == 43);
    assert_ne!(asked["state"], asked["code_challenge"]);

    let back = google.allow(&address);
    let stop = CancellationToken::new();
    let (granted, shown) = tokio::join!(oauth.finish(sign_in, &stop, PATIENCE), visit(&back));
    // The fake checks the verifier against the challenge the page was opened with.
    assert_eq!(granted.expect("granted").refresh.secret(), REFRESH);
    assert!(shown.starts_with("HTTP/1.1 200"), "{shown}");
    assert!(shown.contains("no-store") && !shown.contains("the-code"));
    let port = url::Url::parse(&back).expect("an address").port();
    let again = tokio::net::TcpStream::connect(("127.0.0.1", port.expect("a port"))).await;
    assert!(again.is_err(), "the port is closed after the sign-in");
}

#[tokio::test]
async fn only_the_right_state_ends_the_wait() {
    let google = FakeGoogle::open().await;
    let (oauth, sign_in, address) = begun(&google).await;
    let back = google.allow(&address);
    let home = back.split("/?").next().expect("a home").to_string();
    let state = back
        .split("state=")
        .nth(1)
        .and_then(|rest| rest.split('&').next())
        .expect("a state")
        .to_string();
    let stop = CancellationToken::new();
    let person = async {
        for wrong in [
            format!("{home}/?state=guess&code=evil"),
            format!("{home}/?code=evil"),
            format!("{home}/favicon.ico"),
            format!("{home}/?state={state}&state=guess&code=evil"),
            format!("{home}/elsewhere?state={state}&code=evil"),
            format!("{home}/?state={state}"),
        ] {
            let shown = visit(&wrong).await;
            assert!(shown.starts_with("HTTP/1.1 400"), "{wrong}: {shown}");
        }
        visit(&back).await
    };
    let (granted, _) = tokio::join!(oauth.finish(sign_in, &stop, PATIENCE), person);
    assert!(granted.is_ok(), "{granted:?}");
}

#[tokio::test]
async fn a_silent_connection_does_not_hold_the_sign_in_up() {
    let google = FakeGoogle::open().await;
    let (oauth, sign_in, address) = begun(&google).await;
    let back = google.allow(&address);
    let port = url::Url::parse(&back).expect("an address").port();
    let silent = tokio::net::TcpStream::connect(("127.0.0.1", port.expect("a port")))
        .await
        .expect("open");
    let stop = CancellationToken::new();
    let (granted, _) = tokio::join!(oauth.finish(sign_in, &stop, PATIENCE), visit(&back));
    assert!(granted.is_ok());
    drop(silent);
}

#[tokio::test]
async fn a_sign_in_can_be_denied_cancelled_and_run_out() {
    let google = FakeGoogle::open().await;
    let stop = CancellationToken::new();

    let (oauth, sign_in, address) = begun(&google).await;
    let denied = google
        .allow(&address)
        .replace("code=4/the-code", "error=access_denied");
    let (outcome, _) = tokio::join!(oauth.finish(sign_in, &stop, PATIENCE), visit(&denied));
    assert_eq!(outcome.expect_err("denied"), OAuthError::Denied);

    let (oauth, sign_in, _) = begun(&google).await;
    let outcome = oauth
        .finish(sign_in, &stop, Duration::from_millis(20))
        .await;
    assert_eq!(outcome.expect_err("too late"), OAuthError::TimedOut);

    let (oauth, sign_in, _) = begun(&google).await;
    stop.cancel();
    let outcome = oauth.finish(sign_in, &stop, PATIENCE).await;
    assert_eq!(outcome.expect_err("cancelled"), OAuthError::Cancelled);
    assert!(google.requests().is_empty(), "Google was asked for nothing");
}

#[tokio::test]
async fn a_sign_in_without_drive_is_given_back() {
    let google = FakeGoogle::open().await;
    google.world().scope = "openid".to_string();
    let (oauth, sign_in, address) = begun(&google).await;
    let back = google.allow(&address);
    let stop = CancellationToken::new();
    let (outcome, _) = tokio::join!(oauth.finish(sign_in, &stop, PATIENCE), visit(&back));
    assert_eq!(outcome.expect_err("not allowed"), OAuthError::NotAllowed);
    assert_eq!(google.world().revoked, [REFRESH]);
}

// ── Tokens ──────────────────────────────────────────────────────────

#[test]
fn a_token_never_shows_itself() {
    let refresh = Refresh::new("1//0a/secret-part").expect("Google's have a slash");
    let access = Access::new("ya29.secret-part").expect("a token");
    let client = Client::new(Some("id"), Some("secret-part")).expect("a client");
    let shown = format!("{refresh:?} {access:?} {client:?}");
    assert!(!shown.contains("secret-part"), "{shown}");
    for bad in ["", "two words", "line\r\nbreak", &"x".repeat(5_000)] {
        assert!(Refresh::new(bad).is_err());
    }
    assert!(Client::new(Some("id"), Some(" ")).is_none());
    assert!(Client::new(None, Some("secret")).is_none());
}

#[tokio::test]
async fn an_error_never_holds_a_token() {
    let google = FakeGoogle::open().await;
    let api = google.api();
    let shown = format!("{api:?} {:?} {:?}", api.session(), google.oauth());
    assert!(
        !shown.contains("1//") && !shown.contains("client-"),
        "{shown}"
    );
    google.world().refresh = None;
    let error = api.user().await.expect_err("signed out");
    assert_eq!(error, DriveError::Reconnect);
    let mut gone = google.addresses();
    // Nobody listens there.
    gone.token = url::Url::parse("http://127.0.0.1:9/token").expect("an address");
    let client = Client::new(Some("client-id"), Some("client-secret")).expect("a client");
    let oauth = super::oauth::OAuth::new(client, gone).expect("a client");
    let refresh = Refresh::new(REFRESH).expect("a token");
    let error = oauth.renew(&refresh).await.expect_err("offline");
    let shown = format!("{error} {error:?}");
    assert!(matches!(error, OAuthError::Offline(_)));
    assert!(
        !shown.contains("1//") && !shown.contains("client-secret"),
        "{shown}"
    );
}

#[tokio::test]
async fn a_renewal_keeps_the_refresh_token_unless_google_sends_another() {
    let google = FakeGoogle::open().await;
    let told: Arc<Mutex<Vec<String>>> = Arc::default();
    let tell = told.clone();
    let session = Session::new(
        google.oauth(),
        Refresh::new(REFRESH).expect("a token"),
        Box::new(move |new| {
            tell.lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(new.secret().to_string());
        }),
    );
    let api = DriveApi::with_pace(Arc::new(session), Duration::from_millis(1)).expect("a client");
    api.user().await.expect("a user");
    api.user().await.expect("a user");
    assert_eq!(google.world().made, 1, "one access token serves both");
    assert_eq!(api.session().refresh_token().await.secret(), REFRESH);

    // Google takes the access token back: renewed once, and the request answered.
    google.world().made = 7;
    google.world().new_refresh = Some("1//refresh-second".to_string());
    api.user().await.expect("a user");
    assert_eq!(google.world().made, 8);
    assert_eq!(
        api.session().refresh_token().await.secret(),
        "1//refresh-second"
    );
    let told = told.lock().unwrap_or_else(|e| e.into_inner()).clone();
    assert_eq!(told, ["1//refresh-second"]);
}

#[tokio::test]
async fn a_second_refusal_asks_to_sign_in_again() {
    let google = FakeGoogle::open().await;
    let api = google.api();
    for _ in 0..2 {
        let refusal = Forced::error("/drive/v3/about", 401, "authError");
        google.world().forced.push_back(refusal);
    }
    assert_eq!(api.user().await.expect_err("no"), DriveError::Reconnect);
    assert_eq!(google.world().made, 2);
}

#[tokio::test]
async fn a_client_google_does_not_know_is_not_a_reason_to_sign_in_again() {
    let google = FakeGoogle::open().await;
    let client = Client::new(Some("client-id"), Some("another")).expect("a client");
    let oauth = super::oauth::OAuth::new(client, google.addresses()).expect("a client");
    let refresh = Refresh::new(REFRESH).expect("a token");
    let error = oauth.renew(&refresh).await.expect_err("refused");
    assert_eq!(error, OAuthError::App("invalid_client".to_string()));
}

// ── Requests ────────────────────────────────────────────────────────

#[tokio::test]
async fn limits_are_waited_out_and_only_so_often() {
    let google = FakeGoogle::open().await;
    let api = google.api();
    let force = |status, reason: &str, times: usize| {
        for _ in 0..times {
            let error = Forced::error("/drive/v3/about", status, reason);
            google.world().forced.push_back(error);
        }
    };
    force(403, "userRateLimitExceeded", 1);
    force(429, "rateLimitExceeded", 1);
    force(503, "backendError", 1);
    api.user().await.expect("in the end");
    force(429, "rateLimitExceeded", 5);
    assert_eq!(api.user().await.expect_err("busy"), DriveError::Busy);
    assert!(google.world().forced.is_empty(), "five tries and no more");
    // The day's limit is not waited out.
    force(403, "dailyLimitExceeded", 1);
    assert_eq!(api.user().await.expect_err("busy"), DriveError::Busy);

    let mut asked = Forced::error("/drive/v3/about", 429, "rateLimitExceeded");
    asked.headers = "retry-after: 1\r\n".to_string();
    google.world().forced.push_back(asked);
    let start = Instant::now();
    api.user().await.expect("a user");
    assert!(start.elapsed() >= Duration::from_secs(1), "as Google asked");
}

#[tokio::test]
async fn places_to_choose_from() {
    let google = FakeGoogle::open().await;
    {
        let mut world = google.world();
        world.drives = vec![("team".to_string(), "Team".to_string())];
        world.put(folder("papers", "Papers", ROOT));
        world.put(file("note", "Note.txt", "text/plain", ROOT));
        let mut given = folder("given", "Given", "");
        given["sharedWithMe"] = json!(true);
        world.put(given);
        let mut plans = folder("plans", "Plans", "team");
        plans["driveId"] = json!("team");
        world.put(plans);
    }
    let api = google.api();
    let places = api.places().await.expect("places");
    assert_eq!(places.mine.id, ROOT);
    let ids = |places: &[Place]| places.iter().map(|p| p.id.clone()).collect::<Vec<_>>();
    assert_eq!(ids(&places.shared), ["given"]);
    assert_eq!(ids(&places.drives), ["team"]);
    let inside = api.folders_in(&places.mine).await.expect("folders");
    assert_eq!(ids(&inside), ["papers"]);
    let inside = api.folders_in(&places.drives[0]).await.expect("folders");
    assert_eq!(ids(&inside), ["plans"]);
    assert_eq!(inside[0].drive.as_deref(), Some("team"));
}

// ── Syncing ─────────────────────────────────────────────────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_was_chosen_is_read_and_nothing_else() {
    let desk = Desk::new().await;
    desk.google.world().page = 1;
    let report = desk.sync().await.expect("a sync");
    assert_eq!((report.files, report.removed), (2, 0));
    assert_eq!(desk.holds().await, ["one", "two"]);
    assert!(desk.text_of("one").await.contains("harbour"));

    let engine = desk.rag.read().await;
    let found = engine
        .search_comprehensive("harbour opens", 5, None)
        .await
        .expect("a search");
    let one = found
        .iter()
        .find(|hit| hit.citation.source == source_of("one"))
        .expect("it is found");
    assert_eq!(one.citation.title, "One");
    assert_eq!(
        one.citation.url.as_deref(),
        Some("https://drive.google.com/file/d/one/view")
    );
    assert_eq!(one.metadata["file_path"], source_of("one"));
    // Neither the metadata nor the text says where the copy was.
    let stored = format!(
        "{:?}",
        found.iter().map(|h| &h.metadata).collect::<Vec<_>>()
    );
    assert!(!stored.contains("passing"), "{stored}");
    drop(engine);

    let requests = desk.google.requests();
    let api: Vec<_> = requests
        .iter()
        .filter(|r| r.contains("/drive/v3/"))
        .collect();
    assert!(api.iter().all(|r| r.starts_with("GET ")), "{api:?}");
    assert!(!requests.iter().any(|r| r.contains("/files/three")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_later_sync_reads_only_what_changed() {
    let desk = Desk::new().await;
    desk.sync().await.expect("a sync");
    desk.google.requests();

    let report = desk.sync().await.expect("a sync");
    assert_eq!(report, Report::default());
    assert_eq!(desk.lists(), 0, "the log of changes was enough");

    // Something outside the choice.
    let text = "Still nobody.";
    desk.google
        .world()
        .write("three", "Three.txt", "other", text);
    assert!(!desk.sync().await.expect("a sync").listed);

    let text = "The harbour opens at seven.";
    desk.google.world().write("one", "One.txt", "papers", text);
    desk.google
        .world()
        .write("four", "Four.txt", "deep", "Four is new.");
    let report = desk.sync().await.expect("a sync");
    assert_eq!((report.files, report.removed), (2, 0));
    assert_eq!(desk.holds().await, ["four", "one", "two"]);
    let text = desk.text_of("one").await;
    assert!(text.contains("seven") && !text.contains("six"), "{text}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn trashed_deleted_and_moved_files_leave_the_library() {
    let desk = Desk::new().await;
    let text = "Four stays where it is.";
    desk.google
        .world()
        .write("four", "Four.txt", "papers", text);
    desk.sync().await.expect("a sync");
    assert_eq!(desk.holds().await, ["four", "one", "two"]);

    desk.google.world().alter("one", json!({"trashed": true}));
    assert_eq!(desk.sync().await.expect("a sync").removed, 1);
    assert_eq!(desk.holds().await, ["four", "two"]);

    // The whole folder goes elsewhere, and its file with it.
    desk.google
        .world()
        .alter("deep", json!({"parents": ["other"]}));
    assert_eq!(desk.sync().await.expect("a sync").removed, 1);
    assert_eq!(desk.holds().await, ["four"]);

    // And comes back.
    desk.google
        .world()
        .alter("deep", json!({"parents": ["papers"]}));
    desk.sync().await.expect("a sync");
    assert_eq!(desk.holds().await, ["four", "two"]);

    desk.google.world().delete("four");
    desk.sync().await.expect("a sync");
    assert_eq!(desk.holds().await, ["two"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_list_that_is_not_whole_changes_nothing() {
    let desk = Desk::new().await;
    desk.sync().await.expect("a sync");
    let before = Kept::load(&desk.file());
    desk.google.world().alter("one", json!({"trashed": true}));

    desk.google.world().incomplete = true;
    assert_eq!(
        desk.sync().await.expect_err("incomplete"),
        SyncError::Drive(DriveError::Incomplete)
    );
    desk.google.world().incomplete = false;

    let mut nonsense = Forced::error(FILES, 200, "");
    for body in [
        "{\"files\": []}",
        "{\"incompleteSearch\": false}",
        "{\"files\": [{\"id\": \"../x\", \"name\": \"x\", \"mimeType\": \"text/plain\"}], \"incompleteSearch\": false}",
        "<html>",
    ] {
        nonsense.body = body.to_string();
        // The first request under this path is about the chosen folder itself.
        let itself = file("papers", "Papers", super::testing::FOLDER, ROOT).to_string();
        let first = Forced { body: itself, ..nonsense.clone() };
        desk.google.world().forced.extend([first, nonsense.clone()]);
        assert_eq!(
            desk.sync().await.expect_err("nonsense"),
            SyncError::Drive(DriveError::Unreadable),
            "{body}"
        );
    }
    for _ in 0..5 {
        let error = Forced::error(FILES, 500, "backendError");
        desk.google.world().forced.push_back(error);
    }
    assert!(matches!(
        desk.sync().await.expect_err("down"),
        SyncError::Drive(DriveError::Offline(_))
    ));
    desk.google.world().refresh = None;
    desk.google.world().made += 1;
    assert_eq!(
        desk.sync().await.expect_err("signed out"),
        SyncError::Drive(DriveError::Reconnect)
    );
    assert_eq!(desk.holds().await, ["one", "two"]);
    assert_eq!(Kept::load(&desk.file()), before);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_account_changes_nothing() {
    let desk = Desk::new().await;
    desk.sync().await.expect("a sync");
    desk.google.world().account = "account-2".to_string();
    desk.google.world().files.clear();
    assert_eq!(
        desk.sync().await.expect_err("another"),
        SyncError::AnotherAccount
    );
    assert_eq!(desk.holds().await, ["one", "two"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chosen_folder_that_is_gone_is_said_to_be() {
    let mut desk = Desk::new().await;
    desk.choice = Choice::Places(vec![a_folder("deep"), a_folder("other")]);
    desk.sync().await.expect("a sync");
    assert_eq!(desk.holds().await, ["three", "two"]);
    desk.google.world().delete("deep");
    desk.google.world().delete("two");
    desk.sync().await.expect("a sync");
    assert_eq!(desk.holds().await, ["three"]);
    assert_eq!(Kept::load(&desk.file()).gone, ["The deep"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_library_that_was_cleared_is_filled_again() {
    let desk = Desk::new().await;
    desk.sync().await.expect("a sync");
    let held = desk.holds().await;
    let cleared = desk.rag.write().await.delete_by_space_id(SPACE).await;
    cleared.expect("cleared");
    assert!(desk.holds().await.is_empty());
    let report = desk.sync().await.expect("a sync");
    assert_eq!((report.files, report.listed), (held.len(), false));
    assert_eq!(desk.holds().await, held);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tokens_google_forgot_mean_a_new_list() {
    let desk = Desk::new().await;
    desk.sync().await.expect("a sync");
    desk.google.world().forgetful = true;
    let text = "Four is new.";
    desk.google
        .world()
        .write("four", "Four.txt", "papers", text);
    let report = desk.sync().await.expect("a sync");
    assert!(report.listed);
    assert_eq!(report.files, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn googles_documents_are_exported_whole() {
    let desk = Desk::new().await;
    let sheets = excel(&[
        ("Costs", &[&["Item", "Price"], &["Lantern", "forty"]]),
        ("Income", &[&["Source", "Sum"], &["Ferry", "ninety"]]),
    ]);
    {
        let mut world = desk.google.world();
        world.put(file("doc", "Plan", DOCUMENT, "papers"));
        world.contents.insert("doc".into(), word("Build a pier."));
        world.put(file("sheet", "Budget", SPREADSHEET, "papers"));
        world.contents.insert("sheet".into(), sheets);
        world.put(file("huge", "Huge", DOCUMENT, "papers"));
        let too_large = Forced::error(
            "/drive/v3/files/huge/export",
            403,
            "exportSizeLimitExceeded",
        );
        world.forced.push_back(too_large);
        let form = "application/vnd.google-apps.form";
        world.put(file("form", "Form", form, "papers"));
    }
    desk.sync().await.expect("a sync");
    assert!(desk.text_of("doc").await.contains("Build a pier."));
    let budget = desk.text_of("sheet").await;
    assert!(budget.contains("forty"), "{budget}");
    assert!(budget.contains("ninety"), "the second sheet too: {budget}");
    assert!(desk.reason_of("huge").contains("10 MB"));
    assert!(matches!(desk.state_of("form"), FileState::Skipped { .. }));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn files_that_are_not_read_say_why() {
    let desk = Desk::new().await;
    {
        let mut world = desk.google.world();
        let mut large = file("large", "Large.txt", "text/plain", "papers");
        large["size"] = json!((60 * 1024 * 1024).to_string());
        world.put(large);
        world.put(file("film", "Film.mp4", "video/mp4", "papers"));
        let mut kept = file("kept", "Kept.pdf", "application/pdf", "papers");
        kept["capabilities"] = json!({"canDownload": false});
        world.put(kept);
        world.write("keys", ".env", "papers", "TOKEN=1");
        world.write("blank", "Blank.txt", "papers", "   ");
        world.write("refused", "Refused.txt", "papers", "Not for you.");
        let refused = Forced::error("/drive/v3/files/refused", 403, "domainPolicy");
        world.forced.push_back(refused);
        world.write("broken", "Broken.docx", "papers", "not a Word file");
    }
    desk.sync().await.expect("a sync");
    assert_eq!(desk.holds().await, ["one", "two"]);
    assert!(desk.reason_of("large").contains("50 MB"));
    assert!(desk.reason_of("film").contains("type"));
    assert!(desk.reason_of("kept").contains("owner"));
    assert!(desk.reason_of("keys").starts_with("Kept back"));
    assert!(desk.reason_of("refused").contains("organisation"));
    desk.reason_of("blank");
    let broken = desk.reason_of("broken");
    assert!(!broken.contains("passing"), "says where it was: {broken}");
    let requests = desk.google.requests();
    assert!(!requests.iter().any(|r| r.contains("/files/keys")));

    // Not again until it changes, or the person asks.
    let tried = |desk: &Desk| {
        let requests = desk.google.requests();
        requests.iter().filter(|r| r.contains("alt=media")).count()
    };
    desk.sync().await.expect("a sync");
    assert_eq!(tried(&desk), 0);
    desk.sync_with(true, &|_| {}).await.expect("a sync");
    assert_eq!(tried(&desk), 3);
    assert_eq!(desk.holds().await, ["one", "refused", "two"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_download_that_breaks_off_is_begun_again() {
    let desk = Desk::new().await;
    let mut cut = Forced::error("/drive/v3/files/one", 200, "");
    cut.body = "The harb".to_string();
    cut.cut = true;
    desk.google.world().forced.push_back(cut);
    desk.sync().await.expect("a sync");
    assert_eq!(
        desk.text_of("one").await.trim(),
        "The harbour opens at six."
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sync_that_stops_goes_on_where_it_was() {
    let desk = Desk::new().await;
    let stopped = desk
        .sync_with(false, &|progress| {
            if progress.done == 1 {
                desk.state.cancel_source(SPACE);
            }
        })
        .await;
    assert_eq!(stopped.expect_err("stopped"), SyncError::Stopped);
    assert_eq!(desk.holds().await, ["one"]);
    assert_eq!(desk.state_of("two"), FileState::Waiting);
    assert!(Kept::load(&desk.file()).updated.is_none());

    let report = desk.sync().await.expect("a sync");
    assert_eq!((report.files, report.listed), (1, false));
    assert_eq!(desk.holds().await, ["one", "two"]);
    assert!(Kept::load(&desk.file()).updated.is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_a_crash_left_is_swept() {
    let desk = Desk::new().await;
    let left = desk.passing().join("0f/Secret plans.pdf");
    let leave = || {
        std::fs::create_dir_all(left.parent().expect("a folder")).expect("a folder");
        std::fs::write(&left, "left").expect("a file");
    };
    leave();
    sweep(&desk.passing());
    desk.nothing_passing();
    leave();
    desk.sync().await.expect("a sync");
    assert!(!left.exists());
    sweep(&desk.dir.path().join("never there"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_this_connectors_documents_are_taken_out() {
    let mut desk = Desk::new().await;
    let paper = desk.dir.path().join("mine.txt");
    std::fs::write(&paper, "My own words about the harbour.").expect("a file");
    let about = std::collections::HashMap::from([("space_id".to_string(), "folder-1".to_string())]);
    crate::indexing::index_file_with_notice(&desk.rag, &paper, about, None)
        .await
        .expect("indexed");
    desk.sync().await.expect("a sync");
    desk.choice = Choice::Places(vec![a_folder("other")]);
    assert_eq!(desk.sync().await.expect("a sync").removed, 2);
    assert_eq!(desk.holds().await, ["three"]);
    let rows = desk.rag.read().await.document_sources().await;
    let others = rows
        .expect("rows")
        .into_iter()
        .filter(|r| r.space_id == "folder-1");
    assert_eq!(others.count(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shared_drives_shortcuts_and_everything() {
    let mut desk = Desk::new().await;
    {
        let mut world = desk.google.world();
        world.drives = vec![("team".to_string(), "Team".to_string())];
        let in_team = |mut item: serde_json::Value| {
            item["driveId"] = json!("team");
            item
        };
        world.put(in_team(folder("plans", "Plans", "team")));
        world.write("pier", "Pier.txt", "plans", "The pier is long.");
        world.alter("pier", json!({"driveId": "team"}));
        world.write("given", "Given.txt", "", "Given by a friend.");
        world.alter("given", json!({"sharedWithMe": true}));
        let shortcut = "application/vnd.google-apps.shortcut";
        for (id, target, mime) in [
            ("to-three", "three", "text/plain"),
            ("to-other", "other", super::testing::FOLDER),
            ("to-nowhere", "nowhere", "text/plain"),
        ] {
            let mut item = file(id, id, shortcut, "papers");
            item["shortcutDetails"] = json!({"targetId": target, "targetMimeType": mime});
            world.put(item);
        }
    }
    desk.sync().await.expect("a sync");
    assert_eq!(desk.holds().await, ["one", "three", "two"]);
    assert!(desk.reason_of("to-other").contains("shortcut"));
    assert!(desk.reason_of("to-nowhere").contains("shortcut"));

    // A folder of a shared drive, then the drive.
    let folder = place(PlaceKind::Folder, "plans", Some("team"));
    for one in [folder, place(PlaceKind::Drive, "team", None)] {
        desk.choice = Choice::Places(vec![one]);
        desk.sync().await.expect("a sync");
        assert_eq!(desk.holds().await, ["pier"]);
    }
    // Changes in a shared drive are in its own log.
    {
        let mut world = desk.google.world();
        world.write("boat", "Boat.txt", "plans", "A boat.");
        world.files.retain(|f| f["id"] != "boat");
        world.logs.get_mut("").expect("a log").pop();
        let mut boat = file("boat", "Boat.txt", "text/plain", "plans");
        boat["driveId"] = json!("team");
        world.put(boat);
    }
    desk.sync().await.expect("a sync");
    assert_eq!(desk.holds().await, ["boat", "pier"]);

    desk.choice = Choice::Everything;
    desk.sync().await.expect("a sync");
    let all = ["boat", "given", "one", "pier", "three", "two"];
    assert_eq!(desk.holds().await, all);
    // The person leaves the shared drive.
    desk.google.world().drives.clear();
    desk.google.world().files.retain(|f| f["driveId"] != "team");
    desk.sync().await.expect("a sync");
    assert_eq!(desk.holds().await, ["given", "one", "three", "two"]);
}

#[tokio::test]
async fn drives_asked_for_only_when_one_is_chosen() {
    let google = FakeGoogle::open().await;
    let api = google.api();
    let choice = Choice::Places(vec![a_folder("papers")]);
    assert_eq!(api.drives_of(&choice).await, Ok(BTreeSet::new()));
    assert!(google.requests().is_empty());
}

// ── Names and links ─────────────────────────────────────────────────

#[test]
fn a_copy_has_a_name_any_system_takes() {
    assert_eq!(safe_name("Plan.pdf", "pdf"), "Plan.pdf");
    assert_eq!(safe_name("../../etc/passwd", "txt"), "______etc_passwd.txt");
    assert_eq!(safe_name("a:b\\c?.docx", "docx"), "a_b_c_.docx");
    assert_eq!(safe_name("NUL", "docx"), "NUL_.docx");
    assert_eq!(safe_name("com1.txt", "txt"), "com1_.txt");
    assert_eq!(safe_name("LPT\u{b9}", "txt"), "LPT\u{b9}_.txt");
    assert_eq!(safe_name("comb", "txt"), "comb.txt");
    assert_eq!(safe_name(" . ", "txt"), "_.txt");
    assert_eq!(safe_name("", "txt"), "document.txt");
    assert!(safe_name(&"é".repeat(500), "txt").chars().count() <= 84);
    assert_eq!(title("v1.2 plan"), "v1.2 plan");
    assert_eq!(title("Report.PDF"), "Report");
}

#[test]
fn only_googles_pages_are_opened() {
    let good = "https://docs.google.com/document/d/abc/edit?usp=drivesdk";
    assert_eq!(google_link(good).as_deref(), Some(good));
    for bad in [
        "http://docs.google.com/document/d/abc",
        "https://docs.google.com.evil.example/x",
        "https://evilgoogle.com/x",
        "https://docs.google.com@evil.example/x",
        "https://someone@docs.google.com/x",
        "https://docs.google.com:8443/x",
        "javascript:alert(1)",
        "",
    ] {
        assert_eq!(google_link(bad), None, "{bad}");
        assert_eq!(
            link_of("abc", Some(bad)),
            "https://drive.google.com/open?id=abc"
        );
    }
    assert_eq!(file_of("gdrive://file/a-B_9"), Some("a-B_9"));
    assert_eq!(file_of("gdrive://file/a/../b"), None);
    assert_eq!(file_of("zotero://item/x"), None);
}
