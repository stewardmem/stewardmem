#!/bin/sh
set -eu
refuse() {
	echo "in-scratch: $1" >&2
	echo "usage: in-scratch.sh DIR PORT PROGRAM [ARG...]" >&2
	exit 2
}
[ "$#" -ge 3 ] || refuse "a folder, a port and a program are needed"
dir=$1
port=$2
shift 2
case "$dir" in
*/.openclaw | */.openclaw/*) refuse "DIR is the live store's folder" ;;
/*) ;;
*) refuse "DIR is not an absolute path" ;;
esac
case "$port" in
'' | *[!0-9]*) refuse "PORT is not a number" ;;
8765) refuse "PORT 8765 is the live kernel's" ;;
esac
models="${HOME:?in-scratch needs the real HOME to find the models}/.cache/huggingface"
mkdir -p "$dir/home/.cache"
if [ -d "$models" ] && [ ! -e "$dir/home/.cache/huggingface" ]; then
	ln -s "$models" "$dir/home/.cache/huggingface"
fi
exec env HOME="$dir/home" BRAIN_DATA_ROOT="$dir" BRAIN_DB_PATH="$dir/brain.db" \
	BIND_PORT="$port" BRAIN_URL="http://127.0.0.1:$port" "$@"
