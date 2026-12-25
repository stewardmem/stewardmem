"""A small HTTP client for the StewardMem kernel. Standard library only.

Mirrors the OpenClaw plugin's transport rules (`plugin/src/brain-client.ts`):
one pinned origin, no redirects followed, a hard timeout on every call, and a
size cap on every response body.
"""

from __future__ import annotations

import json
import os
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path
from typing import Any

MAX_RESPONSE_BYTES = 2 * 1024 * 1024
DEFAULT_TOKEN_FILE = "~/.config/brain-server/auth-token"


class KernelError(Exception):
    """A failed kernel call. `kind` is one of network, timeout, http, protocol."""

    def __init__(self, kind: str, message: str, status: int | None = None):
        super().__init__(message)
        self.kind = kind
        self.status = status


class _NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args: Any, **kwargs: Any) -> None:  # noqa: D401
        return None


def resolve_bearer(source: str, identity: str) -> str | None:
    """Pick the lane from a token file, the same way `brain-server-mcp` does.

    The installer writes the operator token first and the agent token second.
    The agent identity takes lane two and REFUSES a single-lane file rather
    than presenting the operator's token under an agent label. The operator
    identity takes lane one, and only when asked for by name.
    """
    lanes = source.split()
    if identity == "operator":
        return lanes[0] if lanes else None
    return lanes[1] if len(lanes) >= 2 else None


def resolve_token(explicit: str | None, token_file: str | None, identity: str) -> str | None:
    """Explicit bearer wins (used as-is); otherwise read the lane file."""
    if explicit and explicit.strip():
        return explicit.strip()
    path = token_file or os.environ.get("BRAIN_TOKEN_FILE") or DEFAULT_TOKEN_FILE
    try:
        text = Path(path).expanduser().read_text(encoding="utf-8")
    except OSError:
        return None
    return resolve_bearer(text, identity)


class KernelClient:
    def __init__(self, base_url: str, token: str | None, timeout_s: float):
        parsed = urllib.parse.urlsplit(base_url)
        if parsed.scheme not in ("http", "https") or not parsed.hostname:
            raise ValueError(f"base_url must be an http(s) URL, got {base_url!r}")
        # The bearer goes out with every request. Over plain HTTP anyone on
        # the way can read it, so that is for this machine only.
        if parsed.scheme == "http" and parsed.hostname not in ("127.0.0.1", "localhost", "::1"):
            raise ValueError("base_url must use https:// for a kernel that is not on this machine")
        self._origin = f"{parsed.scheme}://{parsed.netloc}"
        self._token = token
        self._timeout = timeout_s
        self._opener = urllib.request.build_opener(_NoRedirect)

    @property
    def origin(self) -> str:
        return self._origin

    def request(self, method: str, path: str, body: Any = None) -> Any:
        if not path.startswith("/") or "//" in path or "\\" in path:
            raise KernelError("protocol", "refusing a path outside the pinned origin")
        url = self._origin + path
        headers = {"Accept": "application/json"}
        data = None
        if body is not None:
            data = json.dumps(body).encode("utf-8")
            headers["Content-Type"] = "application/json"
        if self._token:
            headers["Authorization"] = f"Bearer {self._token}"
        req = urllib.request.Request(url, data=data, method=method, headers=headers)
        try:
            with self._opener.open(req, timeout=self._timeout) as resp:
                raw = resp.read(MAX_RESPONSE_BYTES + 1)
                status = resp.status
        except urllib.error.HTTPError as err:
            err.close()
            raise KernelError("http", f"kernel returned HTTP {err.code}", err.code) from None
        except TimeoutError:
            raise KernelError("timeout", "kernel request timed out") from None
        except urllib.error.URLError as err:
            if isinstance(err.reason, TimeoutError):
                raise KernelError("timeout", "kernel request timed out") from None
            raise KernelError("network", "kernel unreachable") from None
        except OSError:
            raise KernelError("network", "kernel unreachable") from None
        if status >= 300:
            # Redirects are not followed; any 3xx lands here.
            raise KernelError("http", f"kernel returned HTTP {status}", status)
        if len(raw) > MAX_RESPONSE_BYTES:
            raise KernelError("protocol", "kernel response over the size cap")
        if not raw:
            return None
        try:
            return json.loads(raw)
        except ValueError:
            raise KernelError("protocol", "kernel returned non-JSON") from None

    # The four routes this integration uses. No wire change: all of them are
    # existing kernel routes, documented in openapi.yaml.

    def recall(self, query: str, limit: int, domain: str | None) -> dict:
        body: dict[str, Any] = {"query": query, "limit": limit, "provenance": True}
        if domain:
            body["domain"] = domain
        res = self.request("POST", "/recall", body)
        return res if isinstance(res, dict) else {}

    def propose(self, content: str, *, source: str, title: str | None,
                domain: str | None, origin_context: str, source_prompt: str | None) -> dict:
        body: dict[str, Any] = {"content": content, "kind": "fact", "source": source}
        if title:
            body["title"] = title[:500]
        if domain:
            body["domain"] = domain
        if origin_context != "owner":
            body["origin_context"] = origin_context
        if source_prompt:
            body["source_prompt"] = source_prompt
        res = self.request("POST", "/ingest/proposal", body)
        return res if isinstance(res, dict) else {}

    def ingest(self, content: str, *, title: str, domain: str | None,
               origin_context: str) -> dict:
        body: dict[str, Any] = {"title": title, "content": content}
        if domain:
            body["domain"] = domain
        if origin_context != "owner":
            body["origin_context"] = origin_context
        res = self.request("POST", "/ingest", body)
        return res if isinstance(res, dict) else {}

    def get(self, chunk_id: int) -> dict:
        res = self.request("GET", f"/get/{int(chunk_id)}")
        return res if isinstance(res, dict) else {}
