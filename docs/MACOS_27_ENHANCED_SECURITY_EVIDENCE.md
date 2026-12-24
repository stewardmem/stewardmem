# Enhanced Security on macOS 27: the measurements

No program has been measured yet. The numbers need two App Store builds of one
commit, signed with the real certificates and running on a second Mac, and those
do not exist. Until a row below holds numbers, no program carries the keys, and
the App Store lane refuses a build in which one does.

## What is asked

Apple's Enhanced Security capability is a set of keys in a program's
entitlements. Apple says that it "can impact the performance and stability of an
app that isn't designed and built with security in mind"
(<https://developer.apple.com/documentation/xcode/enabling-enhanced-security-for-your-app>,
read 2026-12-24). So each program is measured with and without them, and keeps
them only when it runs, takes at most 10 % more time and at most 25 % more memory.

The four keys a measuring build gets:

| Key | Value |
|---|---|
| `com.apple.security.hardened-process` | true |
| `com.apple.security.hardened-process.enhanced-security-version-string` | "2" |
| `com.apple.security.hardened-process.platform-restrictions-string` | "2" |
| `com.apple.security.hardened-process.dyld-ro` | true |

Xcode 27.3 writes the second and third key with `-string` at the end, and calls
the two without it superseded. A fifth key, `no-guard-objects`, switches off what
version 2 switches on, so a measuring build leaves it out.

## The rows

`scripts/enhanced-security.sh measure` writes the numbers, and `verdict` writes
the last column from them. Time is in seconds and memory is the highest use in
MiB; each is the middle of five runs. A program that does not survive has the
first line of its crash report in place of a time.

| Program | Time without | Time with | Ratio | Memory without | Memory with | Ratio | Date | Commit | Verdict |
|---|---|---|---|---|---|---|---|---|---|
| brain-shell | - | - | - | - | - | - | - | - | not measured |
| brain-server | - | - | - | - | - | - | - | - | not measured |
| brain-afm | - | - | - | - | - | - | - | - | not measured |
| shell-vision | - | - | - | - | - | - | - | - | not measured |
| shell-talk | - | - | - | - | - | - | - | - | not measured |

## What each program does while it is measured

- `brain-shell`: starts, waits until its memory service answers, and is stopped.
- `brain-server`: starts on an empty store, waits for its search model, saves 300
  short records, answers 300 searches, and is stopped. The first run downloads
  the model; the later ones find it on the disk.
- `brain-afm`: suggests topics for one sentence with the on-device model, which
  is not timed because most of that time is spent in macOS and not in the
  program. Then it reads and answers 60,000 requests that need no model, and that
  is timed.
- `shell-vision`: reads the text on one page, ten times.
- `shell-talk`: says twenty times whether English speech is ready.

An answer that is not the expected one counts as a program that did not survive.
A task counts only when two runs of the build without the keys differ by at most
5 % (`enhanced_security_unsteady` otherwise).

`brain-server`, `brain-afm`, `shell-vision` and `shell-talk` may only run inside
the app's sandbox. Started from a command line such a program ends at once: a
test program with the same two sandbox keys died in `_libsecinit_appsandbox` on
2026-12-24, on macOS 27.3. So `measure` starts them from a small sandboxed
program that it builds itself. That starter ran on 2026-12-24, on macOS 27.3, with
harmless programs only; the real programs have not run in it yet. It leaves its own
folder under `~/Library/Containers` on the second Mac, and with `brain-server` the
search model is in it.

## What has been seen without a store build

On 2026-12-24 the tasks of `brain-server`, `brain-afm`, `shell-vision` and
`shell-talk` ran on one Mac, outside a sandbox and with the same build on both
sides. Each ran to its end, and the two sides agreed within 4 % in time and in
memory. That shows the tasks work and are steady. It says nothing about the keys.
The task of `brain-shell` has not run.

On 2026-12-24, on macOS 27.3, a small test program with the four keys and only a
local signature started and ran to its end. macOS asks for no provisioning
profile for them. What App Store Connect says to an app that carries them is not
known.
