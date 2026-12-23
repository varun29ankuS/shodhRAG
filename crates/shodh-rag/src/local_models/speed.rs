//! Where a model runs fastest on this computer: its graphics or its processor.
//!
//! A card with memory of its own that holds the whole model is always the faster one.
//! Integrated graphics are not: they share the processor's memory, and some read a
//! prompt more slowly than the processor beside them. So the first start of a model
//! measures both and the faster one is kept in [`FILE`], for this model, engine,
//! graphics and driver.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::catalog::SERVER_BUILD;
use super::server::Processor;
use crate::compute::provider::{probe_gpus, GpuProbe};

const FILE: &str = "speed.json";
/// Choices kept: more than one computer needs, so an old driver's go away.
const KEPT: usize = 32;
/// Tokens of the measured prompt (one batch) and answer.
const PROMPT_TOKENS: u32 = 512;
const ANSWER_TOKENS: u32 = 24;
/// Graphics must be this much faster than the processor: less is within what one
/// measurement can be off by.
const MARGIN: f64 = 1.1;

/// A graphics device, as the engine lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    /// The engine's name for it (`Vulkan0`).
    pub id: String,
    /// `Intel(R) Iris(R) Xe Graphics`.
    pub name: String,
}

/// One line of `llama-server --list-devices`:
/// `  Vulkan0: Intel(R) Iris(R) Xe Graphics (8054 MiB, 7600 MiB free)`. `None` for any
/// other line, and for a device without memory (a maths library, not graphics).
fn device(line: &str) -> Option<Device> {
    let (id, rest) = line.trim().split_once(": ")?;
    let (name, memory) = rest.rsplit_once(" (")?;
    let (total, _) = memory.split_once(" MiB,")?;
    let real = !id.is_empty()
        && id.chars().all(|c| c.is_ascii_alphanumeric())
        && total.trim().parse::<u64>().ok()? > 0;
    real.then(|| Device {
        id: id.to_string(),
        name: name.trim().to_string(),
    })
}

/// Whether the processor pretends to be this device.
fn is_software(device: &Device) -> bool {
    let name = device.name.to_ascii_lowercase();
    [
        "llvmpipe",
        "lavapipe",
        "softpipe",
        "swiftshader",
        "microsoft basic render",
        "warp",
        "(cpu)",
    ]
    .iter()
    .any(|software| name.contains(software))
}

/// The graphics devices in the engine's list, and whether it holds others too, which
/// must then not be used.
pub fn graphics_devices(lines: &[String]) -> (Vec<Device>, bool) {
    let listed: Vec<Device> = lines.iter().filter_map(|line| device(line)).collect();
    let all = listed.len();
    let graphics: Vec<Device> = listed.into_iter().filter(|d| !is_software(d)).collect();
    let others = graphics.len() < all;
    (graphics, others)
}

/// How fast a model reads and writes, in tokens a second.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Speed {
    pub reads: f64,
    pub writes: f64,
}

impl Speed {
    /// The request that measures it. Any model has these tokens.
    pub fn request() -> Value {
        json!({
            "prompt": (1000..1000 + PROMPT_TOKENS).collect::<Vec<u32>>(),
            "n_predict": ANSWER_TOKENS,
            "ignore_eos": true,
            "cache_prompt": false,
            "temperature": 0,
        })
    }

    /// The speeds in the answer to [`Speed::request`].
    pub fn of(answer: &Value) -> Option<Self> {
        let speed = |name: &str| {
            answer["timings"][name]
                .as_f64()
                .filter(|v| v.is_finite() && *v > 0.0)
        };
        Some(Self {
            reads: speed("prompt_per_second")?,
            writes: speed("predicted_per_second")?,
        })
    }

    /// Seconds for a usual step of an answer: what a search found is read, and a
    /// paragraph is written.
    fn step_seconds(&self) -> f64 {
        2000.0 / self.reads + 200.0 / self.writes
    }
}

/// The faster one. Graphics that could not be measured lose; a processor that could
/// not leaves the graphics.
pub fn faster(graphics: Option<Speed>, cpu: Option<Speed>) -> Processor {
    match (graphics, cpu) {
        (Some(graphics), Some(cpu)) if cpu.step_seconds() < graphics.step_seconds() * MARGIN => {
            Processor::Cpu
        }
        (Some(_), _) => Processor::Graphics,
        (None, _) => Processor::Cpu,
    }
}

/// A measured choice.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Choice {
    pub processor: Processor,
    pub graphics: Option<Speed>,
    pub cpu: Option<Speed>,
    /// When, in seconds since 1970: the oldest are forgotten first.
    at: u64,
}

impl Choice {
    pub fn new(graphics: Option<Speed>, cpu: Option<Speed>) -> Self {
        Self {
            processor: faster(graphics, cpu),
            graphics,
            cpu,
            at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs()),
        }
    }
}

/// What a choice holds for: the model's file, the engine, the graphics and their
/// drivers.
pub fn key(model: &Path, size: u64, devices: &[Device]) -> String {
    let drivers: Vec<(String, Option<String>)> = match probe_gpus() {
        GpuProbe::Devices(found) => found.into_iter().map(|d| (d.name, d.driver)).collect(),
        GpuProbe::Unsupported | GpuProbe::Failed(_) => Vec::new(),
    };
    let names: Vec<&str> = devices.iter().map(|d| d.name.as_str()).collect();
    let file = model.file_name().map(|n| n.to_string_lossy());
    let what = json!([file, size, SERVER_BUILD, names, drivers]);
    hex::encode(&Sha256::digest(what.to_string().as_bytes())[..16])
}

