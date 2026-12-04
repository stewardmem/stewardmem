# FAQ

Frequently asked questions about **StewardMem** — the local-first governed decision and memory substrate for AI agents.

## General

**What is StewardMem?**
A local-first governed decision and memory substrate for AI agents. It gives an agent a second brain that lives on the operator's own device — private, offline-capable, deterministic, and free to run.

**Is it really free?**
Yes — **zero per-query cost**. Recall uses a *static, local embedding model* and a deterministic pipeline. There is no LLM or embedding API charged on every read and write. Token accounting: **0 decision tokens, 0 embedding tokens.** Memory operations never call an LLM. Model-shaped lanes are all opt-in and off unless configured: the operator-launched GDL provider lane (`BRAIN_GDL_PROVIDER_*`) for workflow runs, the document corrector (`BRAIN_DOC_CORRECTOR_*`), and the chat writer behind `POST /chat/turns` (which fails closed with `chat_bridge_unavailable` when no bridge binary is installed). The GDL lane is operator-launched, output human-gated, and local-endpoint-capable so nothing need egress.

**Where does my data live?**
On your device. There is no cloud and no telemetry to third parties. Outbound HTTP is opt-in and off unless configured (an Art 19 DSAR webhook and an optional system-alert webhook, plus opt-in connectors and the GDL provider lane — see [architecture.md](./architecture.md)'s egress list).

**What does it run on?**
Anything Rust compiles to. It's designed for 4 GB ARM edge devices (Jetson Nano, Raspberry Pi 5, a mini PC), but it runs on any macOS/Linux host. (No power-draw figure is claimed — none measured.)

## Usage

**How do I install it?**
Build from source with `cargo build --release --features bench`, run `./target/release/brain-server`, and hit `http://localhost:8765`. See the **[Quickstart](./quickstart.md)**.

**How do I add memory?**
Ingest markdown with `POST /ingest/markdown`, structured data with `POST /ingest`, or memories with `POST /ingest/memory`. `[[relation::entity]]` links build the knowledge graph.

**How do I recall?**
Call `POST /recall` with a `QueryDoc`, or use `brain query "..."`. See **[Retrieval & Recall](./retrieval-and-recall.md)**.

**Is there a GUI?**
Yes — one GUI: the **SvelteKit + Tauri shell** (`shell/`), which is what `/app` serves by default (the Dioxus client that shared the seat retired 2026-11-13). `mobile` is a compile-smoke target only; no store submission has shipped.

**Does it work with OpenClaw?**
Yes — StewardMem is the memory backend for OpenClaw via a `kind: "memory"` plugin. See the **[OpenClaw Integration](./openclaw-integration.md)** page.

## Capability

**Does it use an LLM?**
Not in the retrieval hot path. Retrieval, graph building, classification, and span verification are all **deterministic** — static embeddings via `model2vec`, zero retrieval tokens. Honest scope: the governed workflow (GDL) has an opt-in model-driven provider lane (`BRAIN_GDL_PROVIDER_*`) whose every call is token-metered on `/metrics`; the chat spine (`POST /chat/turns`) adds an optional model writer over grounded recall, and its cite-or-abstain verdict is computed by the kernel, not the model; a deployment that configures none of them runs the deterministic posture only.

**Can it say "I don't know"?**
Yes. **Calibrated abstention**: when retrieval quality is too low, `/recall` returns `{decision: "low_confidence", hits: []}` instead of top-1 garbage.

**Can it forget?**
Yes, deliberately and auditably. `POST /purge` deletes by id/owner with a tombstone + audit row; the **DSAR workflow** locates, exports, purges, and issues a chain-verifiable deletion certificate. Nothing is deleted autonomously.

**Can I see why a result was returned?**
Yes. Every result carries provenance, and passing `"trace": true` in the `POST /recall` **body** (the only query param on `/recall` is `source`) records a replayable decision path. See **[Retrieval & Recall](./retrieval-and-recall.md)**.

## Security & compliance

**How is it secured?**
Loopback-safe by default; two auth modes (opaque bearer or JWT/JWS); a deny-by-default AuthZ layer; an append-only audit hash chain, HMAC-SHA256 under a per-database key on a fresh store (older unkeyed chains keep verifying until the offline `--re-audit` re-anchor). See **[Security](./security.md)**.

**Is it compliant?**
It maps to ISO/IEC 42001, NIST AI RMF, SOC 2, GDPR, CCPA/CPRA, and the Philippines DPA — as a **documented engineering posture**, not a certification. See **[Governance & Compliance](./compliance.md)**.

**Where do I report a vulnerability?**
Use the GitHub Security Advisories tab. Do **not** file public issues for security findings.

## Troubleshooting

**I get `exit 137` on first run (macOS).**
A `com.apple.provenance` xattr makes Gatekeeper SIGKILL freshly copied executables. Use `scripts/install-service.sh` — it strips the xattr. See **[Installation](./deployment.md)**.

**How do I provide remote access?**
Bind brain-server to `127.0.0.1` and put a TLS-terminating reverse proxy in front. The legacy `BIND_PUBLIC=1` public HTTP opt-in is deprecated through 2027-04-11; while it remains available, startup and `/ready` mark it deprecated. See **[Deployment](./deployment.md#public-bind-deprecation)**.

## Next steps

- **[Quickstart](./quickstart.md)** — get running.
- **[Glossary](./glossary.md)** — terminology.
- **[Contributing](./CONTRIBUTING.md)** — how to help.
