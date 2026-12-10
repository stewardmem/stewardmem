#!/usr/bin/env python3
"""The MAS lane's second half: from "the build is uploaded" to "ready for review".

`scripts/release-app-store.sh` builds, signs and uploads the pkg. This script
takes it from there through the App Store Connect API:

  1. wait for the uploaded build to finish processing (VALID),
  2. find or create the macOS App Store version,
  3. set "What's New" from the release's CHANGELOG `### Release notes` block,
  4. attach the build to the version,
  5. ONLY with --submit: add the version to a review submission and submit it.

Usage:
  scripts/release-app-store-submit.py --api-issuer <id> --api-key <keyid> \
      [--version 1.0.1] [--build-number 202612101530] \
      [--notes-from 1.29.53] [--locale en-US] [--wait-minutes 30] \
      [--dry-run] [--submit]
  scripts/release-app-store-submit.py --self-test     (offline, no credentials)

Defaults: --version is the shell's tauri.conf.json version (the MARKETING
version users see; it is NOT the kernel version), --build-number is read from
target/StewardMem-MAS.build-number, which release-app-store.sh writes after a
successful upload.

Laws, each one chosen on purpose:
  * OPERATOR-SIDE ONLY, like the lane it extends. The .p8 key stays on this
    machine (APPLE_API_KEY_PATH or ~/.appstoreconnect/private_keys/); this
    script never runs in public CI and never prints the key or the token.
  * Submission for review is OPT-IN (--submit). Without it the script stops
    with the version fully prepared and says so. A review submission is the
    one step here that is hard to take back.
  * --dry-run performs READS only and prints every write it would make.
  * Refuses, by name, to touch a version that is already in review, pending
    release, or live: it only edits a version Apple lets the developer edit.
  * Release after approval stays MANUAL (releaseType MANUAL on a new version).
  * No retries on a failed write: the error is printed and the script stops.

Not covered, and the reason (the same boundary as the lane): the privacy
label, the age rating, screenshots, and the review notes are the operator's
acts in App Store Connect. A brand-new bundle id's first version needs them
before a submission can be accepted; a point release inherits them.

The endpoint shapes follow Apple's App Store Connect API reference. The
filter names on GET /v1/builds are read back and re-checked client side
(version, processingState), so a filter the API ignores cannot attach the
wrong build.
"""
import argparse
import base64
import json
import os
import re
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request

API = "https://api.appstoreconnect.apple.com"
BUNDLE_ID = "com.stewardmem.shell.mas"
PLATFORM = "MAC_OS"
# States in which the developer may still edit the version and its build.
EDITABLE_STATES = {
    "PREPARE_FOR_SUBMISSION",
    "DEVELOPER_REJECTED",
    "REJECTED",
    "METADATA_REJECTED",
    "INVALID_BINARY",
}
WHATS_NEW_LIMIT = 4000
REPO = os.path.abspath(os.path.join(os.path.dirname(__file__), ".."))


def fail(msg):
    print(f"error: {msg}", file=sys.stderr)
    sys.exit(1)


# ── pure helpers (covered by --self-test) ──────────────────────────────────


def b64url(raw):
    return base64.urlsafe_b64encode(raw).rstrip(b"=").decode()


def der_to_raw_es256(der):
    """An ECDSA signature from openssl is DER (SEQUENCE of two INTEGERs); JWT
    wants the fixed 64-byte r||s. Parsed by hand so no package is needed."""
    if len(der) < 8 or der[0] != 0x30:
        raise ValueError("not a DER ECDSA signature")
    i = 2
    if der[1] & 0x80:
        i = 2 + (der[1] & 0x7F)
    ints = []
    for _ in range(2):
        if der[i] != 0x02:
            raise ValueError("expected an INTEGER in the signature")
        n = der[i + 1]
        ints.append(int.from_bytes(der[i + 2 : i + 2 + n], "big"))
        i += 2 + n
    return b"".join(v.to_bytes(32, "big") for v in ints)


