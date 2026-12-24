//! What is downloaded, kept and removed, without the network or the server
//! (those are in `live_tests`).

use std::collections::HashMap;
use std::sync::atomic::AtomicBool;

use async_trait::async_trait;
use bytes::Bytes;

use super::*;
use crate::embeddings::model_store::{OpenedStream, SourceError};

const BODY: &[u8] = b"a model file, long enough to be cut in the middle of its download";

fn guard() -> GuardCommand {
    GuardCommand {
        program: "no-guard".into(),
        args: Vec::new(),
        env: Vec::new(),
    }
}

fn models(dir: &Path) -> Arc<LocalModels> {
    Arc::new(LocalModels::new(dir, guard()))
}

/// Models whose engine counts as installed, where this platform has one.
fn models_with_engine(dir: &Path) -> Arc<LocalModels> {
    let models = models(dir);
    let archive = catalog::server_archive().expect("the tests run on a supported platform");
    install::tests::pretend_installed(&models.runtime_dir(), &archive);
    assert!(models.engine_installed());
    models
}

/// An offered model whose file is [`BODY`].
fn small_model() -> ModelEntry<'static> {
    static SHA: OnceLock<String> = OnceLock::new();
    ModelEntry {
        source: ModelFile {
            file: "small.gguf",
            sha256: SHA.get_or_init(|| hex::encode(Sha256::digest(BODY))),
            size: BODY.len() as u64,
            ..MODELS[0].source
        },
        ..MODELS[0]
    }
}

/// Serves files from memory.
#[derive(Default)]
struct Source {
    files: HashMap<String, Vec<u8>>,
    /// Ends every file here, as a lost connection does.
    cut_at: Option<usize>,
    /// Sends the bytes up to the cut, then nothing more, without ending.
    hangs: bool,
    /// What was asked for, and from which byte.
    asked: Mutex<Vec<(String, u64)>>,
}

impl Source {
    fn of(artifact: &crate::embeddings::model_store::ModelArtifact, body: &[u8]) -> Self {
        Self {
            files: HashMap::from([(artifact.url.clone(), body.to_vec())]),
            ..Self::default()
        }
    }

    fn asked(&self) -> Vec<(String, u64)> {
        lock(&self.asked).clone()
    }
}

#[async_trait]
impl ByteSource for Source {
    async fn open(&self, url: &str, offset: u64) -> Result<OpenedStream, SourceError> {
        use futures::StreamExt;
        lock(&self.asked).push((url.to_string(), offset));
        let body = self.files.get(url).ok_or("404")?;
        let end = self.cut_at.unwrap_or(body.len()).min(body.len());
        let part = body.get(offset as usize..end).unwrap_or_default();
        let sent = futures::stream::iter([Ok(Bytes::copy_from_slice(part))]);
        Ok(OpenedStream {
            start: offset,
            stream: if self.hangs {
                Box::pin(sent.chain(futures::stream::pending()))
            } else {
                Box::pin(sent)
            },
        })
    }
}

fn quiet(_: DownloadProgress) {}

fn plenty(_: &Path) -> std::io::Result<u64> {
    Ok(u64::MAX)
}

#[tokio::test]
async fn an_engine_with_a_wrong_checksum_is_refused_before_it_is_opened() {
    let dir = tempfile::tempdir().unwrap();
    let models = models(dir.path());
    let artifact = catalog::server_archive().unwrap().artifact();
    let source = Source::of(&artifact, &vec![0u8; artifact.size as usize]);
    let error = models
        .download_with(None, &source, &quiet, &plenty)
        .await
        .unwrap_err();
    assert!(
        matches!(&error, LocalModelError::Download(m) if m.contains("doesn't match the official copy")),
        "{error}"
    );
    assert!(!models.engine_installed());
    assert!(!dir
        .path()
        .join("local-models")
        .join(&artifact.relative_path)
        .exists());
    assert_eq!(models.downloading(), None, "another try may start");
}

#[tokio::test]
async fn a_model_with_a_wrong_checksum_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let models = models_with_engine(dir.path());
    let model = small_model();
    let mut changed = BODY.to_vec();
    changed[10] ^= 1;
    let source = Source::of(&model.artifact(), &changed);
    let error = models
        .download_with(Some(&model), &source, &quiet, &plenty)
        .await
        .unwrap_err();
    assert!(matches!(error, LocalModelError::Download(_)), "{error}");
    assert_eq!(models.on_disk(&model.source), OnDisk::No);
}

