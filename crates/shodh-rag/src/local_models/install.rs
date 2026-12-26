//! Unpacking the pinned server archive.
//!
//! The archive is checked against its SHA-256 before it is opened
//! ([`crate::embeddings::model_store`]). Only the files the server needs are
//! unpacked, by name, into a new folder that is moved into place once complete;
//! nothing in the archive decides where a file goes.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::catalog::{ServerArchive, SERVER_BUILD};

/// The most one unpacked file may hold (the largest, the Vulkan library, is
/// about 70 MB).
const MAX_FILE_BYTES: u64 = 512 * 1024 * 1024;
/// Written last: the files of a complete installation and their sizes.
const MANIFEST: &str = "installed.json";
/// The folder of the graphics library, loaded only for an attempt on the
/// graphics card ([`super::server`]): beside the server, llama.cpp would load
/// it on every start, and a broken graphics driver could then stop the CPU
/// attempt too.
const GRAPHICS_DIR: &str = "graphics";

/// The program and library names (without `lib`, extension or version) the
/// server loads.
const LIBRARIES: [&str; 11] = [
    "llama-server-impl",
    "llama-common",
    "llama",
    "mtmd",
    "ggml",
    "ggml-base",
    "ggml-cpu",
    "ggml-metal",
    "ggml-blas",
    "ggml-rpc",
    "omp",
];
const GRAPHICS_LIBRARY: &str = "ggml-vulkan";

/// Left out on Windows: the only processor library that uses AMX (server Xeons), whose
/// memory it frees with the wrong function there. That corrupts the server's heap and
/// ends it (0xc0000374) when it unloads the model. The server then takes the next best
/// library. <https://github.com/ggml-org/llama.cpp/issues/33655>
const FAULTY_ON_WINDOWS: &str = "ggml-cpu-sapphirerapids.dll";

#[derive(Debug, thiserror::Error)]
pub enum UnpackError {
    #[error("the engine could not be unpacked: {0}")]
    Io(#[from] std::io::Error),
    #[error("the engine's archive is not as expected: {0}")]
    Archive(String),
}

impl From<zip::result::ZipError> for UnpackError {
    fn from(error: zip::result::ZipError) -> Self {
        match error {
            zip::result::ZipError::Io(e) => Self::Io(e),
            other => Self::Archive(other.to_string()),
        }
    }
}

/// What an installation holds ([`MANIFEST`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Manifest {
    /// The SHA-256 of the archive it came from.
    archive: String,
    /// Each file's size, by its path in the folder.
    files: BTreeMap<String, u64>,
}

/// An unpacked server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Engine {
    pub server: PathBuf,
    /// The Vulkan library, where the build has one.
    pub graphics_library: Option<PathBuf>,
    /// Arguments that come before the server's own: for tests, whose engine is a program
    /// with its own.
    pub first_args: Vec<OsString>,
}

fn server_name() -> &'static str {
    if cfg!(windows) {
        "llama-server.exe"
    } else {
        "llama-server"
    }
}

/// The folder (under the store's `runtime` folder) of the pinned server.
pub fn engine_dir(runtime: &Path) -> PathBuf {
    runtime.join(format!("llama-{SERVER_BUILD}"))
}

/// Where a file of the archive goes, or `None` when it is not needed.
fn destination(name: &str) -> Option<String> {
    if name.contains(['/', '\\', ':']) {
        return None;
    }
    if name == FAULTY_ON_WINDOWS {
        return None;
    }
    if name == server_name() || name.starts_with("LICENSE") {
        return Some(name.to_string());
    }
    let stem = name.strip_prefix("lib").unwrap_or(name);
    let stem = if let Some(stem) = stem.strip_suffix(".dll") {
        stem
    } else if let Some(stem) = stem.strip_suffix(".dylib") {
        // `ggml-base.0.9.1`: a version follows the name.
        stem.split('.').next()?
    } else {
        stem.split_once(".so").map(|(stem, _)| stem)?
    };
    if stem == GRAPHICS_LIBRARY {
        return Some(format!("{GRAPHICS_DIR}/{name}"));
    }
    // The CPU library comes once per processor family (`ggml-cpu-haswell`).
    (LIBRARIES.contains(&stem) || stem.starts_with("ggml-cpu-")).then(|| name.to_string())
}