def make_jwt(key_path, key_id, issuer_id, now=None):
    now = int(now if now is not None else time.time())
    header = {"alg": "ES256", "kid": key_id, "typ": "JWT"}
    # Apple caps a token at 20 minutes; 15 leaves clock-skew room.
    payload = {"iss": issuer_id, "iat": now, "exp": now + 900, "aud": "appstoreconnect-v1"}
    signing_input = (
        b64url(json.dumps(header, separators=(",", ":")).encode())
        + "."
        + b64url(json.dumps(payload, separators=(",", ":")).encode())
    )
    out = subprocess.run(
        ["openssl", "dgst", "-sha256", "-sign", key_path],
        input=signing_input.encode(),
        capture_output=True,
    )
    if out.returncode != 0:
        fail("openssl could not sign the token with the API key (is the .p8 readable and a P-256 key?)")
    return signing_input + "." + b64url(der_to_raw_es256(out.stdout))


def release_notes(changelog_text, version):
    """The `### Release notes` block of `## [version]`, flattened to plain text
    for the store field: markdown emphasis and code ticks stripped, the commit
    hash citations dropped, bullets kept as bullets, capped to Apple's limit."""
    sec = re.search(
        r"(?ms)^## \[" + re.escape(version) + r"\][^\n]*\n(.*?)(?=^## \[|\Z)", changelog_text
    )
    if not sec:
        fail(f"CHANGELOG.md has no '## [{version}]' section")
    body = sec.group(1)
    blk = re.search(r"(?ms)^### Release notes\s*\n(.*?)(?=^### |\Z)", body)
    if not blk:
        fail(f"CHANGELOG.md section [{version}] has no '### Release notes' block")
    lines = []
    for ln in blk.group(1).splitlines():
        s = ln.rstrip()
        if not s.strip():
            lines.append("")
            continue
        s = re.sub(r"\(\s*(`[0-9a-f]{7,40}`\s*,?\s*)+\)", "", s)  # (`abc1234`, `def5678`)
        s = s.replace("**", "").replace("`", "")
        s = re.sub(r"[ \t]+\.", ".", s)
        s = re.sub(r"[ \t]{2,}", " ", s) if not s.startswith(" ") else s
        lines.append(s)
    # Join wrapped bullet lines: a continuation line is indented, a bullet is "- ".
    out, cur = [], ""
    for s in lines:
        if s.startswith("- "):
            if cur:
                out.append(cur)
            cur = s
        elif s.startswith((" ", "\t")) and cur:
            cur += " " + s.strip()
        else:
            if cur:
                out.append(cur)
                cur = ""
            out.append(s)
    if cur:
        out.append(cur)
    text = re.sub(r"\n{3,}", "\n\n", "\n".join(out)).strip()
    if not text:
        fail(f"the release notes block of [{version}] is empty")
    if len(text) > WHATS_NEW_LIMIT:
        text = text[: WHATS_NEW_LIMIT - 1].rstrip() + "…"
    return text


def shell_version():
    p = os.path.join(REPO, "shell", "src-tauri", "tauri.conf.json")
    with open(p) as f:
        return json.load(f)["version"]


