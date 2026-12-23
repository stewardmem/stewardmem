# Quickstart

Get StewardMem running on your machine and make your first recall in minutes.
It builds from source; there are no external services.

> **Source:** the repo is
> [github.com/stewardmem/stewardmem](https://github.com/stewardmem/stewardmem) —
> clone it below, or browse the
> [releases](https://github.com/stewardmem/stewardmem/releases). The full
> install runbooks are [Deployment](./deployment.md) (bare metal + launchd) and
> [Docker](./docker.md). This page is the 5-minute run.

---

## Prerequisites

macOS or Linux, and these tools:

- **Build tools.** On a Mac, `xcode-select --install`. On Linux, git and a C
  compiler (for example `sudo apt install git build-essential`).
- **Rust 1.98 or newer**, through rustup. Open a new terminal afterwards so
  `cargo` is found:

  ```bash
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
  ```

- **Node 24, 25 or 26** from [nodejs.org](https://nodejs.org/), then pnpm 12:

  ```bash
  npm install -g pnpm@12
  ```
- **jq**, for the approval example in step 4.

---

## 0. Get the code

```bash
git clone https://github.com/stewardmem/stewardmem.git
cd stewardmem
```

---

## 1. Build

```bash
# Build the server and the operator CLIs
cargo build --release --features bench

# Optionally include the GitHub connector binary
cargo build --release --features bench,connector-github
```

Then build the web app. The server serves it at `/app`:

```bash
cd shell
pnpm install
pnpm build
cd ..
```

The release profile uses `opt-level = 2` (speed), `lto = "fat"`,
`codegen-units = 1`, `strip = true`, and `panic = "abort"`.

---

## 2. Run

```bash
./target/release/brain-server
```

The server binds to `127.0.0.1:8765` by default and creates a SQLite database at
the configured path (default `~/.openclaw/workspace/brain.db`, or
`BRAIN_DB_PATH`).

Open `http://127.0.0.1:8765/app/` for the web app. Start the server from the
`stewardmem` folder: it serves the web app from `shell/build`, relative to the
folder it starts in. To start it from anywhere else, set `BRAIN_CLIENT_DIST` to
the full path of `shell/build`. If the page says "client bundle not installed",
the web app is not built or the server cannot find it.

To use it from another device, keep the server on `127.0.0.1` and use
Tailscale Serve or an SSH tunnel. Read
[Remote access over Tailscale](./deployment.md#remote-access-over-tailscale)
first: with no token set, anyone who can reach it can read and delete the memory.

```bash
# Liveness + stats
curl http://localhost:8765/health
curl http://localhost:8765/stats
```

> Loopback is the supported direct bind. `BIND_PUBLIC=1` temporarily enables
> public HTTP through 2027-04-11 and emits deprecation signals; use a TLS
> reverse proxy for remote access.

---

## 3. Ingest

Ingest a markdown document. `[[relation::entity]]` links build the knowledge graph:

```bash
curl -X POST http://localhost:8765/ingest/markdown \
  -H 'Content-Type: application/json' \
  -d '{"title":"Bignay","content":"Bignay is [[alternative_to::blueberry]]. It has [[has_property::antioxidants]]."}'
```

For structured data, `POST /ingest` accepts explicit entities and relations.

---

## 4. Review — the human-in-the-loop gate

Write-back from **agents and auto-capture** is human-gated: those surfaces file
a proposal, and a candidate is **scored, not stored** — it becomes memory only
when a human approves it. (Honest scope: the *compiled* default of
`BRAIN_WRITE_POSTURE` is `open` — direct operator/API writes to the six write
endpoints insert immediately, screened but not gated; `review` is what
`install-service.sh` provisions for new installs and what this quickstart's
proposal example exercises.) A proposal:

```bash
# Propose a fragment (scored; creates NO knowledge row)
curl -X POST http://localhost:8765/ingest/proposal \
  -H 'Content-Type: application/json' \
  -d '{"content":"Bignay is an antioxidant-rich alternative to blueberry."}'

# List the pending queue (each row carries its content_digest)
curl http://localhost:8765/proposals?status=pending

# The human decides — approve into memory, carrying the displayed content_digest
# (since v1.27.12 the server refuses an approval without it: 400 digest_required)
D=$(curl -s 'http://localhost:8765/proposals?status=pending' | jq -r '.[0].content_digest')
curl -X POST "http://localhost:8765/proposals/1/approve?digest=$D"   # optionally add &supersedes=<chunk_id>

# …or reject, audited, never deleted (note: the server records the rejection,
# not a free-text reason — any ?reason= is accepted but not persisted)
curl -X POST http://localhost:8765/proposals/1/reject
```

The shell at `/app` (and the StewardMem desktop app) is chat-first; the **Review**
surface at `/app/review` (`/review` in the desktop app) is where new memories wait for your yes. It shows scoring labels, the
screen's verdict, the provenance stamps, and a digest-bound Approve. See
[**Human in the loop**](./human-in-the-loop.md) for how to evaluate a proposal well —
not just clear the queue — and [**The shell**](./shell.md) for the full GUI tour.

---

## 5. Recall

Structured recall returns ranked evidence with provenance:

```bash
curl -X POST http://localhost:8765/recall \
  -H 'Content-Type: application/json' \
  -d '{"query":"blueberry alternative","provenance":true}'
```

Explore the knowledge graph:

```bash
curl http://localhost:8765/graph/entity/bignay
curl 'http://localhost:8765/graph/traverse?start=bignay&max_depth=2'
```

---

## 6. Use the CLI

The `brain` binary gives you the same surface from a terminal:

```bash
./target/release/brain status          # health + stats
./target/release/brain query "blueberry alternative" --k 3
./target/release/brain explain "blueberry alternative"
./target/release/brain ingest-dir ./vault
```

---

## 7. Run as a service (macOS)

For a persistent install managed by launchd, there is an install script:

```bash
scripts/install-service.sh
```

Run `(cd shell && pnpm install)` once first; the build above already did. On a
fresh clone it installs the server, the command line tools and the web app as a
service, and skips the desktop app. A first install downloads about 2 GB of
models. The new service sets no login token, and it has no on-device chat
writer, which comes with the desktop app build. See
[Deployment](./deployment.md#service-install-macos).

---

## Next steps

1. Configure authentication and other tunables in [Deployment](./deployment.md).
2. Run it in production on [Docker](./docker.md) or a reverse-proxy SSO ([proxy-sso](./proxy-sso.md)).
3. Understand the retrieval pipeline in [Architecture](./architecture.md).
4. Review the security posture in [Security](./security.md).
5. Learn the write-back review job in [Human in the loop](./human-in-the-loop.md).

All of it lives in the [brain-server repository](https://github.com/stewardmem/stewardmem) —
star it, watch for [releases](https://github.com/stewardmem/stewardmem/releases),
or open an issue for anything that surprises you.