/// The installed server in `runtime`, when every file of it is there with its
/// size (an antivirus may have taken one away). Reads no file but the manifest.
pub fn installed(runtime: &Path, archive: &ServerArchive) -> Option<Engine> {
    let dir = engine_dir(runtime);
    let manifest: Manifest =
        serde_json::from_slice(&std::fs::read(dir.join(MANIFEST)).ok()?).ok()?;
    let complete = manifest.archive == archive.sha256
        && manifest
            .files
            .iter()
            .all(|(file, size)| std::fs::metadata(dir.join(file)).is_ok_and(|m| m.len() == *size));
    let server = dir.join(server_name());
    if !complete || !server.is_file() {
        return None;
    }
    let graphics_library = manifest
        .files
        .keys()
        .find(|file| file.starts_with(GRAPHICS_DIR))
        .map(|file| dir.join(file));
    Some(Engine {
        server,
        graphics_library,
        first_args: Vec::new(),
    })
}

/// Unpack the checked archive at `path` into `runtime`, replacing any server
/// there. Blocking.
pub fn unpack(path: &Path, archive: &ServerArchive, runtime: &Path) -> Result<Engine, UnpackError> {
    std::fs::create_dir_all(runtime)?;
    let temporary = tempdir_in(runtime)?;
    let result = unpack_into(path, &temporary)
        .and_then(|files| {
            if !files.contains_key(server_name()) {
                return Err(UnpackError::Archive(format!("it has no {}", server_name())));
            }
            let manifest = Manifest {
                archive: archive.sha256.to_string(),
                files,
            };
            let json = serde_json::to_vec_pretty(&manifest).map_err(std::io::Error::other)?;
            std::fs::write(temporary.join(MANIFEST), json)?;
            remove_other_engines(runtime, &temporary)?;
            std::fs::rename(&temporary, engine_dir(runtime))?;
            Ok(())
        })
        .and_then(|()| {
            installed(runtime, archive)
                .ok_or_else(|| UnpackError::Archive("its files did not stay in place".into()))
        });
    if result.is_err() && temporary.exists() {
        if let Err(e) = std::fs::remove_dir_all(&temporary) {
            tracing::warn!(error = %e, "an unfinished engine folder could not be removed");
        }
    }
    result
}

fn tempdir_in(runtime: &Path) -> std::io::Result<PathBuf> {
    let dir = runtime.join(format!("unpack-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir(&dir)?;
    Ok(dir)
}

/// Older servers, and folders an interrupted unpacking left.
fn remove_other_engines(runtime: &Path, keep: &Path) -> std::io::Result<()> {
    for entry in std::fs::read_dir(runtime)? {
        let path = entry?.path();
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let engine = name.starts_with("llama-") || name.starts_with("unpack-");
        if engine && path != keep && path.is_dir() {
            std::fs::remove_dir_all(&path)?;
        }
    }
    Ok(())
}

fn unpack_into(path: &Path, dir: &Path) -> Result<BTreeMap<String, u64>, UnpackError> {
    let file = std::fs::File::open(path)?;
    if path.extension().is_some_and(|e| e == "zip") {
        unpack_zip(file, dir)
    } else {
        unpack_tar(file, dir)
    }
}

/// The Windows archives: every file at the top.
fn unpack_zip(file: std::fs::File, dir: &Path) -> Result<BTreeMap<String, u64>, UnpackError> {
    let mut archive = zip::ZipArchive::new(file)?;
    let mut files = BTreeMap::new();
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        if !entry.is_file() {
            continue;
        }
        let Some(to) = destination(&entry.name()?) else {
            continue;
        };
        let size = write_file(&mut entry, dir, &to, false)?;
        files.insert(to, size);
    }
    Ok(files)
}

/// The macOS and Linux archives: one folder of files, with links between the
/// versions of a library's name.
fn unpack_tar(file: std::fs::File, dir: &Path) -> Result<BTreeMap<String, u64>, UnpackError> {
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(file));
    let mut files = BTreeMap::new();
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        let parts: Vec<&std::ffi::OsStr> = path
            .components()
            .filter(|c| !matches!(c, std::path::Component::CurDir))
            .map(|c| c.as_os_str())
            .collect();
        let [_, name] = parts.as_slice() else {
            continue;
        };
        let Some(to) = name.to_str().and_then(destination) else {
            continue;
        };
        match entry.header().entry_type() {
            tar::EntryType::Regular => {
                let executable = entry.header().mode()? & 0o111 != 0;
                let size = write_file(&mut entry, dir, &to, executable)?;
                files.insert(to, size);
            }
            tar::EntryType::Symlink => {
                let target = entry
                    .link_name()?
                    .and_then(|t| t.to_str().map(str::to_string))
                    .unwrap_or_default();
                // Only a name in the same folder, itself a file that is unpacked.
                if destination(&target).is_none() {
                    return Err(UnpackError::Archive(format!("{to} links to {target:?}")));
                }
                link(&target, &dir.join(&to))?;
            }
            _ => {}
        }
    }
    Ok(files)
}

