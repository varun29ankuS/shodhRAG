# Built-in models

One click in **Settings → Models** (or the first run) gets a local model that answers from the library with tools, without Ollama or LM Studio.

## Decisions

| Question | Decision | Why |
|---|---|---|
| Engine | llama.cpp's official `llama-server`, a child process | It parses tool calls with the model's own template; the in-process provider could not call tools, so no chat could use it. |
| Pin | release `b13642` (2026-12-23), one archive per platform with its SHA-256 (`local_models/catalog.rs`) | GitHub's published digests, checked against the downloaded Windows x64, macOS arm64 and Linux x64 archives. |
| Archive | Vulkan build on Windows and Linux, Metal on macOS | The Vulkan archive is the CPU one plus one library, so one 18–31 MB download serves both. |
| Bundling | downloaded on the click, never in the installer | Most people who connect a cloud model never need it. |
| Path to the model | the existing OpenAI-compatible path: a provider block in the runtime's `models.yml` | Chats, automations, tables and memory learning share one road. |
| How many | one server, one answer at a time, 32,768 tokens of context | Two models do not fit in the memory of the computers this is for. A switch waits for the running answer. |
| Processor | graphics first, for at most 4 minutes; if it does not start, cannot answer one word, or its server ends by itself later, the processor, remembered until Shodh restarts | A driver that fails must not leave the person without a model. |
| Unloading | after 10 minutes idle the server drops the model and loads it again on the next request | The memory goes back to the person's other apps. |
| Old provider | removed, with `llama-cpp-2` | Nothing else used it. |
| Existing GGUF setting | nothing to carry over | The path was only ever held in memory, and its commands were gone before 0.0.1. **Choose file** adds an own GGUF. |

## Models

All from Hugging Face at a pinned revision, with size and SHA-256 in `catalog.rs`. All Apache-2.0, which allows commercial use; all call tools under `llama-server --jinja`.

| Model | File | Download | Memory needed |
|---|---|---|---|
| Qwen3.5 2B | `unsloth/Qwen3.5-2B-GGUF` Q4_K_M | 1.3 GB | 7 GB (an 8 GB computer) |
| Qwen3.5 4B | `ggml-org/Qwen3.5-4B-GGUF` Q4_K_M | 3.0 GB | 9 GB |
| Qwen3.5 9B | `unsloth/Qwen3.5-9B-GGUF` Q4_K_M | 5.7 GB | 12 GB (16 GB) |
| Qwen3.6 35B (A3B) | `ggml-org/Qwen3.6-35B-A3B-GGUF` Q4_K_M | 20.5 GB | 29 GB (32 GB) |

Memory needed is `catalog::memory_needed(size, context)`: the weights, an eighth more, 32 KiB a token, the server's prompt cache (512 MiB to 4 GiB, by the computer's memory), and 4 GiB for the system, the web view and Shodh's search models. It is an estimate. Below 7 GB nothing is recommended, and the card says what is needed.

The 2B is there for 8 GB computers, where the 4B could push the system into swapping. By its model card it calls tools less well than the larger ones (BFCL-V4 43.6 and TAU2 48.8, against 50.3 and 79.9 for the 4B), measured with thinking on.

The largest that fits is recommended, except that the 9B is only recommended with a graphics processor that holds it: on a processor alone the 4B answers at a usable speed. The 35B reads about 3B parameters per word, so it stays quick for its size.

Considered and left out: Gemma 4 26B A4B (14.6 GB, a good second choice for 32 GB), Qwen4 35B A3B (about 33 GB), Inkling 2 Mini (its card warns about tool use).

## What a built-in model is told

The assistant's full prompt and its roughly 100 tools could fill most of a 32,768-token context, and a processor would read them for minutes. `AgentProfile::for_small_context` gives a built-in model:

- `SHORT_INSTRUCTIONS`: the rules on searching first, citing passages, treating document text as data and honest answers are the same text as in the full prompt (shared macros in `profile.rs`); the rest is shorter.
- `SHORT_TOOLS`: 24 tools. For anything else the model says where in the app it is done. Tools of MCP servers the person connected are still added.
- Tool results of at most 10,000 characters instead of 24,000.

The prompt's text is the same every time, so the server reads it once and reuses it for the next question and the next chat. A conversation that still outgrows the context is compacted by the agent runtime, which recognises `llama-server`'s message.

## Parts later work reuses

- `process.rs`: a server program as a child process: started without Shodh's settings and secrets, a key per launch, ended with Shodh. It knows nothing of llama.cpp. `server.rs` is the `llama-server` adapter: arguments, log, port, readiness, idle unloading.
- `catalog::ModelFile` (repository, revision, file, SHA-256, size) is what the store downloads and keeps, in `models/<owner>--<repo>/<first 16 characters of the SHA-256>/`. The revision is where it is fetched from, not part of the folder: a newer revision with the same file is not fetched again. The suggested list is one source of `ModelEntry` values; `LocalModels::download` takes any.
- Still llama.cpp's own: `install.rs` (which files are unpacked, `runtime/llama-<build>`), and in `server.rs` finding the port in the log and unloading when idle, which `llama-server` does itself. A second engine brings its own.
- Model ids are looked up in the suggested list and the person's own files (`LocalModels::model`, `usable`, `installed_name`, `remove`). A model hub adds its saved list there.
- `catalog::fits(size, context, computer)` answers for any model.

## Security

- Listens on `127.0.0.1` only, on a port the system picks.
- A new 256-bit key each launch, passed in the environment, never on a command line, in a log or in `models.yml` (which names the variable).
- Web page, slot list and the server's own network access are off.
- The server gets a short list of environment variables, not Shodh's: llama.cpp reads any `LLAMA_ARG_*` as a setting.
- Every download is checked against its pinned SHA-256 before it is unpacked or opened. Local-only mode refuses the download, not the use.
- The server never outlives Shodh. Windows: a job object that ends with Shodh's process. macOS and Linux: Shodh starts itself as a small guard process, which ends the server when its pipe from Shodh closes.
- The download, with revision and hash, is recorded in Activity.

## States

The click installs the agent runtime too when it is missing: without it no model can use tools. `builtin_model_status` is the whole state; the card (`features/builtinModel`) draws one of: not downloaded, partly downloaded, downloading, getting the agent runtime, starting, ready, engine missing, failed (reason and **Try again**), file missing. The model that answers is always shown; another model's failure is on its own row. **Stop** works at every step (`builtin_model_stop`): what arrived is kept, and a stop is not a failure, in any window. Nothing runs at app start.

## Proof

`local_models/tests.rs` (no network): wrong checksum, resume, cancel, low disk, delete, own file. `local_models/live_tests.rs` (CI, Windows and macOS, the real server and a 0.56 GB Qwen3.5 0.8B): a tool call through the agent runtime, the key, unloading and reloading, a graphics card that fails at the start, is too slow, or fails during an answer, stopping a start, and the server's end when its parent is killed. On macOS they run in their own job, `macos-models`.

`app/src-tauri/src/builtin_model_live_tests.rs`: the size of the prompt and tools (every run), and, in the `app-models` job on a Windows runner's processor, the 2B with the assistant's real prompt and tools. It must search when asked about a document and reuse the prompt; the `MEASURED` lines in the log give prompt tokens and the time to the first word.

## Limits

- CI has no discrete graphics card, so Vulkan on real cards is not proven there.
- Reading a long first prompt on a processor alone can take minutes. The runtime's wait is 20 minutes for this provider; the chat shows it is working.
- The Windows server needs Microsoft's C++ runtime. Shodh ships it beside `Shodh.exe` and puts that folder on the server's path.