def self_test():
    # DER → raw: r and s of different lengths, one with a leading-zero byte.
    der = bytes([0x30, 0x0A, 0x02, 0x03, 0x00, 0x80, 0x01, 0x02, 0x03, 0x05, 0x06, 0x07])
    raw = der_to_raw_es256(der)
    assert len(raw) == 64
    r = int.from_bytes(raw[:32], "big")
    s = int.from_bytes(raw[32:], "big")
    assert r == 0x8001 and s == 0x050607, (hex(r), hex(s))
    # JWT: sign with a throwaway P-256 key and verify the signature with openssl.
    with tempfile.TemporaryDirectory() as d:
        key = os.path.join(d, "k.pem")
        pub = os.path.join(d, "p.pem")
        subprocess.run(["openssl", "ecparam", "-name", "prime256v1", "-genkey", "-noout", "-out", key], check=True, capture_output=True)
        subprocess.run(["openssl", "ec", "-in", key, "-pubout", "-out", pub], check=True, capture_output=True)
        tok = make_jwt(key, "KEYID12345", "11111111-2222-3333-4444-555555555555", now=1_700_000_000)
        h, p, sig = tok.split(".")
        hdr = json.loads(base64.urlsafe_b64decode(h + "=="))
        pl = json.loads(base64.urlsafe_b64decode(p + "=="))
        assert hdr == {"alg": "ES256", "kid": "KEYID12345", "typ": "JWT"}, hdr
        assert pl["aud"] == "appstoreconnect-v1" and pl["exp"] - pl["iat"] == 900, pl
        rawsig = base64.urlsafe_b64decode(sig + "==")
        assert len(rawsig) == 64
        # Re-encode r||s as DER for openssl's verifier.
        def der_int(b):
            b = b.lstrip(b"\x00") or b"\x00"
            if b[0] & 0x80:
                b = b"\x00" + b
            return bytes([0x02, len(b)]) + b
        body = der_int(rawsig[:32]) + der_int(rawsig[32:])
        der_sig = bytes([0x30, len(body)]) + body
        sigf = os.path.join(d, "s.der")
        msgf = os.path.join(d, "m.txt")
        open(sigf, "wb").write(der_sig)
        open(msgf, "wb").write((h + "." + p).encode())
        v = subprocess.run(["openssl", "dgst", "-sha256", "-verify", pub, "-signature", sigf, msgf], capture_output=True, text=True)
        assert v.returncode == 0 and "Verified OK" in v.stdout, v.stdout + v.stderr
    # Release notes: a synthetic section, markdown and hashes stripped, bullets joined.
    cl = (
        "## [1.2.3] — 2026-01-01 — x\n\nintro\n\n### Release notes\n\n**New**\n\n"
        "- **Thing one.** It does `a` and\n  then b (`abcdef1`, `1234567`).\n"
        "- **Thing two.** Plain.\n\n### Engineering record\n\nnot shipped\n\n## [1.2.2] — old\n"
    )
    t = release_notes(cl, "1.2.3")
    assert "Engineering" not in t and "abcdef1" not in t and "**" not in t and "`" not in t, t
    assert "- Thing one. It does a and then b." in t, t
    assert "- Thing two. Plain." in t, t
    print("self-test OK (DER→raw, JWT signature verified by openssl, release-notes extraction)")


# ── App Store Connect calls ────────────────────────────────────────────────


class Asc:
    def __init__(self, token, dry_run):
        self.token = token
        self.dry = dry_run

    def call(self, method, path, body=None, write=False):
        if write and self.dry:
            print(f"   [dry-run] {method} {path}" + (f"  {json.dumps(body)[:160]}" if body else ""))
            return {}
        url = path if path.startswith("http") else API + path
        data = json.dumps(body).encode() if body is not None else None
        req = urllib.request.Request(url, data=data, method=method)
        req.add_header("Authorization", "Bearer " + self.token)
        if data is not None:
            req.add_header("Content-Type", "application/json")
        try:
            with urllib.request.urlopen(req, timeout=60) as r:
                raw = r.read()
        except urllib.error.HTTPError as e:
            raw = e.read()
            try:
                errs = json.loads(raw).get("errors", [])
                detail = "; ".join(f"{x.get('code','?')}: {x.get('title','')} — {x.get('detail','')}" for x in errs)
            except Exception:
                detail = raw[:300].decode(errors="replace")
            fail(f"{method} {path.split('?')[0]} -> HTTP {e.code}: {detail}")
        except urllib.error.URLError as e:
            fail(f"{method} {path.split('?')[0]} failed: {e.reason}")
        return json.loads(raw) if raw else {}


