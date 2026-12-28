# Quench

[English](README.md) · [简体中文](README.zh-CN.md) | [Download](https://github.com/clockclock1/Quench/releases/latest) · [Benchmarks](docs/BENCHMARKS.md) · [Changelog](CHANGELOG.md) · [Operations guide](docs/AGENT_OPERATIONS.md)

Quench is a native Rust coding agent with a desktop workbench (`quench-ui`) and a terminal client (`quench`). Open a repository, choose a model, and ask it to trace a bug. You can inspect the files it read, review its proposed edit, approve the test command, and see the result in the same conversation. Use an isolated Git worktree when you want to review a task before bringing its changes back to your branch.

**New in v0.21.2:** Fixed bottom-scroll twitch, official release-notes fallback parsing when GitHub API is rate-limited, and accurate per-user (zero-UAC silent) vs per-machine update prompts. [Release notes](CHANGELOG.md#0212---2026-12-25)

[Get started](#get-started) · [Workbench](#working-in-a-session) · [Tools and permissions](#tools-and-permissions) · [Architecture and credits](#architecture-and-credits) · [Build and test](#build-and-test)

## Get started

1. Get the package for your OS and CPU from [GitHub Releases](https://github.com/clockclock1/Quench/releases). Compare its SHA-256 with `SHA256SUMS.txt` from the same release.

   | Platform | CPU | Installer / portable archive |
   |---|---|---|
   | Windows | x86_64, ARM64 | Setup `.exe`, `.msi`, or `.zip` |
   | Linux | x86_64, ARM64 | `.deb`, `.rpm`, or `.tar.gz` |
   | macOS | Apple Silicon (ARM64) | `.dmg` or `.tar.gz` |

   Windows/Linux and macOS are built separately. Use the assets actually listed on the release; there is no Intel Mac target in the [packaging matrix](packaging/prepare_release_assets.py).
2. Launch **Quench** (or extract the archive and run `quench-ui`). Open a project folder. **Settings → Providers** is where you enter your endpoint and model, add a key if required, and test the connection. Quench does not supply model weights, a provider account, or API credit.
3. Choose **Ask** for your first session. Try: *“Find the code that handles this error. Explain it and propose a minimal fix.”* Switch to **Plan** if you want inspection without file edits or shell execution. Plan answers remain in the conversation rather than automatically creating a Markdown artifact; existing files are untouched. A workspace need not be a Git repository; creating worktrees and merging them back do require Git.

**Updating Quench.** If you installed v0.17.0 or later with the official Windows Setup `.exe`, choose **Download, update & restart** in Settings when a newer version is available. Keep working during download and verification. Finish running tasks and terminals, and send or clear drafts and queued messages before the automatic restart. Portable, MSI, macOS and Linux users install the verified package manually.

**Prefer the terminal?** Set `QUENCH_API_BASE`, `QUENCH_MODEL` and, when the service requires it, `QUENCH_API_KEY` in your shell. Then run `quench --workspace .`. The default route is OpenAI Chat Completions at `https://api.openai.com/v1`; an OpenAI-compatible hosted or local endpoint can use its own base URL and model ID. Do not put credentials in a project file or shell example you plan to share. `quench --guide` prints the operations manual without calling a model.

## Working in a session

**Open a tool or web page.** Click the fixed panel toggle on the right of the title bar, then **+**. Choose **Terminal** to open a shell, **File manager** to browse, or **Browser** to create a page. A page has its own address and navigation history; there is no second browser tab bar. Drag a tab to reorder it, close it with **×**, or use **⌄** to reach a hidden tab or create another page. **Expand panel** uses the chat area without maximizing the window; **Restore panel** returns to the split. The embedded webview is Windows-specific.

| When you want to… | What Quench does |
|---|---|
| Change permissions or models mid-run | Use the controls below the message. Permissions apply at the next tool authorization decision; a pending approval still needs your answer. Provider, model and reasoning effort change only on the next new turn, not during the current response or its tool calls. |
| Send images or reference files | Paste a screenshot straight from the clipboard, or drop/select image files from any explicitly chosen location. Valid large images are normalized locally and, if necessary, downscaled or compressed to the send limits (6 per message, 5 MiB and 16,777,216 pixels per image). Small PNG, JPEG and WebP keep their bytes; BMP and still GIF prefer PNG, opaque images can fall back to JPEG when needed. Animated GIFs and invalid or excessively large sources are rejected. Ordinary file references must stay inside the workspace and are sent as relative paths, not file contents. |
| Dictate instead of typing | Enable the microphone in **Settings → Voice**; click the microphone to record, stop to transcribe, or cancel. Speech is inserted into the original session draft, not sent automatically. Choose a remote OpenAI-compatible speech endpoint with its own transcription model or a local Whisper model. Windows x64 CPU offers one-click managed deployment and confirmed removal. |
| Add a detail while the agent works | **Ctrl+Enter** (**Cmd+Enter** on macOS) sends a supplement directly to the active turn. **Send now** on a queued message uses the same path. The current request/tool is not cancelled; the next model request receives the instruction. A supplement that cannot be applied is kept for review. **Shift+Enter** inserts a newline. |
| See what actually finished | **Task checklist** is the model's ordered plan for this session, not an estimate based on its final prose. A completed tool or child does not check off the parent task. Cancelled items are excluded from the denominator. **Agents** in the work panel instead shows real queued, running, blocked and settled jobs; select one to inspect its role, effective model, recorded activity and report. Incomplete history after restart is unconfirmed, not live. [Details](docs/DELEGATED_WORK_AND_COMPUTER.md) |
| Switch projects without losing your place | Sessions can run in the background. The sidebar marks running sessions and unread completions; opening a completed session clears the mark. Idle sessions reserve no icon space. The two sidebars remember their open/closed state per session. Scroll up to read; return to the bottom or press the down arrow to follow new output. |
| Understand context use | The context inspector stays within the conversation column. It separates the provider's reported input (when available) from **estimates** for system text, conversation, tool definitions, tool calls/results and reasoning; images are counted separately. The last recorded request survives a session switch or reopen. This is not the session's cumulative billed usage. |
| Recover a broken stream | The default model **inactivity** timeout is five minutes, not a wall-clock limit on the turn. Set seconds or choose no timeout in **Settings → Behavior**. A retryable interruption may schedule up to **10 retries of the current model step** (11 attempts including the original); earlier executed tools are not replayed. After partial output, only a matching text *and* reasoning prefix can extend it. Divergent output is discarded. If recovery stops, **Continue from here** keeps the conversation and tool results; **Rerun entire turn** restarts the original instruction and may repeat actions. Permanent failures such as invalid credentials are not retried. |
| Review changes before landing them | Open the worktree diff, then choose a squash or merge commit into a clean base checkout. Review conflicts rather than silently overwriting the base. An ordinary branch starts with an empty task checklist; retry/edit restores the checklist from before the replaced turn. |

## Tools and permissions

**Ask** requests approval for edits and commands. **Accept edits** permits file changes but still prompts for commands. **Auto** can approve both; it does **not** override an explicit tool denial or grant blanket network or desktop access. Change the default for **new** desktop sessions in **Settings → Behavior**. Existing sessions keep their own selection. Approving a shell command runs a real process with your OS account's permissions; a workspace path check or a Git worktree is not a container for untrusted code.

- **Workspace:** `read_file`, `glob` and `grep_search` locate and read code. `edit_file` and `write_file` prepare diffs and check the file against the approved version before writing. `run_command` executes a shell command and streams its output. Up to four eligible independent reads in a tool batch may overlap; approvals and changes remain ordered.
- **Delegation:** Quench orchestrates built-in and custom roles in its own runtime, not a hosted vendor agent service. In Settings, set 1–32 active child slots per root conversation and depth 0–4 (defaults 8 and 2; depth 0 disables delegation). Idle resident workers occupy slots until released; children may select a model and supported reasoning tier on the existing provider. Inspect states, models and approximate output token rates in **Agents**. Live jobs and saved reports belong to the originating session, and incomplete historical jobs are not live workers. [Delegated work](docs/DELEGATED_WORK_AND_COMPUTER.md)
- **Web:** `web_search` and `web_fetch` are native Rust tools. Keyless search uses DuckDuckGo, Wiby's classic-web index and six specialist indexes (Wikipedia, Crossref, GitHub public repositories, Hacker News, crates.io and Stack Overflow). Up to three distinct unmetered queries can start together; each has its own sequential fallback chain. Results show actual source, relevance and partial/failed coverage, not proof of absence. Selecting SearXNG (your instance), Brave Search or Tavily uses **only that backend**; Brave and Tavily require your own keys. Search follows its configured route without forwarding model credentials. Auto permits only scoped, request-related network reads without a separate prompt. The public reader does not execute page scripts; verifiable HTTP/HTTPS CONNECT or SOCKS5 routes pin a validated public numeric address while TLS verifies the original hostname. Unverifiable routes such as PAC/WPAD and SOCKS5h are refused, not bypassed. Browser fallback requires its own authorization. [Sources, proxy behavior and limits](docs/NATIVE_WEB_SEARCH.md)
- **Settings → Skills:** Browse **Global skills** or **Project skills**; in the project view select the current workspace or an agent. Each scope separates Quench-managed and Public & compatible skills. Project skills are shared only in that workspace; agent skills follow one role across projects. Search, inspect, create, edit, disable or delete Quench-managed skills. Externally discovered source files are read-only and can be toggled without rewriting them.
- **Settings → MCP:** Search for a server, open its details, or add a stdio or Streamable HTTP connection. Connections can be edited, enabled, disabled, removed or tested on demand. Disabling or removing a server blocks new calls from open sessions. Use **Start new session** to pick up newly enabled or edited tools. Saved HTTP header and environment-variable values are not shown; leave the credential field blank to keep them when editing the same connection. [MCP sign-in](docs/MCP_OAUTH.md)
- **External tools:** Supported MCP OAuth grants stay in memory for the current app run. Remote workspace operations use a configured host and the system `ssh` client. Desktop control needs an external driver, explicit opt-in and OS permissions. Driver discovery never captures a screen or grants input access. Native browser/desktop tools are preferred when available and authorized; compatible vision models may receive real screenshot pixels as tool-result data, while others receive paths or structured inspection results. [Desktop driver](docs/DELEGATED_WORK_AND_COMPUTER.md)

## Architecture and credits

`quench-ui → TokioAgentBridge → AgentRuntime → provider / tools`. The CLI and evaluation harness call the GUI-free core directly. The runtime streams typed events back to the caller; a session's JSONL journal and metadata index restore its transcript, tool results and recorded progress.

| Workspace crate | What lives there |
|---|---|
| [quench-ui](crates/quench-ui) | Native desktop UI, virtualized transcript, approvals, settings and the multi-session bridge. The UI calls the core rather than importing the tool crate. |
| [quench-core](crates/quench-core) | Agent loop, delegation, sessions, compaction, credentials/configuration and four [model protocol adapters](crates/quench-core/src/llm): OpenAI Chat Completions, OpenAI Responses, Anthropic Messages and Gemini. Model capabilities depend on the actual endpoint and model ID. |
| [quench-tools](crates/quench-tools) | Workspace path handling, tool registry, file/command tools, Git worktrees, native web clients and optional integrations. |
| [quench-cli](crates/quench-cli) | Terminal prompts, streamed output, approvals and cancellation. |
| [quench-eval](crates/quench-eval) | Isolated repository tasks, test execution and JSON/Markdown scorecards. |

**What comes from other projects?** These relationships are different: compiling a library, shipping data, invoking an external program and borrowing a design do not imply the same dependency.

| Relationship | Technology or project | How Quench uses it |
|---|---|---|
| Compiled desktop stack | [GPUI Kit](https://docs.rs/gpui-kit/0.11.0/gpui_kit/), GPUI, gpui-component, [Lucide](https://lucide.dev/) | GPUI draws the workbench; GPUI Kit supplies the components and icon assets. Lucide glyphs are wrapped by [typed icon helpers](crates/quench-ui/src/icons.rs). The desktop shell is not Electron or Tauri. |
| Embedded browser | [Wry](https://github.com/tauri-apps/wry) + Microsoft WebView2 | The [Windows browser pane](crates/quench-ui/src/browser_host.rs) hosts a native child webview. This is not the chat renderer, web search backend or an assertion of embedded-browser parity on Linux/macOS. |
| Compiled runtime and data libraries | [Tokio](https://tokio.rs/), reqwest with rustls, Serde/serde_json, `ignore`, `similar`, html5ever | Async tasks and cancellation; HTTP and streamed provider responses; JSON settings/journals; ignore-aware search, diff generation and HTML parsing. See the [manifest](Cargo.toml) and [lockfile](Cargo.lock) for versions and transitive dependencies. |
| Ported algorithm | [billion-context](https://github.com/ranxianglei/billion-context) and [acp-kernel](https://github.com/ranxianglei/acp-kernel) | Quench uses billion-context's ACP kernel through a [Rust port](crates/quench-core/src/acp) for hierarchical compression, decompression and search over archived context. No separate kernel process is required. [Upstream license and attribution terms](https://github.com/ranxianglei/billion-context/blob/master/LICENSE). |
| Bundled reference data | [models.dev](https://github.com/anomalyco/models.dev) | Selected model limits/capabilities from a snapshot distributed with PI-Desktop, used for offline defaults. No model weights, provider keys or pricing are included. [Provenance and lookup rules](docs/MODEL_CATALOG.md) · [MIT notice](crates/quench-core/src/model_catalog/LICENSE.models.dev.txt) |
| Optional executable | [Cua Driver](https://github.com/trycua/cua) | Quench implements the Rust client that calls `cua-driver` with JSON. The upstream driver is a separate Rust program, **not bundled or installed automatically**. Detection alone does not verify protocol or OS support. |
| Design references, not runtime dependencies | [PI-Desktop](https://github.com/vastsa/PI-Desktop), [Dawn UI](https://github.com/csuyincs-creator/dawnui), [dsh-free-search](https://github.com/DDDMUC/dsh-free-search) | PI-Desktop informed the work-panel tab strip, session checklist and delegated-run inspector. Dawn UI informed the settings controls. The desktop implementation is native Rust/GPUI. dsh-free-search informed the native search feature, not its source adapters or wrappers. |

## Build and test

Use current stable Rust for the headless crates and **nightly for the GPUI desktop**, as in [CI](.github/workflows/ci.yml). The workspace uses Rust 2024. Linux desktop builds also need the native X11/Wayland, graphics, font, audio and compiler packages listed in that workflow.

```sh
git clone https://github.com/clockclock1/Quench.git
cd Quench
cargo test --locked -p quench-tools -p quench-core -p quench-cli -p quench-eval
rustup toolchain install nightly
cargo +nightly run --locked -p quench-ui
```

| Check | Command |
|---|---|
| Format | `cargo fmt --all -- --check` |
| Native UI interaction tests | `cargo +nightly test --locked -p quench-ui --features ui-test-support --lib` |
| List evaluation fixtures (no provider request) | `cargo run --locked -p quench-eval -- --list` |
| Run one evaluation (requires a configured provider) | `cargo run --locked -p quench-eval -- --filter 01_bugfix_range_merge --max-steps 20 --out evals/results/smoke` |

The [ten evaluation tasks](evals/tasks) cover bug fixes, cross-file refactors, new modules, failing tests and Windows line endings; see the [extended suite](evals/extended) and recorded [benchmark results](docs/BENCHMARKS.md). Offline tests use local fixtures; passing them does not certify every live provider, search engine or external driver. For an offline Cargo run, dependencies and the toolchain must already be cached. See [development conventions](AGENTS.md) and the [tag-triggered release workflow](.github/workflows/release.yml).

Quench is available under [Apache-2.0](LICENSE). Third-party projects and bundled data retain their own licenses; see [third-party notices](THIRD_PARTY_NOTICES.txt).