fn read(folder: &Path) -> BTreeMap<String, Choice> {
    std::fs::read(folder.join(FILE))
        .ok()
        .and_then(|json| serde_json::from_slice(&json).ok())
        .unwrap_or_default()
}

/// The choice made before for `key`.
pub fn remembered(folder: &Path, key: &str) -> Option<Choice> {
    read(folder).remove(key)
}

/// Keep `choice` for the next start. One that cannot be kept is measured again.
pub fn remember(folder: &Path, key: &str, choice: Choice) {
    let mut choices = read(folder);
    choices.insert(key.to_string(), choice);
    while choices.len() > KEPT {
        let Some(oldest) = choices
            .iter()
            .min_by_key(|(_, choice)| choice.at)
            .map(|(key, _)| key.clone())
        else {
            break;
        };
        choices.remove(&oldest);
    }
    let write = || -> std::io::Result<()> {
        let path = folder.join(FILE);
        let temporary = path.with_extension("json.tmp");
        std::fs::write(
            &temporary,
            serde_json::to_vec_pretty(&choices).map_err(std::io::Error::other)?,
        )?;
        std::fs::rename(&temporary, &path)
    };
    if let Err(e) = write() {
        tracing::warn!(error = %e, "the faster processor could not be remembered");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Vec<String> {
        text.lines().map(str::to_string).collect()
    }

    fn speed(reads: f64, writes: f64) -> Option<Speed> {
        Some(Speed { reads, writes })
    }

    #[test]
    fn only_real_graphics_count() {
        let (none, others) = graphics_devices(&lines("Available devices:\n  (none)"));
        assert_eq!((none.len(), others), (0, false));
        let (graphics, others) = graphics_devices(&lines(
            "load_backend: loaded Vulkan backend from C:\\x\\ggml-vulkan.dll\n\
             Available devices:\n  \
             Vulkan0: Intel(R) Iris(R) Xe Graphics (8054 MiB, 7600 MiB free)\n  \
             Vulkan1: NVIDIA GeForce RTX 4060 Laptop GPU (8188 MiB, 7805 MiB free)",
        ));
        assert_eq!(
            graphics
                .iter()
                .map(|d| (d.id.as_str(), d.name.as_str()))
                .collect::<Vec<_>>(),
            [
                ("Vulkan0", "Intel(R) Iris(R) Xe Graphics"),
                ("Vulkan1", "NVIDIA GeForce RTX 4060 Laptop GPU")
            ]
        );
        assert!(!others);
        for software in [
            "Vulkan0: llvmpipe (LLVM 19.1.1, 256 bits) (15990 MiB, 15990 MiB free)",
            "Vulkan0: SwiftShader Device (Subzero) (4096 MiB, 4096 MiB free)",
            "Vulkan0: Microsoft Basic Render Driver (8191 MiB, 8191 MiB free)",
        ] {
            let (graphics, others) = graphics_devices(&lines(software));
            assert_eq!((graphics.len(), others), (0, true), "{software}");
        }
        // A maths library is listed without memory.
        let (graphics, _) = graphics_devices(&lines("BLAS: Accelerate (0 MiB, 0 MiB free)"));
        assert!(graphics.is_empty());
    }

    #[test]
    fn the_faster_one_is_chosen() {
        // Integrated graphics that read faster and write as fast.
        assert_eq!(
            faster(speed(180.0, 9.0), speed(60.0, 9.0)),
            Processor::Graphics
        );
        // Slower ones, and ones too close to call.
        assert_eq!(faster(speed(40.0, 5.0), speed(60.0, 9.0)), Processor::Cpu);
        assert_eq!(faster(speed(61.0, 9.0), speed(60.0, 9.0)), Processor::Cpu);
        assert_eq!(faster(None, speed(60.0, 9.0)), Processor::Cpu);
        assert_eq!(faster(speed(40.0, 5.0), None), Processor::Graphics);
    }

    #[test]
    fn the_servers_timings_are_read() {
        let answer = json!({"timings": {"prompt_per_second": 217.7, "predicted_per_second": 26.5}});
        assert_eq!(Speed::of(&answer), speed(217.7, 26.5));
        assert_eq!(Speed::of(&json!({"content": "x"})), None);
        assert_eq!(
            Speed::request()["prompt"].as_array().unwrap().len(),
            PROMPT_TOKENS as usize
        );
    }

    #[test]
    fn a_choice_is_kept_for_the_same_model_and_graphics() {
        let dir = tempfile::tempdir().unwrap();
        let iris = [Device {
            id: "Vulkan0".into(),
            name: "Iris".into(),
        }];
        let this = key(Path::new("/m/a.gguf"), 5, &iris);
        assert_eq!(this, key(Path::new("/other/a.gguf"), 5, &iris));
        assert_ne!(this, key(Path::new("/m/a.gguf"), 6, &iris));
        assert_ne!(this, key(Path::new("/m/a.gguf"), 5, &[]));
        assert_eq!(remembered(dir.path(), &this), None);
        let choice = Choice::new(speed(40.0, 5.0), speed(60.0, 9.0));
        remember(dir.path(), &this, choice);
        assert_eq!(remembered(dir.path(), &this), Some(choice));
        assert_eq!(choice.processor, Processor::Cpu);
        for n in 0..40 {
            remember(dir.path(), &format!("k{n}"), Choice { at: n, ..choice });
        }
        assert_eq!(read(dir.path()).len(), KEPT);
        std::fs::write(dir.path().join(FILE), "not json").unwrap();
        assert_eq!(remembered(dir.path(), &this), None);
    }
}
