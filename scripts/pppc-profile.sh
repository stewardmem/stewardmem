#!/usr/bin/env bash
# Usage: scripts/pppc-profile.sh identity --app PATH [--type bundleID|path]
#        scripts/pppc-profile.sh emit --identifier ID --requirement REQ --type bundleID|path [--path P] [--all-files] --out DIR
set -euo pipefail
export LC_ALL=C

PPPC_IDENTIFIER_TYPE="bundleID"
FOLDERS=(
	SystemPolicyDesktopFolder
	SystemPolicyDocumentsFolder
	SystemPolicyDownloadsFolder
	SystemPolicyNetworkVolumes
	SystemPolicyRemovableVolumes
)

refuse() {
	echo "$1: $2" >&2
	exit 1
}

one_printable_line() {
	[[ -n "$1" && ! "$1" =~ [[:cntrl:]] ]]
}

checked_type() {
	[[ "$TYPE" == "bundleID" || "$TYPE" == "path" ]] \
		|| refuse pppc_identifier_type_invalid "the type is bundleID or path"
}

warn_of_a_path() {
	echo "A profile that names a path breaks when the app moves or updates." >&2
}

checked_identifier() {
	[[ "$IDENTIFIER" =~ ^[A-Za-z0-9._-]+$ ]] \
		|| refuse pppc_invalid_identifier "an identifier holds letters, digits, dots, hyphens and underscores"
}

markup() {
	sed -e 's/&/\&amp;/g' -e 's/</\&lt;/g' -e 's/>/\&gt;/g' <<<"$1"
}

uuid_of() {
	local hex
	hex="$(printf '%s' "$1" | shasum -a 256 | cut -c1-32 | tr 'a-f' 'A-F')"
	echo "${hex:0:8}-${hex:8:4}-8${hex:13:3}-8${hex:17:3}-${hex:20:12}"
}

identity() {
	local plist="$APP/Contents/Info.plist" program="$APP" shown requirement
	[[ -f "$plist" ]] || refuse pppc_app_unreadable "no app at $APP"
	IDENTIFIER="$(plutil -extract CFBundleIdentifier raw "$plist" 2>/dev/null)" \
		|| refuse pppc_app_unreadable "$plist names no bundle id"
	checked_identifier
	checked_type
	[[ "$TYPE" != "path" ]] || program="$APP/Contents/MacOS/brain-server"
	codesign --verify --strict "$APP" 2>/dev/null \
		|| refuse pppc_app_unreadable "the signature of $APP is missing or broken"
	shown="$(codesign -display -r - "$program" 2>/dev/null)" \
		|| refuse pppc_app_unreadable "codesign cannot read $program"
	requirement="$(sed -n 's/^\(# \)\{0,1\}designated => //p' <<<"$shown")"
	one_printable_line "$requirement" \
		|| refuse pppc_app_unreadable "$program has no designated requirement"
	echo "identifier $IDENTIFIER"
	echo "requirement $requirement"
	echo "type $TYPE"
	if [[ "$TYPE" == "path" ]]; then
		echo "path $program"
		warn_of_a_path
	fi
}

service() {
	cat <<XML
				<key>$1</key>
				<array>
					<dict>
						<key>Allowed</key>
						<true/>
						<key>CodeRequirement</key>
						<string>$(markup "$REQUIREMENT")</string>
						<key>Comment</key>
						<string>StewardMem reads the folders the person adds to it in this place, and no others.</string>
						<key>Identifier</key>
						<string>$(markup "$CLIENT")</string>
						<key>IdentifierType</key>
						<string>$TYPE</string>
					</dict>
				</array>
XML
}

emit() {
	local file="$OUT/stewardmem-pppc-$IDENTIFIER.mobileconfig" services name
	services="$(for name in "${FOLDERS[@]}"; do service "$name"; done)"
	cat >"$file" <<XML
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>PayloadContent</key>
	<array>
		<dict>
			<key>PayloadIdentifier</key>
			<string>com.stewardmem.pppc.$IDENTIFIER.folders</string>
			<key>PayloadType</key>
			<string>com.apple.TCC.configuration-profile-policy</string>
			<key>PayloadUUID</key>
			<string>$(uuid_of "$IDENTIFIER folders")</string>
			<key>PayloadVersion</key>
			<integer>1</integer>
			<key>Services</key>
			<dict>
$services
			</dict>
		</dict>
	</array>
	<key>PayloadDescription</key>
	<string>Lets StewardMem read the folders the person adds to it without asking for each place.</string>
	<key>PayloadDisplayName</key>
	<string>StewardMem folder access</string>
	<key>PayloadIdentifier</key>
	<string>com.stewardmem.pppc.$IDENTIFIER</string>
	<key>PayloadScope</key>
	<string>System</string>
	<key>PayloadType</key>
	<string>Configuration</string>
	<key>PayloadUUID</key>
	<string>$(uuid_of "$IDENTIFIER")</string>
	<key>PayloadVersion</key>
	<integer>1</integer>
</dict>
</plist>
XML
	echo "$file"
}

COMMAND="${1-}"
[[ "$COMMAND" == "identity" || "$COMMAND" == "emit" ]] \
	|| refuse pppc_argument_invalid "the first word is identity or emit"
shift
APP="" IDENTIFIER="" REQUIREMENT="" TYPE="" CLIENT="" OUT=""
[[ "$COMMAND" != "identity" ]] || TYPE="$PPPC_IDENTIFIER_TYPE"
while [[ $# -gt 0 ]]; do
	if [[ "$COMMAND $1" == "emit --all-files" ]]; then
		FOLDERS+=(SystemPolicyAllFiles)
		shift
		continue
	fi
	[[ $# -ge 2 ]] || refuse pppc_argument_invalid "$1 needs a value"
	case "$COMMAND $1" in
		"identity --app") APP="${2%/}" ;;
		"identity --type" | "emit --type") TYPE="$2" ;;
		"emit --identifier") IDENTIFIER="$2" ;;
		"emit --requirement") REQUIREMENT="$2" ;;
		"emit --path") CLIENT="$2" ;;
		"emit --out") OUT="$2" ;;
		*) refuse pppc_argument_invalid "$COMMAND does not know $1" ;;
	esac
	shift 2
done

if [[ "$COMMAND" == "identity" ]]; then
	identity
	exit 0
fi

checked_identifier
one_printable_line "$REQUIREMENT" \
	|| refuse pppc_argument_invalid "--requirement is one line, as codesign -display -r - prints it"
checked_type
if [[ "$TYPE" == "path" ]]; then
	one_printable_line "$CLIENT" && [[ "$CLIENT" == /* ]] \
		|| refuse pppc_path_required "the type path needs --path with the full path of the program"
else
	[[ -z "$CLIENT" ]] || refuse pppc_argument_invalid "--path belongs to the type path"
	CLIENT="$IDENTIFIER"
fi
[[ -d "$OUT" ]] || refuse pppc_argument_invalid "--out is a folder that exists"
[[ "$TYPE" != "path" ]] || warn_of_a_path
[[ "${FOLDERS[*]}" != *SystemPolicyAllFiles* ]] \
	|| echo "This profile grants Full Disk Access. StewardMem never asks for it and does not need it: the folder services are enough." >&2
emit