#[tokio::test(start_paused = true)]
async fn an_interrupted_download_continues_where_it_stopped() {
    let dir = tempfile::tempdir().unwrap();
    let models = models_with_engine(dir.path());
    let model = small_model();
    let cut = Source {
        cut_at: Some(20),
        ..Source::of(&model.artifact(), BODY)
    };
    let error = models
        .download_with(Some(&model), &cut, &quiet, &plenty)
        .await
        .unwrap_err();
    assert!(matches!(error, LocalModelError::Download(_)), "{error}");
    assert_eq!(models.on_disk(&model.source), OnDisk::Part { bytes: 20 });

    // Shodh was closed in between: another instance finds the part.
    let models = self::models(dir.path());
    let whole = Source::of(&model.artifact(), BODY);
    let last = Mutex::new(None);
    models
        .download_with(Some(&model), &whole, &|p| *lock(&last) = Some(p), &plenty)
        .await
        .unwrap();
    assert_eq!(whole.asked(), [(model.artifact().url, 20)]);
    assert_eq!(models.on_disk(&model.source), OnDisk::Yes);
    let last = lock(&last).unwrap();
    assert_eq!(
        (last.bytes, last.total),
        (BODY.len() as u64, BODY.len() as u64)
    );

    // Nothing left to download.
    let again = Source::default();
    models
        .download_with(Some(&model), &again, &quiet, &plenty)
        .await
        .unwrap();
    assert!(again.asked().is_empty());
}

#[tokio::test]
async fn a_stopped_download_ends_at_once_and_keeps_its_part() {
    let dir = tempfile::tempdir().unwrap();
    let models = models_with_engine(dir.path());
    let model = small_model();
    let source = Source {
        cut_at: Some(30),
        hangs: true,
        ..Source::of(&model.artifact(), BODY)
    };
    let part = models
        .root
        .join(format!("{}.part", model.artifact().relative_path));
    let stop = async {
        while std::fs::metadata(&part).map_or(0, |file| file.len()) < 30 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        models.cancel_download();
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(20), async {
        tokio::join!(
            models.download_with(Some(&model), &source, &quiet, &plenty),
            stop
        )
    })
    .await
    .expect("stopping does not wait for the network");
    assert_eq!(result, Err(LocalModelError::Cancelled));
    assert_eq!(models.downloading(), None);

    let whole = Source::of(&model.artifact(), BODY);
    models
        .download_with(Some(&model), &whole, &quiet, &plenty)
        .await
        .unwrap();
    assert_eq!(models.on_disk(&model.source), OnDisk::Yes);
    assert_eq!(whole.asked(), [(model.artifact().url, 30)], "it continued");
}

/// Stop ends the wait before the next try as well, which the card shows.
#[tokio::test(start_paused = true)]
async fn stopping_works_while_a_download_waits_to_go_on() {
    let dir = tempfile::tempdir().unwrap();
    let models = models_with_engine(dir.path());
    let model = small_model();
    let source = Source {
        cut_at: Some(30),
        ..Source::of(&model.artifact(), BODY)
    };
    let steps = Mutex::new(Vec::new());
    let stop_at_the_wait = |p: DownloadProgress| {
        lock(&steps).push((p.step, p.bytes));
        if p.step == DownloadStep::Waiting {
            models.cancel_download();
        }
    };
    let started = tokio::time::Instant::now();
    let result = models
        .download_with(Some(&model), &source, &stop_at_the_wait, &plenty)
        .await;
    assert_eq!(result, Err(LocalModelError::Cancelled));
    assert_eq!(started.elapsed().as_secs(), 0, "the wait is not sat out");
    assert_eq!(lock(&steps).last(), Some(&(DownloadStep::Waiting, 30)));
    assert_eq!(source.asked().len(), 1);
    assert_eq!(models.downloading(), None);
    assert_eq!(models.on_disk(&model.source), OnDisk::Part { bytes: 30 });
}

#[tokio::test]
async fn a_full_disk_is_said_before_anything_is_downloaded() {
    let dir = tempfile::tempdir().unwrap();
    let models = models_with_engine(dir.path());
    let model = small_model();
    let source = Source::of(&model.artifact(), BODY);
    let needed = BODY.len() as u64 + SPARE_DISK_BYTES;
    let error = models
        .download_with(Some(&model), &source, &quiet, &|_| Ok(needed - 1))
        .await
        .unwrap_err();
    assert_eq!(
        error,
        LocalModelError::DiskSpace {
            needed: gigabytes(needed),
            free: gigabytes(needed - 1),
        }
    );
    assert!(source.asked().is_empty());

    // Just enough is enough; and a part on disk is not counted again.
    models
        .download_with(Some(&model), &source, &quiet, &|_| Ok(needed))
        .await
        .unwrap();
}

