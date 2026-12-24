#!/usr/bin/env bash
# usage: tls-chain-check.sh hosts
#        tls-chain-check.sh HOST --from FILE [--roots FILE]
set -euo pipefail

usage() {
	sed -n '2,3s/^# //p' "$0" >&2
	exit 2
}

if [[ $# -eq 1 && "$1" == hosts ]]; then
	python3 -I - "$(dirname "$0")/../shell/src-tauri" <<'PY'
import json, pathlib, re, sys

shell = pathlib.Path(sys.argv[1])
base = json.loads((shell / "tauri.conf.json").read_text(encoding="utf8"))
base.pop("$schema", None)
text = json.dumps(base) + (shell / "src/rerank.rs").read_text(encoding="utf8")
print("\n".join(sorted(set(re.findall(r"https://([A-Za-z0-9.-]+)", text)))))
PY
	exit
fi

HOST="${1:-}" FROM="" ROOTS=""
[[ $# -gt 0 ]] && shift
while [[ $# -gt 0 ]]; do
	[[ $# -ge 2 ]] || usage
	case "$1" in
		--from) FROM="$2" ;;
		--roots) ROOTS="$2" ;;
		*) usage ;;
	esac
	shift 2
done
[[ "$HOST" =~ ^[A-Za-z0-9][A-Za-z0-9.-]*$ && -f "$FROM" ]] || usage
if [[ -z "$ROOTS" && -f /etc/ssl/cert.pem ]]; then ROOTS=/etc/ssl/cert.pem; fi

WORK="$(mktemp -d)"
trap 'rm -rf "${WORK:?}"' EXIT
awk -v into="$WORK" '/-----BEGIN CERTIFICATE-----/ { n += 1; on = 1 }
	on { print > (into "/" n ".pem") }
	/-----END CERTIFICATE-----/ { on = 0 }' "$FROM"
[[ -f "$WORK/1.pem" ]] || { echo "tls_chain_incomplete: $HOST sent no certificate" >&2; exit 1; }
: >"$WORK/sent"
for ((n = 2; ; n++)); do
	[[ -f "$WORK/$n.pem" ]] || break
	cat "$WORK/$n.pem" >>"$WORK/sent"
done

name() { openssl x509 -noout "-$1" -nameopt RFC2253 -in "$2" | sed "s/^$1= *//"; }

ASK=(-purpose sslserver)
if [[ -n "$ROOTS" ]]; then ASK+=(-CAfile "$ROOTS"); fi
if [[ -s "$WORK/sent" ]]; then ASK+=(-untrusted "$WORK/sent"); fi
if openssl verify "${ASK[@]}" "$WORK/1.pem" >"$WORK/said" 2>&1; then
	echo "$HOST: the chain is whole"
	exit
fi
if ! grep -E '^error (2|20|21) at' "$WORK/said" >/dev/null; then
	echo "tls_chain_invalid: $HOST: $(grep -m 1 '^error ' "$WORK/said")" >&2
	exit 1
fi
at="$WORK/1.pem"
for ((step = 0; step < 10; step++)); do
	above=""
	for ((n = 2; ; n++)); do
		[[ -f "$WORK/$n.pem" ]] || break
		if [[ "$WORK/$n.pem" != "$at" && "$(name subject "$WORK/$n.pem")" == "$(name issuer "$at")" ]]; then above="$WORK/$n.pem"; fi
	done
	[[ -n "$above" ]] || break
	at="$above"
done
echo "tls_chain_incomplete: $HOST did not send $(name issuer "$at")" >&2
exit 1
