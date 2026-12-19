# Docker Deployment (A1)

> Enterprise plan §33.2 Phase A1 / §33.3 item 2. `docker compose up` should
> put a pilot online in under five minutes — the first buyer conversation
> happens in a browser, not a terminal.

## Image facts

- Multi-arch: **linux/amd64 + linux/arm64** (matches the release workflow).
- The embedding model (`minishlab/potion-retrieval-32M`, ~124 MB) is **baked
  into the image at build time** (`HF_HOME=/opt/brain-model`), so the
  container boots **offline** — no HuggingFace call at first start. This is
  the enterprise/air-gapped posture; the pinned revision (`HF_COMMIT` build
  arg) makes the bake reproducible.
- Runtime: `debian:bookworm-slim`, non-root user `brain` (uid 1000),
  `read_only` rootfs + tmpfs, `cap_drop: ALL`, `no-new-privileges`.
- Healthcheck: `curl /health` (the endpoint is always auth-exempt by design).
- `BIND_PUBLIC=1` is deprecated through 2027-04-11. Docker examples retain
  the legacy public bind temporarily and will emit the startup warning and
  `/ready` marker; plan to terminate TLS at a host proxy and keep the server
  port private. Non-loopback binds without auth refuse to start.

## Build

```bash
docker build -t brain-server:local .
# change the pinned model revision if you ever need to:
docker build --build-arg HF_COMMIT=<revision> -t brain-server:local .
```

## Run (single container)

```bash
docker run -d --name brain-server \
  -p 127.0.0.1:8765:8765 \
  -v "$PWD/data:/data" \
  -e BIND_HOST=0.0.0.0 -e BIND_PUBLIC=1 \
  -e AUTH_TOKEN=<token> \
  brain-server:local
```

State lives under `/data` in the container:

| Path | Purpose |
|---|---|
| `/data/brain.db` | SQLite store (`BRAIN_DB_PATH`) |
| `/data/keys/` | JWT signing/verification PEMs (`BRAIN_JWT_KEY_DIR`) **and** the UMP operator Ed25519 key (`BRAIN_UMP_KEY_DIR`) — the image and compose point both key dirs at the same `/data/keys` volume |
| `/data/auth-token` | opaque bearer token file (0600) |

## Compose (recommended)

The server binds `0.0.0.0` inside the container and refuses to start on a
non-loopback bind with no auth, so the token file comes first. The image runs
as uid 1000, and the bind-mounted `./data` must be writable by it.

```bash
mkdir -p data
openssl rand -hex 32 > data/auth-token && chmod 600 data/auth-token
sudo chown -R 1000:1000 data              # skip when your uid is 1000
docker compose up -d                      # API-first pilot, host loopback only
docker compose --profile sso up -d        # + OAuth2-Proxy SSO edge
```

"Loopback only" is the host side. The port mapping is unconditional: under
the `sso` profile the server is still reachable from the host at
`127.0.0.1:8765`, beside the proxy on `127.0.0.1:4180`. Remove the `ports:`
mapping (or make it `expose: 8765`) when the proxy must be the only way in.

See `docker-compose.yml` for the full service definition and
[docs/proxy-sso.md](./proxy-sso.md) for the SSO profile.

## Web seat (optional)

The shell GUI is **not** built into the image. To serve the UI from the
container, build it (`cd shell && pnpm build` — the `/app` base, the seat
posture) and mount it:

```yaml
    volumes:
      - ./shell/build:/srv/shell/build:ro
    environment:
      BRAIN_CLIENT_DIST: /srv/shell/build
```

## Backup / restore

The `brain` CLI is in the image:

```bash
docker exec brain-server brain backup /data/backup-$(date +%F).bin
# restore (with the server stopped):
docker stop brain-server
docker run --rm -v "$PWD/data:/data" brain-server:local \
  brain restore /data/backup-YYYY-MM-DD.bin --passphrase-file /data/pass
docker start brain-server
```

Snapshot retention is a compile-time constant (`SNAPSHOT_KEEP = 4` in `src/integrity.rs`) — the last four verified copies are kept, older ones pruned. An operator-tunable `BRAIN_BACKUP_RETENTION` env var is not implemented (the old v1.19 A5 note overstated it); edit the constant if you need a different window.

## Publishing (A1 follow-up)

Image publish to GHCR/Docker Hub (`markfietje/brain-server`) is the remaining
distribution step — the Dockerfile and compose land first; publish is a
workflow + credentials item (see report Round 27).