#[cfg(unix)]
fn link(target: &str, at: &Path) -> std::io::Result<()> {
    if let Some(parent) = at.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::os::unix::fs::symlink(target, at)
}

/// The Windows archives have no links, and the others are never unpacked there.
#[cfg(not(unix))]
fn link(_target: &str, _at: &Path) -> std::io::Result<()> {
    Err(std::io::Error::from(std::io::ErrorKind::Unsupported))
}

/// Write one file of the archive to `dir/to`; returns its size.
fn write_file(
    from: &mut impl Read,
    dir: &Path,
    to: &str,
    executable: bool,
) -> Result<u64, UnpackError> {
    let path = dir.join(to);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut out = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    let size = std::io::copy(&mut from.take(MAX_FILE_BYTES + 1), &mut out)?;
    if size > MAX_FILE_BYTES {
        return Err(UnpackError::Archive(format!("{to} is too large")));
    }
    out.flush()?;
    set_mode(&out, executable)?;
    Ok(size)
}

#[cfg(unix)]
fn set_mode(file: &std::fs::File, executable: bool) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = if executable { 0o755 } else { 0o644 };
    file.set_permissions(std::fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn set_mode(_file: &std::fs::File, _executable: bool) -> std::io::Result<()> {
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// An installation of `archive` that is complete by its manifest but holds
    /// no program.
    pub(crate) fn pretend_installed(runtime: &Path, archive: &ServerArchive) {
        let dir = engine_dir(runtime);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(server_name()), b"not a program").unwrap();
        let manifest = Manifest {
            archive: archive.sha256.to_string(),
            files: BTreeMap::from([(server_name().to_string(), 13)]),
        };
        std::fs::write(dir.join(MANIFEST), serde_json::to_vec(&manifest).unwrap()).unwrap();
    }

    const ARCHIVE: ServerArchive = ServerArchive {
        file: "test",
        sha256: "aa",
        size: 1,
    };

    fn zip_with(path: &Path, files: &[(&str, &[u8])]) {
        let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        for (name, data) in files {
            zip.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap();
    }

    fn file(tar: &mut tar::Builder<impl Write>, name: &str, data: &[u8], mode: u32) {
        let mut header = tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(mode);
        header.set_cksum();
        tar.append_data(&mut header, name, data).unwrap();
    }

    fn symlink(tar: &mut tar::Builder<impl Write>, name: &str, target: &str) {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Symlink);
        header.set_size(0);
        tar.append_link(&mut header, name, target).unwrap();
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = walkdir::WalkDir::new(dir)
            .into_iter()
            .map(|e| e.unwrap())
            .filter(|e| !e.file_type().is_dir())
            .map(|e| {
                e.path()
                    .strip_prefix(dir)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/")
            })
            .collect();
        names.sort();
        names
    }

    #[test]
    fn only_the_servers_files_are_unpacked_and_graphics_apart() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("a.zip");
        zip_with(
            &archive,
            &[
                (server_name(), b"server"),
                ("ggml.dll", b"1"),
                ("ggml-cpu-haswell.dll", b"22"),
                ("ggml-cpu-sapphirerapids.dll", b"faulty"),
                ("ggml-vulkan.dll", b"333"),
                ("LICENSE-LLVM-OpenMP", b"text"),
                ("llama-cli.exe", b"not needed"),
                ("../ggml.dll", b"outside"),
                ("sub/ggml-base.dll", b"nested"),
                ("LICENSE/../../LICENSE", b"outside"),
            ],
        );
        let runtime = dir.path().join("runtime");
        std::fs::create_dir_all(runtime.join("llama-b1")).unwrap();
        std::fs::create_dir_all(runtime.join("unpack-left")).unwrap();
        let engine = unpack(&archive, &ARCHIVE, &runtime).unwrap();
        assert_eq!(
            names(&engine_dir(&runtime)),
            [
                "LICENSE-LLVM-OpenMP",
                "ggml-cpu-haswell.dll",
                "ggml.dll",
                "graphics/ggml-vulkan.dll",
                "installed.json",
                server_name(),
            ]
        );
        assert_eq!(std::fs::read(&engine.server).unwrap(), b"server");
        assert!(engine.graphics_library.as_ref().unwrap().is_file());
        assert!(!dir.path().join("ggml.dll").exists());
        assert!(!dir.path().join("LICENSE").exists());
        // The older server and the unfinished folder are gone.
        assert_eq!(std::fs::read_dir(&runtime).unwrap().count(), 1);
        assert_eq!(installed(&runtime, &ARCHIVE), Some(engine));

        // Another pinned archive, or a file taken away: not installed.
        let other = ServerArchive {
            sha256: "bb",
            ..ARCHIVE
        };
        assert_eq!(installed(&runtime, &other), None);
        std::fs::remove_file(engine_dir(&runtime).join("ggml.dll")).unwrap();
        assert_eq!(installed(&runtime, &ARCHIVE), None);
        // Installing again repairs it.
        unpack(&archive, &ARCHIVE, &runtime).unwrap();
        assert!(installed(&runtime, &ARCHIVE).is_some());
    }

    #[test]
    fn an_archive_without_the_server_leaves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("a.zip");
        zip_with(&archive, &[("ggml.dll", b"1")]);
        let runtime = dir.path().join("runtime");
        assert!(matches!(
            unpack(&archive, &ARCHIVE, &runtime),
            Err(UnpackError::Archive(_))
        ));
        assert_eq!(std::fs::read_dir(&runtime).unwrap().count(), 0);
    }

    #[test]
    fn a_link_out_of_the_folder_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("a.tar.gz");
        let gz = flate2::write::GzEncoder::new(
            std::fs::File::create(&archive).unwrap(),
            flate2::Compression::fast(),
        );
        let mut tar = tar::Builder::new(gz);
        file(&mut tar, &format!("llama/{}", server_name()), b"s", 0o755);
        symlink(&mut tar, "llama/libllama.dylib", "../../libllama.dylib");
        tar.into_inner().unwrap().finish().unwrap();
        let runtime = dir.path().join("runtime");
        assert!(matches!(
            unpack(&archive, &ARCHIVE, &runtime),
            Err(UnpackError::Archive(_))
        ));
        assert_eq!(std::fs::read_dir(&runtime).unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn a_tar_keeps_the_program_runnable_and_its_library_links() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("a.tar.gz");
        let gz = flate2::write::GzEncoder::new(
            std::fs::File::create(&archive).unwrap(),
            flate2::Compression::fast(),
        );
        let mut tar = tar::Builder::new(gz);
        file(&mut tar, "llama-b1/llama-server", b"server", 0o755);
        file(&mut tar, "llama-b1/libggml.0.9.1.dylib", b"lib", 0o644);
        symlink(&mut tar, "llama-b1/libggml.0.dylib", "libggml.0.9.1.dylib");
        symlink(&mut tar, "llama-b1/libggml.dylib", "libggml.0.dylib");
        file(&mut tar, "llama-b1/libggml-vulkan.so", b"gpu", 0o644);
        file(&mut tar, "llama-b1/llama-cli", b"no", 0o755);
        file(&mut tar, "llama-b1/LICENSE", b"MIT", 0o644);
        tar.into_inner().unwrap().finish().unwrap();
        let runtime = dir.path().join("runtime");
        let engine = unpack(&archive, &ARCHIVE, &runtime).unwrap();
        let mode = std::fs::metadata(&engine.server).unwrap().permissions();
        assert_eq!(mode.mode() & 0o777, 0o755);
        let home = engine_dir(&runtime);
        assert_eq!(std::fs::read(home.join("libggml.dylib")).unwrap(), b"lib");
        assert!(!home.join("llama-cli").exists());
        assert!(engine
            .graphics_library
            .unwrap()
            .ends_with("graphics/libggml-vulkan.so"));
    }

    #[test]
    fn library_names_with_versions_are_recognised() {
        for name in [
            "libllama.dylib",
            "libllama.0.dylib",
            "libggml-base.so.0.9.1",
            "libggml-cpu-x64.so",
            "libmtmd.so",
            "libomp.dll",
            "llama-server-impl.dll",
            "libllama-server-impl.dylib",
        ] {
            assert_eq!(destination(name).as_deref(), Some(name));
        }
        for name in ["llama-bench", "libllama-cli-impl.so", "README.md", "", ".."] {
            assert_eq!(destination(name), None, "{name}");
        }
    }
}
