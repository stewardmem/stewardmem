#!/usr/bin/env bash
set -euo pipefail

VM="stewardmem-27-3"
ACCOUNT="stewardmem"
WAIT_SECONDS="${WITNESS_WAIT_SECONDS:-120}"

refuse() {
	echo "$1: $2" >&2
	exit 1
}

within_wait() {
	local tried
	for ((tried = 0; tried < WAIT_SECONDS; tried++)); do
		"$@" && return 0
		sleep 1
	done
	return 1
}

address() {
	IP="$(tart ip "$VM" 2>/dev/null)" && [[ "$IP" =~ ^[0-9]+(\.[0-9]+){3}$ ]]
}

system_version() {
	SW_VERS="$(ssh -o BatchMode=yes -o StrictHostKeyChecking=accept-new "$ACCOUNT@$IP" sw_vers 2>&1)"
}

is_27_3_or_later() {
	[[ "$1" =~ ^([0-9]{1,4})\.([0-9]{1,4})(\.[0-9]{1,4})?$ ]] || return 1
	local major="${BASH_REMATCH[1]}" minor="${BASH_REMATCH[2]}"
	((10#$major > 27 || (10#$major == 27 && 10#$minor >= 3)))
}

[[ $# -le 1 ]] || refuse witness_argument_invalid "one argument at most: check or stop"
case "${1-boot}" in
	boot | check) ;;
	stop)
		tart stop "$VM"
		exit 0
		;;
	*) refuse witness_argument_invalid "only check and stop are understood" ;;
esac

STATE="$(tart list | awk -v vm="$VM" '$2 == vm { print $NF }')"
[[ -n "$STATE" ]] || refuse witness_missing "no virtual machine named $VM; create it with: tart create $VM --from-ipsw latest"
if [[ "$STATE" != "running" ]]; then
	nohup tart run "$VM" --no-graphics >/dev/null 2>&1 </dev/null &
fi

within_wait address || refuse witness_unreachable "$VM has no address after $WAIT_SECONDS seconds"
if [[ "${1-boot}" == "boot" ]]; then
	echo "$IP"
	exit 0
fi

within_wait system_version || refuse witness_unreachable "$ACCOUNT@$IP gives no login after $WAIT_SECONDS tries (${SW_VERS##*$'\n'}); if it refuses the key: ssh-copy-id $ACCOUNT@$IP"
echo "$SW_VERS"
VERSION="$(awk '$1 == "ProductVersion:" { print $2 }' <<<"$SW_VERS")"
is_27_3_or_later "$VERSION" || refuse witness_wrong_os "$VM runs macOS ${VERSION:-unknown}; 27.3 or later is needed"
echo "$ACCOUNT@$IP"