def main():
    ap = argparse.ArgumentParser(description="MAS lane: prepare (and optionally submit) the uploaded build.")
    ap.add_argument("--api-issuer", default=os.environ.get("ASC_ISSUER_ID", ""))
    ap.add_argument("--api-key", default=os.environ.get("ASC_KEY_ID", ""))
    ap.add_argument("--version", default="")
    ap.add_argument("--build-number", default="")
    ap.add_argument("--notes-from", default="", help="CHANGELOG version whose Release notes become What's New")
    ap.add_argument("--locale", default="en-US")
    ap.add_argument("--wait-minutes", type=int, default=30)
    ap.add_argument("--dry-run", action="store_true")
    ap.add_argument("--submit", action="store_true")
    ap.add_argument("--self-test", action="store_true")
    a = ap.parse_args()

    if a.self_test:
        self_test()
        return

    if not a.api_issuer or not a.api_key:
        fail("pass --api-issuer and --api-key (or ASC_ISSUER_ID / ASC_KEY_ID)")
    key_path = os.environ.get("APPLE_API_KEY_PATH") or os.path.expanduser(
        f"~/.appstoreconnect/private_keys/AuthKey_{a.api_key}.p8"
    )
    if not os.path.isfile(key_path):
        fail(f"API key file not found: {key_path}")
    if os.stat(key_path).st_mode & 0o077:
        fail(f"{key_path} is readable by group/others — chmod 600 it first")

    version = a.version or shell_version()
    build = a.build_number
    if not build:
        rec = os.path.join(REPO, "target", "StewardMem-MAS.build-number")
        if not os.path.isfile(rec):
            fail("no --build-number given and target/StewardMem-MAS.build-number is absent (release-app-store.sh writes it after an upload)")
        build = open(rec).read().strip()
    notes_version = a.notes_from
    if not notes_version:
        fail("pass --notes-from <CHANGELOG version> so What's New comes from the release notes, not from memory")
    with open(os.path.join(REPO, "CHANGELOG.md")) as f:
        notes = release_notes(f.read(), notes_version)

    print(f">> app {BUNDLE_ID}  version {version}  build {build}  notes from [{notes_version}] ({len(notes)} chars)"
          + ("  [dry-run: reads only]" if a.dry_run else ""))
    asc = Asc(make_jwt(key_path, a.api_key, a.api_issuer), a.dry_run)

    # 1. the app
    r = asc.call("GET", "/v1/apps?" + urllib.parse.urlencode({"filter[bundleId]": BUNDLE_ID}))
    apps = r.get("data", [])
    if len(apps) != 1:
        fail(f"expected exactly one app for bundle id {BUNDLE_ID}, found {len(apps)}")
    app_id = apps[0]["id"]

    # 2. the build — wait for processing; re-check version + state client side.
    deadline = time.time() + a.wait_minutes * 60
    build_id = None
    while True:
        q = {"filter[app]": app_id, "filter[version]": build, "limit": "10"}
        r = asc.call("GET", "/v1/builds?" + urllib.parse.urlencode(q))
        match = [b for b in r.get("data", []) if str(b["attributes"].get("version")) == build]
        if match:
            b = match[0]
            state = b["attributes"].get("processingState")
            if b["attributes"].get("expired"):
                fail(f"build {build} is expired")
            if state == "VALID":
                build_id = b["id"]
                print(f">> build {build} is VALID ({build_id})")
                break
            if state in ("FAILED", "INVALID"):
                fail(f"build {build} processing state is {state}")
            print(f"   build {build} is {state}; waiting…")
        else:
            print(f"   build {build} not visible yet; waiting…")
        if time.time() > deadline:
            fail(f"build {build} not VALID within {a.wait_minutes} minutes")
        time.sleep(30)

    # 3. the version
    q = {"filter[platform]": PLATFORM, "filter[versionString]": version}
    r = asc.call("GET", f"/v1/apps/{app_id}/appStoreVersions?" + urllib.parse.urlencode(q))
    versions = [v for v in r.get("data", []) if v["attributes"].get("versionString") == version]
    if versions:
        v = versions[0]
        vstate = v["attributes"].get("appStoreState")
        if vstate not in EDITABLE_STATES:
            fail(f"version {version} is in state {vstate}; this script only edits a version that is still editable ({', '.join(sorted(EDITABLE_STATES))})")
        version_id = v["id"]
        print(f">> version {version} exists ({vstate})")
    else:
        body = {"data": {"type": "appStoreVersions",
                         "attributes": {"platform": PLATFORM, "versionString": version, "releaseType": "MANUAL"},
                         "relationships": {"app": {"data": {"type": "apps", "id": app_id}}}}}
        print(f">> creating version {version} (release: MANUAL)")
        r = asc.call("POST", "/v1/appStoreVersions", body, write=True)
        version_id = r.get("data", {}).get("id", "DRY-RUN")

    # 4. What's New
    locs = {}
    if version_id != "DRY-RUN":
        r = asc.call("GET", f"/v1/appStoreVersions/{version_id}/appStoreVersionLocalizations")
        locs = {x["attributes"]["locale"]: x["id"] for x in r.get("data", [])}
    if a.locale in locs:
        body = {"data": {"type": "appStoreVersionLocalizations", "id": locs[a.locale], "attributes": {"whatsNew": notes}}}
        print(f">> setting What's New ({a.locale})")
        asc.call("PATCH", f"/v1/appStoreVersionLocalizations/{locs[a.locale]}", body, write=True)
    else:
        body = {"data": {"type": "appStoreVersionLocalizations",
                         "attributes": {"locale": a.locale, "whatsNew": notes},
                         "relationships": {"appStoreVersion": {"data": {"type": "appStoreVersions", "id": version_id}}}}}
        print(f">> creating the {a.locale} localization with What's New")
        asc.call("POST", "/v1/appStoreVersionLocalizations", body, write=True)

    # 5. attach the build
    print(f">> attaching build {build}")
    asc.call("PATCH", f"/v1/appStoreVersions/{version_id}/relationships/build",
             {"data": {"type": "builds", "id": build_id}}, write=True)

    if not a.submit:
        print(">> prepared. NOT submitted (no --submit). Review the version in App Store Connect, then re-run with --submit or press 'Add for Review' there.")
        return

    # 6. submit for review (three steps: submission, item, submitted=true)
    r = asc.call("GET", f"/v1/apps/{app_id}/reviewSubmissions?" + urllib.parse.urlencode({"filter[platform]": PLATFORM, "filter[state]": "READY_FOR_REVIEW"}))
    open_subs = r.get("data", [])
    if open_subs:
        sub_id = open_subs[0]["id"]
        print(f">> reusing the open review submission {sub_id}")
    else:
        body = {"data": {"type": "reviewSubmissions", "attributes": {"platform": PLATFORM},
                         "relationships": {"app": {"data": {"type": "apps", "id": app_id}}}}}
        r = asc.call("POST", "/v1/reviewSubmissions", body, write=True)
        sub_id = r.get("data", {}).get("id", "DRY-RUN")
        print(f">> created review submission {sub_id}")
    body = {"data": {"type": "reviewSubmissionItems",
                     "relationships": {"reviewSubmission": {"data": {"type": "reviewSubmissions", "id": sub_id}},
                                       "appStoreVersion": {"data": {"type": "appStoreVersions", "id": version_id}}}}}
    asc.call("POST", "/v1/reviewSubmissionItems", body, write=True)
    body = {"data": {"type": "reviewSubmissions", "id": sub_id, "attributes": {"submitted": True}}}
    asc.call("PATCH", f"/v1/reviewSubmissions/{sub_id}", body, write=True)
    print(f">> submitted version {version} (build {build}) for review. Release after approval is MANUAL.")


if __name__ == "__main__":
    main()
