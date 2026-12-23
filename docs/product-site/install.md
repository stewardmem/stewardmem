# Install

## The Mac app (beta)

The easiest way to run StewardMem on a Mac: install the app from
[TestFlight](https://testflight.apple.com/join/m3JyRhbH) (Apple's TestFlight
app required, macOS 13 or later). The app bundles the kernel, the model
bridge, and the on-device writer — no build, no service install. It is a
beta: install it beside, not instead of, anything you rely on.

## The self-hosted runtime

StewardMem is one self-hosted runtime (the server binary, plus the `brain`
CLI, `mcp`, and `bench` from the same workspace build). It runs on a
4 GB ARM device up to a beefy server — the same build, the
same data layout. (No power-draw figure is claimed — none measured.)

> **Operator step honesty:** installing the launchd service on macOS, signing
> freshly-copied binaries, and Docker volumes are manual steps. The
> authoritative runbook is [`docs/deployment.md`](../deployment.md) and
> [`docs/docker.md`](../docker.md); this page is the 60-second summary.

## Bare metal (macOS / Linux)

First install the tools:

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

Then build and start:

```sh
git clone https://github.com/stewardmem/stewardmem.git
cd stewardmem
# the server, the brain CLI, mcp and bench
cargo build --release --features bench \
  --bin brain-server --bin brain --bin mcp --bin bench
# the web app
cd shell && pnpm install && pnpm build && cd ..
# start it from this folder, so it finds shell/build
./target/release/brain-server
```

Open `http://127.0.0.1:8765/app/`. In a second terminal, from the same folder:

```sh
./target/release/brain doctor
./target/release/brain status
```

To run it as a launchd service on macOS, see
[Deployment](../deployment.md). `scripts/install-service.sh` also builds the
desktop app, which needs tools beyond the list above.

- Live DB: `~/.openclaw/workspace/brain.db` (override `BRAIN_DB_PATH`).
- Logs: `~/Library/Logs/brain-server.{log,err.log}`.
- Auth: bearer token from `AUTH_TOKEN_FILE` (default off if none resolves).

## Docker

```sh
docker build -t brain-server .
docker run -p 8765:8765 -v "$HOME/.openclaw/workspace:/data" brain-server
```

See [`docs/docker.md`](../docker.md) for the image, env surface, and volume
layout.

## Next

[Quickstart](./quickstart.md) — a 5-minute run through recall, a proposal, and
an audit verify.