#[tokio::test]
async fn one_download_at_a_time() {
    let dir = tempfile::tempdir().unwrap();
    let models = models_with_engine(dir.path());
    let model = small_model();
    let hanging = Source {
        cut_at: Some(5),
        hangs: true,
        ..Source::of(&model.artifact(), BODY)
    };
    let started = AtomicBool::new(false);
    let start = |_: DownloadProgress| started.store(true, Ordering::SeqCst);
    let first = models.download_with(Some(&model), &hanging, &start, &plenty);
    let second = async {
        while !started.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(models.downloading(), Some(Some(model.id.to_string())));
        let refused = models
            .download_with(Some(&model), &Source::default(), &quiet, &plenty)
            .await;
        assert_eq!(refused, Err(LocalModelError::Downloading));
        assert_eq!(
            models.remove(model.id).await,
            Err(LocalModelError::Downloading)
        );
        models.cancel_download();
    };
    let (first, ()) = tokio::join!(first, second);
    assert_eq!(first, Err(LocalModelError::Cancelled));
}

#[tokio::test]
async fn a_deleted_model_frees_its_space() {
    let dir = tempfile::tempdir().unwrap();
    let models = models_with_engine(dir.path());
    let folder = dir
        .path()
        .join("local-models")
        .join(MODELS[0].source.folder());
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join(MODELS[0].source.file), b"x").unwrap();
    models.remove(MODELS[0].id).await.unwrap();
    assert!(!folder.exists());
    // Twice is fine: it is gone.
    models.remove(MODELS[0].id).await.unwrap();
}

#[tokio::test]
async fn an_own_file_is_listed_used_and_never_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("My Model (Q4).gguf");
    std::fs::write(&file, gguf::tests::header(&gguf::tests::CHAT, None)).unwrap();
    let models = models_with_engine(dir.path());
    let changes = Arc::new(AtomicU64::new(0));
    let counted = changes.clone();
    models.on_change(move || {
        counted.fetch_add(1, Ordering::SeqCst);
    });

    let own = models.add_own(&file).unwrap();
    assert_eq!(own.name, "My model");
    assert!(
        crate::harness::model::is_valid_model_id(&own.id),
        "{}",
        own.id
    );
    assert_eq!(models.add_own(&file).unwrap(), own, "added once");
    assert_eq!(models.own_models(), [own.clone()]);
    assert!(models
        .usable()
        .contains(&(own.id.clone(), own.name.clone())));
    assert_eq!(models.installed_name(&own.id).as_deref(), Some("My model"));
    assert!(changes.load(Ordering::SeqCst) > 0);

    // Another instance (the next start of Shodh) knows it too.
    assert_eq!(self::models(dir.path()).own_models(), [own.clone()]);

    models.remove(&own.id).await.unwrap();
    assert!(models.own_models().is_empty());
    assert!(file.is_file(), "the person's file stays");

    let own = models.add_own(&file).unwrap();
    std::fs::remove_file(&file).unwrap();
    assert!(
        models.usable().is_empty(),
        "a file that is gone is not offered"
    );
    assert!(matches!(
        models.connect(&own.id).await,
        Err(LocalModelError::FileMissing(_))
    ));
    assert!(matches!(
        models.add_own(&file),
        Err(LocalModelError::File(gguf::GgufError::Unreadable(_)))
    ));
}

#[tokio::test]
async fn nothing_starts_without_the_model_and_the_engine() {
    let dir = tempfile::tempdir().unwrap();
    let models = models(dir.path());
    assert!(models.usable().is_empty());
    assert!(!models.engine_installed());
    assert_eq!(models.state(), RunState::Stopped);
    assert!(models.connection().is_none() && models.provider_config().is_none());
    assert!(matches!(
        models.connect(MODELS[0].id).await,
        Err(LocalModelError::NotInstalled)
    ));
    let file = dir.path().join("own.gguf");
    std::fs::write(&file, gguf::tests::header(&gguf::tests::CHAT, None)).unwrap();
    let own = models.add_own(&file).unwrap();
    assert!(matches!(
        models.connect(&own.id).await,
        Err(LocalModelError::EngineMissing)
    ));
    assert_eq!(models.state(), RunState::Stopped);
}

/// An engine that ends at once (here: not a program at all) is a failure with a
/// reason, kept until the model is removed, and not a graphics problem only.
#[tokio::test]
async fn a_failed_start_keeps_its_reason() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("own.gguf");
    std::fs::write(&file, gguf::tests::header(&gguf::tests::CHAT, None)).unwrap();
    let models = models_with_engine(dir.path());
    let own = models.add_own(&file).unwrap();
    let error = models.connect(&own.id).await.unwrap_err();
    assert!(matches!(error, LocalModelError::Start(_)), "{error}");
    assert_eq!(
        models.state(),
        RunState::Failed {
            model: own.id.clone(),
            reason: error.to_string()
        }
    );
    models.remove(&own.id).await.unwrap();
    assert_eq!(models.state(), RunState::Stopped);
}
