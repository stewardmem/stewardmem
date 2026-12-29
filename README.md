# StewardMem

Self-hosted AI agent memory. It runs on your own machine, shows where every answer came from, refuses to guess, and deletes for real.

One open-source Rust binary. One SQLite file. No cloud, no account, no subscription.

Website: **[stewardmem.com](https://stewardmem.com/)** · Documentation: [stewardmem.github.io/stewardmem](https://stewardmem.github.io/stewardmem/) · Mac app beta: [TestFlight](https://testflight.apple.com/join/m3JyRhbH)

<p align="center">
  <a href="#"><img alt="Version 1.29.58" src="https://img.shields.io/badge/version-1.29.58-blue.svg"></a>
  <a href="#proof-not-promises"><img alt="5039 tests passed" src="https://img.shields.io/badge/tests-5039%20passed-brightgreen.svg"></a>
  <a href="openapi.yaml"><img alt="OpenAPI 1.29.58" src="https://img.shields.io/badge/OpenAPI-1.29.58-6b4bff.svg"></a>
  <a href="sbom/brain-server-1.29.58.cdx.json"><img alt="CycloneDX 1.5 SBOM" src="https://img.shields.io/badge/SBOM-CycloneDX%201.5-013243.svg"></a>
</p>

*The test count comes from the build, never from a hand (`scripts/badges.sh --verify-count`; not selfcheck-verified, the cheap check cannot count tests, the CI badge-drift gate does that on every release tag).*

## What you get

- **Memory that stays yours.** Everything sits on your machine in one SQLite file. Copy it, back it up, or delete it. It never leaves.
- **Answers with receipts.** Every answer shows which memory it used, with the exact quote. You can check it yourself.
- **No guessing.** If the memory is not there, it says so. It does not invent facts.
- **Chats you can check.** Every question and answer leaves a fingerprint in the log. One check tells you if a saved chat was changed later.
- **Deleting works.** Remove a memory and it is gone, with a record of the removal that cannot be quietly changed.
- **You hold the pen.** New memories can wait for your yes before they count. You decide what the AI keeps.

## Quick start

**On a Mac (easiest):** download [StewardMem.dmg](https://github.com/stewardmem/stewardmem/releases/latest/download/StewardMem.dmg), then run StewardMem. The [TestFlight beta](https://testflight.apple.com/join/m3JyRhbH) is the other route.

**From source (macOS or Linux):** first install the tools the build needs.

- **Build tools.** On a Mac, `xcode-select --install`. On Linux, git and a C compiler (for example `sudo apt install git build-essential`).
- **Rust 1.98 or newer**, through rustup. Open a new terminal afterwards so `cargo` is found:

  ```sh
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
  ```

- **Node 24, 25 or 26** from [nodejs.org](https://nodejs.org/), then pnpm 12:

  ```sh
  npm install -g pnpm@12
  ```

Build and start it:

```sh
git clone https://github.com/stewardmem/stewardmem.git
cd stewardmem
cargo build --release --features bench --bin brain-server --bin brain --bin mcp
cd shell
pnpm install
pnpm build
cd ..
./target/release/brain-server
```

Then open `http://127.0.0.1:8765/app/` in your browser. Start the server from the `stewardmem` folder: it serves the web app from `shell/build`, relative to the folder it starts in. To start it from anywhere else, set `BRAIN_CLIENT_DIST` to the full path of `shell/build`. If the page says "client bundle not installed", the web app is not built or the server cannot find it.

The server listens on `127.0.0.1:8765`, reachable only from your machine. With no token set, it asks for no login. To require one, put a token in a file only you can read and point `AUTH_TOKEN_FILE` at it; [Deployment](docs/deployment.md) shows how. To reach it from another device, see [Remote access over Tailscale](docs/deployment.md#remote-access-over-tailscale). To run it as a service on a Mac, run `scripts/install-service.sh` after the steps above; [Deployment](docs/deployment.md#service-install-macos) says what it installs.

**Connect your tools:** the `mcp` binary is an MCP server, so Claude Desktop, Cursor, Windsurf and other MCP clients can use the memory directly. Anything else can talk to the REST API.

## The pieces

| Piece | What it is |
|---|---|
| `brain-server` | The memory server. REST API with streaming chat, on your machine. |
| `brain` | The command line tool. Ask, add, verify, back up. |
| `mcp` | The MCP server for AI clients. |
| StewardMem.app | The macOS desktop app and the web seat at `/app` (one SvelteKit + Tauri shell): chat first, then memory, review, audit, governance, journey, and decisions. See [the shell guide](docs/shell.md). |
| OpenClaw plugin | Memory for OpenClaw agents, checked before every prompt. |
| Hermes provider | Memory for Hermes Agent, through its native memory-provider slot. See [integrations/hermes](integrations/hermes/README.md). |

Finding things works three ways at once: by meaning, by keyword, and by the links between memories. The best hits become the answer's evidence. Recall costs zero tokens and needs no outside service.

## How it fits together

```mermaid
flowchart LR
    YOU["You, or your AI tool<br/>app · brain CLI · MCP · REST"] --> GATE["Login and permission check"]
    GATE --> ROUTE{"Chat: what is this message?<br/>(a fixed rule, no AI)"}
    GATE --> MEM
    ROUTE -->|"a question (default)"| MEM["Memory search<br/>meaning + keyword + links"]
    MEM --> DB[("One SQLite file")]
    ROUTE -->|"change a registered project"| RUN["Coding run<br/>in a separate copy of the project"]
    RUN --> PROP["Proposed change<br/>waits for your yes"]
    PROP -->|"you approve"| FILES["Your project files"]
    GATE --> CASE["Workflow case<br/>(operator only)"]
    CASE --> PROP2["Proposed knowledge<br/>waits for review"]
    DB --- LOG["Tamper-evident audit log"]
```

Memory search never calls an AI model. A few jobs can, and each uses a model the operator sets up: writing the chat's answer (an on-device model by default), a coding run, and a workflow case. A coding run works in a separate copy of the project. Nothing it changes reaches your files until you approve the exact change you were shown. Every write, by a person or an AI, lands in the audit log. [The architecture page](docs/architecture.md) and [the agent loops page](docs/agentloop.md) have the full detail.

## Who it is for

Anyone who must prove what their AI did. Schools and universities. Offices that handle other people's data. Regulated work. When someone asks "what did the AI store, and where did that answer come from", this server answers with evidence.

## Proof, not promises

- The test count in the badge above is real, counted by the build.
- Every write lands in a keyed hash chain (HMAC-SHA256), a trail that cannot be quietly rewritten. `GET /ump/audit/verify` (also the `ump.audit.verify` MCP tool) checks the whole chain, and `brain anchor --verify` re-checks a recorded state fingerprint off-host.
- The SBOM and the OpenAPI spec in the badges are version-matched to the release by CI.
- UMP 1.0 L3 conformance is checked by a CI gate (ci.yml), not self-attested.

## Learn more

- [Full documentation](https://stewardmem.github.io/stewardmem/) for when you want the depth
- [Security policy](SECURITY.md) and [support options](SUPPORT.md)
- [Compliance notes](COMPLIANCE.md): GDPR, the EU AI Act, and the Philippine DepEd AI guidelines
- [Benchmarks](BENCHMARKS.md)

## License

Apache 2.0. See [LICENSE](LICENSE).
