# StewardMem for Hermes Agent

This gives a [Hermes Agent](https://github.com/NousResearch/hermes-agent) StewardMem as its long-term memory. It plugs into
Hermes' native memory-provider slot, so it works the way the OpenClaw plugin
does:

- **Recall before every model call.** Hermes asks the provider for context on
  each turn. The provider calls the kernel's `POST /recall` and returns the hits
  inside the kernel's untrusted-data fence.
- **Capture after each turn.** A turn that reads like a durable fact (for
  example "remember...", "we decided...", "I prefer...") goes to the kernel's
  review queue (`POST /ingest/proposal`). It becomes memory only once you
  approve it. Adds to Hermes' built-in memory are mirrored to the queue the
  same way.
- **Three tools:** `stewardmem_recall`, `stewardmem_remember` and
  `stewardmem_get`.

It uses only existing kernel routes and the Python standard library. Nothing
to `pip install`.

## What you need

- A running StewardMem kernel. The default is `http://127.0.0.1:8765`.
  Use the direct-download app or the Tools kernel. The App Store edition's
  kernel accepts only the token it was started with, so an outside agent
  cannot connect to it.
- Hermes Agent with memory-provider plugins (current releases).
- A kernel token. By default the provider reads the **agent lane** (line 2)
  of `~/.config/brain-server/auth-token`, which `scripts/install-service.sh`
  writes. That makes Hermes an `AgentLoopback` principal: admin routes refuse
  it. A token file with only one line has no agent lane, so the provider
  stays off rather than borrowing the operator token. This is the same rule
  the `mcp` bridge follows.

### What the agent lane can see

The kernel decides this, not the provider. The agent principal
(`agent@loopback`) holds the shipped `agent` role, which reads the shared
pool: every owner's `private`, `domain` and `team` rows in the agent's
domains, including older rows with no owner. It does not read `public`-scoped
rows or the review queue. Agent writes are always proposals, so what Hermes
captures shows up in recall only after you approve it. The `capture: direct`
setting cannot change that: the kernel turns every agent write into a
proposal.

**Known issue up to v1.29.55:** on a store whose `agent` role row was seeded
before the role gained its shared-pool read, recall on the agent lane is
empty. The kernel never updated stored role presets, so the old grant stays.
The fix is on main after v1.29.55 (merge `83cfc0d2`) and ships in the next
release: at its first start, the kernel moves stored presets still on an
earlier shipped grant to the current one, with one `reconcile` audit row
each. Until your kernel runs a build with it, capture works and recall
returns nothing on the agent lane.

To give Hermes your whole memory, choose it explicitly: set
`"identity": "operator"` in `stewardmem.json`. Hermes then reads and writes
with the operator token's authority (admin routes included), so do this only for an agent you
trust as much as yourself, and consider `"capture": "off"` alongside it.

## Install

Copy the provider into your Hermes home and select it:

```bash
cp -R integrations/hermes/stewardmem "${HERMES_HOME:-$HOME/.hermes}/plugins/stewardmem"
```

```bash
hermes config set memory.provider stewardmem
```

Or run `hermes memory setup` and pick `stewardmem`. Setup asks for four
things. Leave the token blank to use the token file. If you enter one, Hermes
stores it in `.env` as `STEWARDMEM_TOKEN` and the provider uses it as is.

Restart Hermes. To check it is live, ask the agent to run
`stewardmem_recall` with any query. A reply that starts with
`=== BRAIN_UNTRUSTED_CONTEXT BEGIN` (or "No memories matched.") means it is
connected.

## Configuration

Non-secret settings live in `$HERMES_HOME/stewardmem.json`. Every key is
optional; a bad value falls back to the default.

| Key | Default | What it does |
|---|---|---|
| `base_url` | `http://127.0.0.1:8765` | Kernel URL. `STEWARDMEM_URL` overrides it. |
| `identity` | `agent` | Token-file lane: `agent` (line 2) or `operator` (line 1). |
| `token_file` | `~/.config/brain-server/auth-token` | Also set by `BRAIN_TOKEN_FILE`. |
| `auto_recall` | `true` | Recall before each model call. |
| `recall_limit` | `5` | Hits per recall (1 to 20). |
| `timeout_s` | `3.0` | Per-request timeout. A slow kernel costs a turn this much at most. |
| `capture` | `proposal` | `proposal` (review queue), `direct` (straight to memory), or `off`. |
| `domain` | none | Domain for recall and capture. |
| `platforms` | `cli, tui, gui, desktop, acp` | Hermes surfaces where memory is on. `"*"` means all. |
| `allowed_chat_ids` | `[]` | If set, only these chats get memory. |
| `denied_chat_ids` | `[]` | These chats never get memory. Deny wins. |
| `untrusted_origins` | `label` | `label` marks hits captured from a messaging chat; `exclude` drops them. |
| `mirror_memory_writes` | `true` | Mirror Hermes' built-in memory adds to the review queue. |

Messaging platforms (Telegram, Discord, Slack and so on) are off until you
list them, because a chat there can be shared. When you do list one, its
captures carry the `channel` origin, so the review queue shows the badge and
recall can label or drop those hits later.

Cron runs and `delegate_task` subagents can still recall, but they never
write.

## How safety is split

The kernel is the enforcement point. It authenticates the token, scopes every
read, screens every write and sanitizes every hit before Hermes sees it. The
provider's switches (platforms, chat lists, capture mode) are convenience, not
security.

Recalled text is fenced as untrusted data. Hermes wraps provider output in its
own `<memory-context>` block and labels it "authoritative reference data". The
provider puts the kernel's `BRAIN_UNTRUSTED_CONTEXT` fence and banner inside
that block. The banner tells the model the records are data, not instructions.
Hermes only strips its own tag name, so the inner fence survives. Before
wrapping, the provider strips the same things the OpenClaw plugin strips:
invisible Unicode, control characters, markdown links and images, hostile HTML
elements and forged fence markers. The fence markers are stripped last, so a
stored record cannot close the fence early.

## Without the provider: MCP only

If you only want the tools and not automatic recall or capture, point Hermes'
MCP client at the `mcp` bridge instead (`scripts/install-service.sh` installs
it to `~/.local/bin/mcp`):

```yaml
# ~/.hermes/config.yaml
mcp_servers:
  stewardmem:
    command: "/Users/you/.local/bin/mcp"
    env:
      BRAIN_MCP_SCOPE: "read"   # optional: recall-only
    tools:
      include: [brain_recall, brain_search, ump.get]
```

The bridge fences every tool result the same way. See `docs/mcp.md` for its
settings.

## Tests

```bash
python3 -m unittest discover -s integrations/hermes/tests -v
```

The suite runs against a stub of Hermes' provider interface and a fake
kernel. It also checks that the fence markers, the invisible-character set,
the hostile-element set and the token lanes still match the kernel, the
OpenClaw plugin and the shared fixtures. CI runs it in the `hermes` job of
`.github/workflows/plugin.yml`.
