# Apple's macOS 27 notes: what was read, and when

Apple changes macOS 27 between our releases, and some changes break an app that
did nothing wrong. So these pages are read again in the week before every
release. `scripts/release-notes-check.sh` refuses a release
(`release_notes_unread`) while a page below has no row from the seven days before
it, or a row that still says "to read".

## How to read them

```sh
DIR=$(mktemp -d)
for round in index pages; do
  scripts/apple-notes-read.sh addresses --from "$DIR" |
    while read -r address name; do curl -fsS -o "$DIR/$name" "$address"; done
done
scripts/apple-notes-read.sh read --from "$DIR"
```

The first round saves Apple's index, the second the notes it lists. `read` adds a
row for every page. A page whose text is the same as last time says "nothing". A
new or changed page says "to read": open it, write what it says that matters to
this app, and name the step it touches. The third column is the date Apple gives
for the review guidelines, and a fingerprint of the text for every other page.

## The rows

| Page | Read | Text | What it says | Step |
|---|---|---|---|---|
| `app-review-guidelines` | 2026-12-24 | October 16, 2026 | Read for the App Store review notes, which answer it. | M27-9, 9.5 |
| `com.apple.security.hardened-process` | 2026-12-24 | 3beeee71d3b2 | It needs the version key beside it. | M27-9, 9.10 |
| `com.apple.security.hardened-process.dyld-ro` | 2026-12-24 | c1ec03c3d973 | A program that writes into its constant data crashes. | M27-9, 9.10 |
| `com.apple.security.hardened-process.enhanced-security-version` | 2026-12-24 | 6cbf1d297f22 | The value 2 switches guard objects on. | M27-9, 9.10 |
| `com.apple.security.hardened-process.no-guard-objects` | 2026-12-24 | a24751ee367a | It switches guard objects off again, for a program they slow down too much. | M27-9, 9.10 |
| `com.apple.security.hardened-process.platform-restrictions` | 2026-12-24 | dc263a4539e4 | The value 2 protects the loader and messages between programs. | M27-9, 9.10 |
| `macos-27-release-notes` | 2026-12-24 | 281c5274ad07 | Another developer's app data is closed by default, with no question asked; the person opens it in System Settings. | M27-9, 9.7 |
| `macos-27_2-release-notes` | 2026-12-24 | b45ed3fea810 | After a clean install macOS may not ask to allow notifications for some apps. | none |
| `macos-27_3-release-notes` | 2026-12-24 | 71ee62399c5e | Device Control and Data Access is now two settings, System & App Protection Override and Accessibility. The link to the Full Disk Access pane stopped working; the app opens only the general Privacy pane. | M27-9, 9.1 and 9.7 |
| `macos-27_4-release-notes` | 2026-12-24 | 377a6ba4161a | Beta. macOS no longer fetches an intermediate certificate that a server left out. | M27-9, 9.11 |
| `app-review-guidelines` | 2026-12-31 | October 16, 2026 | nothing | none |
| `com.apple.security.hardened-process` | 2026-12-31 | 3beeee71d3b2 | nothing | none |
| `com.apple.security.hardened-process.dyld-ro` | 2026-12-31 | c1ec03c3d973 | nothing | none |
| `com.apple.security.hardened-process.enhanced-security-version` | 2026-12-31 | 6cbf1d297f22 | nothing | none |
| `com.apple.security.hardened-process.no-guard-objects` | 2026-12-31 | a24751ee367a | nothing | none |
| `com.apple.security.hardened-process.platform-restrictions` | 2026-12-31 | dc263a4539e4 | nothing | none |
| `macos-27-release-notes` | 2026-12-31 | 281c5274ad07 | nothing | none |
| `macos-27_2-release-notes` | 2026-12-31 | b45ed3fea810 | nothing | none |
| `macos-27_3-release-notes` | 2026-12-31 | 71ee62399c5e | nothing | none |
| `macos-27_4-release-notes` | 2026-12-31 | 377a6ba4161a | nothing | none |

## The hosts the app downloads from

From macOS 27.4 a connection fails when a server leaves out an intermediate
certificate. The direct edition downloads from the hosts that
`scripts/tls-chain-check.sh hosts` names, and its release lane reads the chain of
each one and refuses to publish when a certificate is missing
(`tls_chain_incomplete`). On 2026-12-24 `github.com` and `huggingface.co` both
sent a whole chain.
