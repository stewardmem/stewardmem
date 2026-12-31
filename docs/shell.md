# The StewardMem shell

The shell is the product's one GUI: a **SvelteKit + Tauri** app (`shell/`).
The same build ships two ways:

- **The web seat.** The kernel serves the built shell at `/app` by default
  (`BRAIN_CLIENT_DIST`, default `shell/build`). Open
  `http://127.0.0.1:8765/app/` in a browser. See
  [Deployment](./deployment.md) for the serving posture.
- **The macOS desktop app.** `cd shell && pnpm tauri build` produces the
  StewardMem `.app`. It talks to the same kernel over the same typed wire.

The shell is a protocol client: it holds no business logic, and every read
and write is a typed kernel call generated from the kernel's
[`openapi.yaml`](../openapi.yaml). One exception exists on purpose, pinned in
review: the chat's streaming spine.

The chat is the home screen. Everything else is one keystroke or one click
away.

## Chat — the home route

The conversation is the app. Each turn shows what the kernel did with it:

- **Receipts.** An answer carries the memories it used, with the exact
  quoted span, so you can check the answer against the memory yourself.
- **The support verdict.** The kernel grades its own answer against its own
  citations (pure index arithmetic, no model in the gate) and shows one of
  five verdicts: **supported**, **partial**, **degraded**, **unsupported**,
  or **abstained**. A sentence it does not find word for word in your memory
  renders dimmed, and the line under the answer says so. That is not the same
  as false: open the memory to compare.
- **The tier badge.** The turn names the tier that served it:
  `deterministic` (the recall reader, zero model tokens), `on_device` (the
  on-device writer), or `mlx_native` (the local writer tier). A saved coding
  run shows as `coding`. A chat turn the cascade routes to the frontier is
  refused, audited, and served by the writer instead. Since v1.29.57 only
  those three local tiers read as made on this device. A tier the app does not
  know says "not known where this was generated" and claims neither this
  device nor the cloud, so an answer no longer says it was made here when
  that is not known. See [Tiered cascade](./TIERED_CASCADE.md).
- **The local writer's models.** A model that is complete on this Mac loads
  without the network, and that copy is kept: nobody is asked for a newer one.
  One that is absent or half downloaded is fetched. When the fetch gets no
  answer for 20 seconds the turn ends with `model_unavailable` and the model's
  name, and the next turn looks again.
- **Sessions.** A session names itself from its first prompt; the list
  groups by day.
- **Markdown, code, and diagrams** render in place; a forget action rides
  the same surface.
- **Talk** (desktop app). The Mac listens for one spoken question and sends its
  words as an ordinary question. A pause ends the question, and ten seconds
  without speech ends Talk. A speech helper that reports nothing for two
  minutes, or prints more than its limits (1 MiB in one line, 8 MiB in one run),
  is stopped and the chat says "Talk stopped." The helper gets none of the app's
  environment.
- **Dictate** (desktop app, since v1.29.57). A button in the composer starts the
  Mac's own dictation. macOS listens and types into the composer; the app
  never records, and nothing is sent until you send it. The button is there
  only when the Mac's own menu offers dictation.
- **Side chats** (since v1.29.57). **Ask in a side chat**, in the row under
  an answer, opens a side chat beside the main one. It starts as a copy of
  the chat up to that answer (the kernel's branch route,
  `POST /chat/sessions/{session}/branch`), so a question asked there has that
  answer's context and the main chat is left as it was. The copy is an
  ordinary chat in the list.

### Coding runs in the chat

When projects are registered (Settings › Advanced › **Projects StewardMem may
change**, or the operator's `BRAIN_CODING_PROJECTS`), the kernel checks each
chat message before any model runs. A message that asks to
change a registered project gets a coding block in the transcript instead of
a memory answer (`CodingRun.svelte`):

- **Coding.** The block names the project and starts the run at once, in a
  copy of the project. While it runs you see each tool the model calls, with
  its arguments (cut to 2,000 characters), and the model's own words. A
  **Stop** button cancels the run.
- **Ask.** If the message could mean more than one project, the block offers
  one **Change {project}** button per project. Nothing runs until you pick.
- **Unregistered.** If the message names a path that is not registered, the
  block says so.
- Before a run starts (ask and unregistered), an **Answer from memory
  instead** button sends the message down the memory path.

When the run ends with changes, the block shows the changed files and the
diff, with **Apply the change** and **Discard**. Apply sends the digest the
run showed; the kernel re-checks the change and writes it to the project, or
refuses by name. Discard rejects the change and removes the run's copy.
Nothing reaches your files until you apply. See
[The agent loops](./agentloop.md#coding-runs-from-the-chat) for what the
kernel does.

`Cmd/Ctrl-K` opens the command palette (in-page — there is no OS global
shortcut). It navigates and searches chat.

## The other surfaces

Six more, each one route. Five are in the navigation; `/decisions` is
reached from the palette and from Governance.

| Surface | Route | What it is |
|---|---|---|
| **Memory** | `/recall` | The recall grid over your store, and the trace viewer (`/recall/{trace_id}/trace`) that shows how one answer was built. |
| **Review** | `/review` | The write-back queue: new memories wait here for your yes. Approve-only and digest-bound (see below). |
| **Audit** | `/audit` | The keyed hash chain of every recorded act, with the verify action. |
| **Governance** | `/governance` | What the kernel enforces: registered domains, role bundles, the retention policy. |
| **Journey** | `/journey` | The customer-facing chain projection, read verbatim from the kernel. No local merge, no derived timeline. |
| **Decisions** | `/decisions` | The decision-run ledger, with one detail view per run. |

Every surface renders the kernel's own sentences or typed values. The
registry that contributes the navigation entries is a single const array in
`shell/src/lib/extensions/` — the navigation, the palette, the chat's empty
state, and the settings sections all read from that one source.

## Review — the approve-only queue

New memories land in Review and wait for you. The card shows the scoring
breakdown (novelty, salience, and any conflict), the injection screen's
verdict (`clean` or `quarantined`), and the provenance badges the kernel
stamped on the proposal: who or what produced it (`derived_from`,
`producer_ref`).

Approve is the only write the Review surface offers, by law: there is no
reject and no edit here. (A coding run's change set is the one exception in
the app: its block in the chat offers Discard, because declining the run is
part of the same decision.) The approve call rides the digest shown on the card. No
displayed digest, no approve. Rejection and editing stay kernel-side verbs
(`POST /proposals/{id}/reject`), not shell buttons; see
[Human in the loop](./human-in-the-loop.md) for the API-side flow and the
why.

The list follows a decision made elsewhere (another window, the CLI,
Shortcuts). It is read again when the window gets the focus, after a sync of the
folder copy (`mirror://synced`), when the job stream ends, and after every
approval here; never while an approval is under way. The rows change in place, so
the row being read stays where it is. A text that changed elsewhere is not
swapped under the reader: the row keeps the text and the digest it showed, the
kernel refuses that approval, and only then the new text appears, to be read and
decided with a new click. The page does not hear the kernel's change
stream itself: with no folder copy kept, the focus is what brings the news.

After a refused approval the page says only what it knows. That a row changed or
was already decided is read from the list that follows the refusal, never from a
404 or a 409 alone. A text the content check holds back, an article that was
replaced or has expired, and a second approval by the same person each have
their own sentence; any other refusal names its status and code.

Where two people have to approve, the first approval saves nothing yet. The page
says that it counts and that someone else has to approve too, and the row stays.

## Settings: four categories

Settings is a full page at `/settings`, with four categories:

- **General**: the language (English, German, Spanish, French, Dutch; the
  Mac's own until one is chosen, then kept), how StewardMem runs (the gate's one-time
  decision, re-runnable as a section, with its detection cards), whether
  closing the window keeps StewardMem in the menu bar, the workspace import,
  the folders it may read, the copy of the records as files, Add knowledge,
  and Siri & Spotlight.
- **Appearance** (since v1.29.57): Auto, Light or Dark; a theme, imported
  from an iTerm2 color file; the font and the code font, the system's or one
  you pick; and, on the Mac app, the text size. Auto is the default, so the
  app follows the system's look until you choose.
- **About** — version facts and, on the desktop app, the software update.
- **Advanced**: read-only fact surfaces (the retrieval model's facts, the
  rerank tier's facts, the signal section), the projects StewardMem may
  change, and one collapsed **Advanced** disclosure with the kernel-origin
  override and the token section.

**Add knowledge** takes pasted text, a Markdown document or a PDF. Since
v1.29.57, in the App Store edition and wherever the app cannot tell which
edition it is, pasted text and a Markdown document wait in Review: the form
files a proposal, nothing is stored until you approve it, and the section says
"On this edition what you add waits in Review until you approve it." After
saving it says "Saved for your review", or, when the edition could not be
read, "Saved for your review, because the app could not tell which edition it
is." A PDF always goes through the kernel's own route, as text does on the
direct download and in a browser; there the kernel's write posture decides
whether it is stored or waits in Review.

The kernel token section appears only in the desktop app, where the app can
hold it; the web seat never asks for it in-page. The direct edition takes a
pasted token there, because its kernel may be one you run yourself, and
**Clear token** removes it. The App Store edition takes none and offers no way to
clear one: **New token** has the app make one, keep it in the keychain and hand
it to its kernel in place of the last, and a token sent by the page is refused
with `token_from_page_refused`.

A new token goes to the login keychain and to the `auth-token` of the kernel
that runs: the one under `kernel/` when the app starts it, the one under
`service/` for the background service. For a kernel you run yourself it goes to
the `AUTH_TOKEN_FILE` its LaunchAgent declares, when that agent listens on the
port you named. "The running kernel uses it now" is said only once that kernel
has accepted the token.

## Languages and accessibility

Five locales ship with a parity gate (a missing key in one catalog fails
the build): **English, German, Spanish, French, Dutch**. The shell carries
the WCAG 2.2 AA lane: keyboard-operable surfaces, focus management, and the
review queue's readable states are pinned by tests.

## What this Mac can do

The desktop app answers one command, `platform_capabilities`, with five
fields: `os_version`, `build_channel` (`direct` or `mas`), `live_activities`,
`siri` and `resident_default`, which is true on both channels and is the menu-bar
setting's default. Both flags are false below macOS 27.3. From 27.3 on
`live_activities` is the answer macOS itself gives, so it is also false when the
person has switched Live Activities off. A version the app cannot read is
reported as `os_version_unreadable`, and then both flags are false. A browser
has neither.

### Folders the person picks

The app reads a folder only after the person picks it in the system's own
folder panel. `pick_folder` opens the panel from the app, never from the page,
and records the choice in the kernel as a grant (`POST /grants`). A closed
panel records nothing. The app keeps its own note of each grant it made, in
`grants` in the app data folder, and acts only on a grant that is both in that
note and still live in the kernel: `held_folders` lists those. A grant another
caller made is shown in the kernel's list and never read by the app. The page
holds no dialog or file permission.

The store import reads a file only inside such a grant. The first time it is
used, the app records the OpenClaw workspace as a grant of its own
(`via: legacy_workspace`); a person who removes that grant has removed the
workspace from the import, and the app does not record it again.

`import_folder` imports a picked folder's text files (direct channel). It
refuses an id that is not a live grant of the app's own (`grant_not_live`),
then runs the bundled kernel binary as a client,
`brain-server --ingest-dir <folder> --progress jsonl`, with only
`AUTH_TOKEN_FILE` and `BIND_PORT` set. That child walks the folder with the
walker `brain ingest-dir` uses and posts each file to the running kernel, so
the server itself never walks the disk. Progress goes to the job row; the
last stdout line lists what was not read (`refused`, at most 1,000 paths,
each with its errno; a link is not followed and reads errno 0).

Before each folder import the app makes one real read: it lists the folder
and reads one byte of one file in it. The result is the folder's light:
`reading` when the read works, `asking` on `EPERM` (1), `blocked` on
`EACCES` (13). Any other error is
`grant_light_unreadable`, never a guess. The light is reported to the kernel
(`POST /grants/{id}/report`) with the paths the walk could not read, and it
is never kept as truth: the next import reads again. A folder that is not
`reading` is not walked. After the person allows it, `approve_folders`
restarts the kernel once (the service posture: `launchctl kickstart -k`, then
a bounded wait until the service answers with the sealed version; the app
posture: stop and start its child), and a second call for the same folders
does nothing. A restart that fails says why, with launchctl's own message
when launchctl refused, and the folders stay waiting.

macOS remembers folder access per app. So when the person chooses the
background service in Settings › How StewardMem runs, the app first calls
`read_folders` (direct channel): it makes the same one read of every
`workspace` and `coding` folder it holds, reports each light, and marks the
folders that are not `reading` for the one restart. Only then does it store
the posture and install the service. A failed read never stops the install.
Choosing the app posture makes no read.

The app changes its background service in five ways: install, reload (a
rerank change rewrites the plist), kickstart (the folder restart), uninstall,
and the repair at launch. They never overlap. Each one waits
until the one before it has finished, including that one's wait for the
service to answer, so the window's start check can no longer bootstrap the
agent in the gap between a reload's bootout and its bootstrap. An install
that then finds the port held still refuses, unless the process listening on
it is the one launchd runs under the app's own label (the listener's pid from
`lsof` equals the pid `launchctl list` shows for
`com.stewardmem.shell.service`); then it says the service is already
installed. An install that finds the agent loaded waits for it to answer with
the sealed version before it says so, and names a service that does not.
Install, reload and kickstart take an answer as the service's only when the
listener's pid is the agent's; another kernel of the same version is named
as holding the port. An install stops the app's own kernel whenever it is
alive, even before it has bound the port. A reload waits up to 30 s for its
bootout; one that outlasts that is reported as stopped, since nothing starts
the agent again. launchd sends SIGKILL 5 s after SIGTERM for this plist. On
SIGTERM the kernel ends every open stream (the job, alert and subscribe
streams, chat and coding answers) so it drains and checkpoints its store
inside that window.

A kernel the app starts itself ends when that app is gone, also after a crash
or a forced quit: the app names itself in `BRAIN_PARENT_PID`, and the kernel
looks twice a second whether it is still that process's child. It then closes
its store as on SIGTERM, within five seconds. When the app is opened again
meanwhile, it waits up to 8 s for a kernel that proves this app's own key and
is not its child, and then starts its own. A kernel that stays longer, such as
one a version before this rule left behind, is used as it is, but the streams
for progress, the folder copy and the system surfaces stay closed. The
background service is never told a parent.

The start check reads `/health` with a 300 ms window and asks a silent port
three times. An answer the window cut off counts as silence. A port that
stays silent is refused as `unanswered`, never as another program; the gate
shows its starting line and reads the status every 2 s for up to 2 minutes.
"Foreign" is kept for a listener that answered as something else. An
install leaves `auth-token` alone when it already holds the token. When the
service was stopped in Settings and the app's own kernel does not start, that
page gives the reason in the start check's words, and the last error beside it.

Every wait for the service is 30 s, or 60 s while reranking is on. A wait
that runs out while `launchctl list` still shows the agent's pid, beside a
last exit of 0 (it never exited) or of our own stop or kickstart (-15, -9),
is `starting`: the kernel is loading (a cold boot of a 4-core VM took 32 to
38 s with reranking on), so it is never a failure and never booted out. A
pid beside an error exit or an abort is a crash loop, not a start. An
install boots its agent out only when it answers with another version or
has exited.

The service plist follows one rule: whenever the app writes a plist whose
bytes differ from the installed file, it reloads the agent (bootout, then
bootstrap), because launchd keeps the definition it loaded. A byte-identical
plist is left alone and launchctl is not called. The repair at launch
applies the rule to every difference, not only a moved app, and refuses a
program outside a StewardMem bundle as before; an install over a loaded
agent applies it instead of rewriting the file silently. This is how an
installed service picks up a key a newer app adds, at the app's next launch.

The service and the app's own kernel get the same twelve environment keys.
The ninth, added on purpose, is `BRAIN_CAPACITY_TARGET=desktop`: without it
the kernel runs the small-device envelope (10,000 documents, a 512 MiB
database, a 512 MiB memory watchdog), refuses writes past it with 507 and
logs an error on every watchdog tick once the reranker loads (620 to 660 MiB
in the VM). The desktop envelope is 50,000 documents, 2 GiB and 1,024 MiB.
The tenth is `BRAIN_PROOF_KEY_FILE`, described under **Who gets the
credential**. An installed service whose plist lacks it, or whose key file is
missing or readable by others, gets a new key and one reload at the app's
next launch. The eleventh is `BRAIN_UMP_KEY_DIR`, the `ump` folder inside that
kernel's own store folder. The app's kernels no longer read an operator key
made by hand in `~/.config/brain-server/ump`. To sign with a key of your own,
make one in the new folder with `brain ump keygen --dir <store folder>/ump`,
then restart the kernel. The twelfth is `BRAIN_EDITION`: `mas` for the App Store
build, `direct` for the direct download. The kernel uses it for the edition and
the ceiling it records with each chat turn. A kernel that is not told, or told
any other word, is recorded as edition `unknown` and names this machine as the
ceiling. The kernel also knows the word `care`, for a kernel an organisation
runs for itself, which no app built here sends; a kernel told `care` is
recorded as `care`, with the organisation's own host as the ceiling. Nothing
enforces the ceiling yet, and nothing signs the word: the kernel takes it as
the statement of whoever started it.

Each run mode keeps its own store (`kernel/` for the app's own kernel,
`service/` for the background service), and grants live in the store. The
app's notes in `grants` are the record of what the person granted: each note
holds the folder, its kind and via, and the grant's id in each store the app
owns. Whenever a kernel the app owns answers (the app's own child in the app
posture, the service this app installed in the service posture), the core
brings that store into line once: it records through `POST /grants` each
noted folder the store has never held, and revokes through
`DELETE /grants/{id}` each folder the person removed under the other mode.
After installing the service, Settings asks for the same step
(`reconcile_folders`); when the install says the service is still starting,
it asks once the kernel answers, reading the status every 2 s for at most
2 minutes. When the app starts its own kernel, `kernel_start` answers after this
step. The switch is then finished, and the folder lists in Settings (**What
StewardMem can read**, **Projects StewardMem may change** and the import) read
again, because each store gives a grant its own id. The copy section reads the
app's own list and needs no second reading. A grant with no note is never moved
or revoked, a store that took a grant back is not given it again, the external
posture is never called, and the core logs grant ids, never paths. A note that
is too large, not UTF-8 or not a canonical folder is skipped and named
(`grant_note_unreadable`). A note written before this (the folder alone) takes
its kind from the grant it names once that grant's store answers. The store
edition has one mode, so nothing moves there.

Settings › Import lists the folders the person picked, with **Add a
folder…** and **Import the folders**. Each import ends with one sentence:
files read (read or empty), not read (refused or failed), and folders that
need the person's OK (`asking` or `blocked`). **Retry those** asks the core
for the one restart, then imports again only the folders that need an OK or
had files not read.

Settings › General › **What StewardMem can read** lists every live grant of
kind `workspace` or `export` (`GET /grants`), with its light, **Remove** and,
on the direct channel, **Add a folder…**. The store edition says: "Importing a
folder and keeping a copy of records as files are available on the direct
download." In the app, one sentence chosen
by the macOS version says what to expect (from 27.3, macOS may offer to limit
StewardMem to folders you choose, and choosing folders is the right answer),
and **Open Privacy & Security** opens that pane through `open_external_url`,
which admits `x-apple.systempreferences:com.apple.preference.security?Privacy`
by its whole text and no other System Settings link. From 27.3 on, one more
sentence names where Live Activities are switched off: System Settings › Menu
Bar › Live Activities, one switch for each app. **Privacy policy** opens
<https://stewardmem.com/privacy> in the browser. Below the list the permission
receipt is shown as it stands (`permission_receipt`): what each process reads,
writes, connects to and asks macOS for. Settings › Advanced › **Projects
StewardMem may change** lists the `coding` grants the same way, with **Add a
project…** (a `coding` grant needs Admin). The store edition has no coding
engine and offers no project: `pick_folder` refuses the kind `coding` there
(`not_in_this_edition`), and this part is shown only while a project from an
earlier build is still in the list. **Remove** calls `revoke_folder`:
the core sends `DELETE /grants/{id}` for that one id and, when the kernel
agrees, marks its note removed; the note goes once no store the app owns
holds the grant.

On the store edition a picked folder must outlive a relaunch, so the app
holds two file entitlements and no others: `files.user-selected.read-write`
and `files.bookmarks.app-scope` (the store lane fails on any other
`com.apple.security.files.*` key). When the person picks a folder there, the
core keeps a security-scoped bookmark of it beside its note
(`grants/<id>.bookmark`, mode 0600). The grant's kind decides what the bookmark
gives: only reading for `workspace` (a folder picked for reading; the file then
starts with `read-only:`), reading and writing for `export` and `coding`. The
folder panel itself always gives reading and writing. So when the pick is over,
also when the kernel refused the folder, the core gives the panel's access back
and starts the bookmark's in its place. macOS counts this access by folder, so
the core stops what it already holds on that folder for a moment and starts it
again.

Each time the kernel starts, the core starts access for every live grant it
made; a bookmark that is missing or no longer resolves to the grant's folder, or
a folder macOS does not open, is refused as `grant_bookmark_stale` and logged,
never used. A bookmark kept by an older version still starts. For `export` and
`coding` it gives what it gave. For `workspace` it could also write: the core
starts it once, keeps a read-only bookmark in its place and starts that one.
**Remove** deletes the bookmark with the note and stops the access. The kit carries this as five operations:
`bookmark.store`, `bookmark.resolve`, `access.start`, `access.stop` and
`access.give_back`. Importing a folder and adding a project stay on the direct
download, so today the store edition's screens ask for no folder to keep.

The read-only mark has a limit. The app and its kernel share one sandbox, so a
folder is read-only only while nothing in the app holds a wider access to it.
Nothing in the store edition refuses two grants of different kinds on one
folder, or on a folder and one inside it. macOS then allows whatever either of
them allows. A folder picked for reading that is also a project can be changed.
A project inside it can be changed, and the rest of it cannot. A project around
it makes all of it changeable. When the project is removed, the folder is
read-only again at once. A single file picked in a panel, such as a PDF, is also
open to the app for writing until the app quits, wherever the file lies.

The app keeps a note of every folder it was handed. When the kernel recorded a
folder and the note cannot be written, the app takes the folder back. When the
kernel does not take it back either, the refusal names it:
`grant_left: id <id>, reason <code>`.

The direct download has no sandbox. macOS does not enforce the mark there, and
**What StewardMem can read** says so.

### A copy of the records as files

`mirror_choose` (direct channel) opens the same folder panel and records the
choice as a grant of kind `export`. One `export` grant is live at a time:
choosing another folder records the new grant first, then removes the files
StewardMem wrote in the first folder, then revokes the first grant; when the
first cannot be left, the new grant is taken back. When the kernel does not take
it back either, the refusal names the access that was left behind and why the
folder was not used (`mirror_grant_left: id <id>, reason <code>`); the grant
stays under **What StewardMem can read**, where **Remove** ends it. The app's
list of what it wrote is `mirror_index.json` in the app data folder (mode 0600, rewritten
whole beside itself and renamed into place). A file is removed only when it
is in that list, lies inside the folder with no linked part on the way, and
is a regular file; anything else is left and counted. A folder that is
imported, or that holds or sits inside an imported folder, is never the copy
(`mirror_folder_imported`), and a folder import refuses a folder that holds
the copy the same way: nothing in the copy is read back into memory.
`mirror_status` answers the folder and the number of files.

A sync pages `GET /ump/manifest` (1,000 ids a page, the cursor must move
forward) and compares each record's stamp with the one in the list. A record
that is new or changed, and a file whose size or modified time is not what
the app wrote (the person edited or removed it), is fetched again with
`GET /ump/file/{id}`, at most four in flight. Each file is written as
`<name>.tmp` beside its final name with mode 0600 (the person's alone),
flushed, then renamed into place; a file whose mode was widened is written
again at the next sync. The list
is saved every 1,024 files and at the end, so a crash leaves a whole list
that names only files that are in place. A record over 1 MiB is refused
(`mirror_file_too_large`) and counted, never cut. A name the kernel sends
must be `<slug>-<id>.md`; anything else is `mirror_file_invalid`. A record
that left the manifest has its file unlinked by the same rules as above,
never moved to the Trash: the record was erased on purpose. The
sync runs only while the `export` grant named in the list is live
(`grant_not_live`), reports on the job ledger as kind `mirror`, and the
mirror code opens no file in the folder for reading: it reads sizes and
times only. It makes no Spotlight call: the system's own Markdown importer
indexes the files where they lie. It writes no extended attribute, so no
Finder tag; macOS itself marks every new file with `com.apple.provenance`.

Once the kernel is ready and a copy is kept, the app follows
`GET /ump/subscribe` and syncs at launch, two seconds after the first
change in a burst (the burst is one sync), at once on every reconnect of
that stream (a dropped event is healed by the manifest), and once an hour.
A record that expires is no event on that stream. The app asks for the manifest
with `expiry=true`, takes the earliest `next_expiry` of the pages, and waits for
that one moment by the wall clock, so a Mac that slept past it syncs when it
wakes; macOS may fire the timer up to a minute late to save power. With nothing
that expires there is no timer. The stream reconnects after one second, doubling
to thirty; a `revoked` frame ends it. After a restart on another port the copy goes on with the kernel
that runs now and syncs at once, and after a new token as soon as the kernel
accepts it (**What StewardMem is doing**). After every sync, also one with
nothing to write, the page is told (`mirror://synced`) and its "last synced"
line follows. Once the copy is stopped, the loop ends at its next wake.

Both bundles declare Markdown (`net.daringfireball.markdown`, `.md`) with
the role Viewer and the rank Alternate: StewardMem is offered under Open
With and never asks to be the default. A file opened with the app is
looked up in `mirror_index.json`; a file of the copy opens its record (the
`stewardmem://record/<id>` path), and any other file opens nothing
(`mirror_file_unknown`). The app never reads the file it was handed.

Settings › General › **Keep a copy of my records as files** shows the
folder and one line: the number of files, the time of the last sync, and
how many records were not shown (the manifest's `withheld`). Two sentences
come before **Choose folder…**: that any app the person allows can read the
files and Spotlight indexes their text, and that a file changed there is
put back at the next sync. **Stop keeping a copy** (`mirror_stop`) removes
the files StewardMem wrote, revokes the grant and says how many it
removed and how many it left. The section refreshes when a `mirror` job
finishes. The store edition shows one line instead: "Keeping a copy of records
as files is available on the direct download."

### Siri & Spotlight

Settings > General > Siri & Spotlight has four switches and a line that says
how many records are in Spotlight, or that Spotlight is full and shows titles
only. **Let Shortcuts and Siri use StewardMem** and **Let Spotlight find my
records** start on; **Let Spotlight search the text of my records** and **Full
answers in Shortcuts and Siri** start off. `surface_status` reads them and
`surface_set` writes them, to `surface.json` in the app data folder. A switch
that could not be turned goes back, and the reason is named. While an old
credential is not withdrawn yet (`owed`), a line under the switches says so.

With **Let Shortcuts and Siri use StewardMem** off the core mints no first
credential and hands the kit none (`surface.off`), and **Full answers** counts
as off. An action that would find or save says that it is turned off
(`surface_off`); opening StewardMem, a record or a search still works, because
those only open the app. Spotlight has its own switch and goes on without the
actions: it then reads titles with a credential of its own.

### The system surfaces' credential

Spotlight, Shortcuts and Siri reach the kernel with credentials of their own,
never the app's. Each store has its own, in that store's folder: `kernel/` for
the kernel the app runs, `service/` for the background service, whose folder
and credentials go together when its data is removed. The first time a kernel is
ready on a store without one, the core runs the bundled
`brain-server --principal-grant` once, and names with `--db` the store that
kernel serves: `kernel/brain.db`, or the `BRAIN_DB_PATH` in the background
service's plist. The grant is a roster principal, `stewardmem-surface-` and
sixteen random hex digits, role `surface`, admitted to `/health`,
`/ump/recall`, `/ump/memory/{id}` and `/ump/remember` and nothing else. Its
token is written to a file with that name, mode 0600, and its roster row and
audit row land in one transaction. A file that exists is never minted again,
so going from one store to the other and back mints once for each. With a
kernel this app did not start, the core cannot name the store
(`surface_store_unknown`) and runs nothing; a token file that is not the
person's alone, or that cannot be read, is `surface_token_unreadable`.

When the store changes, the kit first forgets what it held
(`surface.forget`). It is then told the credentials of the new store and the
one key that proves that store's kernel. The other store's kernel cannot prove
itself with that key, so it is sent nothing. The Spotlight index asks the same
way.

An earlier build kept one credential for both stores in the app data folder
(`surface.token`). The core asks each store whether it accepts that file, with
`brain-server --principal-holds`, which reads the store and changes nothing;
the token is sent to no port. The store that accepts it keeps the file. A file
no store accepts is deleted, and one that no store could be asked about stays
where it is, unused, until the next launch.

That credential reads titles, dates and topics, and no text. A second one reads
text, and exists only while **Full answers in Shortcuts and Siri** or **Let
Spotlight search the text of my records** is on. `surface_set` mints or revokes
it: `--principal-grant` with the role
`surface-text`, `--manages loopback` (the owner stamp of the person's own
records), and the two read routes `/ump/recall` and `/ump/memory/{id}`; when
both settings are off, `--principal-revoke`, and the file is deleted. Each act
is one transaction with its audit row. A revoked name never works again, so
every grant has a new name, `stewardmem-surface-text-` and sixteen random hex
digits, and the token file is named after it. A `surface.json` that cannot be
read counts as both text settings off.

With the actions off and **Let Spotlight find my records** on, a third one,
`stewardmem-surface-index-`, admitted to `/ump/memory/{id}` alone, reads the
titles for the index. Turning the actions on again replaces it.

A credential no setting wants is withdrawn in both stores. Its file is replaced
by an empty one that ends in `.leaving`, so no usable token is left, and the
revoke runs at once in the store the running kernel serves. In the other store
it runs the next time the app starts on that store. A revoke that fails
(`surface_text_not_revoked`) is tried again then. Until it is done Settings
says so.

The Swift kit asks the kernel itself, over loopback, when the system wants a
record. The core hands it the port, the first credential and the key
(`surface.configure`) once both are known, and only for a kernel whose store
it can name; before that every question is `surface_kernel_down`. When a kernel
the app started ends by itself, or the app stops it or the background service on
purpose, the core has the kit forget the port, both credentials and the key that
proves the kernel (`surface.forget`), and every question is
`surface_kernel_down` again until a kernel answers and they are handed over
anew. What the person turned off stays off. An action that is already running
keeps what it was given until it ends, and still asks for a proof before each
request. The kit
follows no redirect, uses no proxy, reads at most 1 MiB and waits at most ten
seconds. A record is a `RecordEntity`: the kernel's row id, the title (a record
without one shows its topics), up to five topics and a date.

Shortcuts and Siri have six actions: open StewardMem, open a record, find a
note, save a note, search in StewardMem (macOS 27) and add a dated journal entry
(macOS 26). Three of them need no setup and have a phrase: "Find my note in
StewardMem", "Save this to StewardMem" and "Open StewardMem", in the app's five
languages (`shell-macos/AppShortcuts.xcstrings`). Every other word of the actions
is in `shell-macos/Localizable.xcstrings`. A word without a translation stops the
stage and `verify` (`native_words_missing`). `extension.mjs place` trains the
phrases for the edition's own identifier, and the `siri` gate refuses an app whose
phrases are not trained (`native_phrases_untrained`). The picker of Open Record
suggests the ten newest records of the past year that are in the Spotlight index.
With the index off it suggests nothing. A
shortcut or Siri asks for the Mac to be unlocked before it reads or saves a
record. A find answers with the title; with **Full answers in Shortcuts and Siri** on, the core also
hands the kit the text credential, and the answer adds at most the first 200
characters of the person's own record. Whoever asks through Siri sends the question
and the titles in the answer to Apple, also with **Full answers** off; with it on,
those first characters go too. That covers notes saved through Siri and Shortcuts:
once approved, such a note is the person's own record like any other, because an
approved record belongs to who approved it. Everything saved goes to the review
queue (`POST /ump/remember`): text, a link or a plain text file, together at
most 10,000 characters. While the kernel starts, an action waits up to ten
seconds and then says so.

Topics come from the on-device model. After a record is saved or approved the
kernel sends its first 2,000 characters to `brain-afm` once (`tag`, on the
on-device tier only) and keeps the answer in `record_topics`. A refusal is
`topics_unavailable`; it is not tried again and the record has no topics. The
answer is kept only if the record still holds the text that was sent.
Files imported in bulk are not tagged.

### Records in Spotlight

`shell/src-tauri/src/spotlight.rs` keeps this Mac's Spotlight index equal to
the current records. It lists them the way the folder copy does (`GET
/ump/manifest`, with the app's own credential), reads each new or changed one
with the first system credential of that store, and hands the kit its title, topics and date
(`index.record`). A record that is no longer current is taken out
(`index.remove`). It runs at launch, two seconds after a change, after the next
record expired (as the folder copy does), and every hour. A new record without
topics is read once more after a minute, because the topics arrive after the
save. Every record is written again after three
weeks, before Spotlight drops it, or when macOS asks for it.

With **Let Spotlight search the text of my records** on, the text credential
adds the first 8 KiB of the text of the person's own records; text the kernel
withholds is never indexed. Turning it off empties the index before anything
else is written. With **Let Spotlight find my records** off the index is
emptied and stays empty. Emptying needs no kernel, and it happens even when the
text credential could not be revoked; `surface_set` then still answers with the
revoke's failure. A run that is under way looks at the settings before every
record and stops when they have changed. A start waits for a run only when the
index may hold more than the settings allow, so a new choice is saved at once.

`spotlight_index.json` in the app data folder (mode 0600) holds the row ids
and stamps that were written, no titles. The ids a run is about to write, and
whether text goes with them, are saved there first, so a run that was cut short
is cleaned up by the next one. When the kernel starts again with another port
or token, the index and the kit follow it. When macOS says the app's quota is
used up (`spotlight_quota`), text makes way for titles first; if titles do not
fit either, the index keeps what it has until a record leaves. The capability
receipt then names `spotlight_quota`.

### The native kit

Some macOS frameworks can only be called from Swift. The app reaches them
through one small Swift library, `shell-macos/Sources/ShellNativeKit`, and one
Rust crate, `shell/native`. Text goes in and text comes out, both as JSON with a
size limit, and the crate's only `unsafe` code is `shell/native/src/ffi.rs`.

On a Mac the app does not build until the kit is staged:

```sh
node shell/scripts/native.mjs stage    # compile the kit, write its record
node shell/scripts/native.mjs verify   # the staged kit matches this tree
```

With an SDK older than macOS 27.3 the stage picks a stand-in that answers
`needs_macos_27_3`. `NATIVE_PROVENANCE.json`, beside the staged files, records
which one was staged, the SDK, every library the kit links, and a hash per
source and per staged file. Frameworks that are newer than the oldest macOS the
app supports must be linked weakly, or the stage refuses.

`node shell/scripts/extension.mjs wrap` turns a built executable into an app
extension, and `place` copies every staged extension into the app and signs it
with a sandbox. One extension is built from this tree, `StewardMemJobs`
(`shell-macos/Sources/JobsWidget`): on macOS 27.3 it draws the status of a
running job in the menu bar, from a phase word and two counts, and a click
opens `stewardmem://job/<id>`. `extension.mjs jobs <app>` builds it from this
tree and wraps it for that app: the edition, the version and the build number
come from the app's own `Info.plist` (`extension_channel_unknown` for another
app), the words from the five catalogs in `shell/src/lib/i18n`. It refuses an
executable that does not start in `NSExtensionMain`, where every extension Xcode
builds starts (`extension_entry_missing`). `place` clears the quarantine flag
before it signs. It also copies what the system reads to know the app's actions,
`Metadata.appintents` and the phrases per language, into the app's `Resources`;
without them no action exists. Every lane runs `jobs` and then `place` after the
build and seals the app again afterwards. The two bundle jobs in CI select the
Xcode that has the macOS 27.3 SDK, because an older one has no ActivityKit for
the Mac. The extension has no provisioning profile of its own; whether the App
Store asks for one is not known yet.

`node shell/scripts/native.mjs siri <app>` is the release gate for the actions:
each one must be named in the app's metadata, and Apple's
`sirimetadataanalyzer` must finish with no findings (`siri_findings`). Both
release lanes run it on the signed app, and `sidecar.mjs verify` checks the
names in every bundle.

Both release lanes build the page in `shell/build-app`, so the folder a service
serves is left alone.

`shell/src-tauri/privacy/permission-receipt.json` lists, for each process the
app ships, what it reads, what it writes, where it connects and which privacy
permissions it uses. A process without a row fails the unit pins. Its
`required_reason_api` lists are the codes that process's uses need in the App
Store edition, the only edition that carries privacy manifests. Each bundle
that holds a binary carries its own: the app's is
`shell/src-tauri/privacy/PrivacyInfo.xcprivacy`, and brain-afm's helper app,
`Contents/Helpers/brain-afm.app`, gets
`shell/src-tauri/privacy/brain-afm/PrivacyInfo.xcprivacy` from
`scripts/release-app-store.sh`. Each manifest declares exactly the codes of the
processes in its bundle. `StewardMemJobs` uses none, so it carries no manifest.

`node shell/scripts/privacy-manifest.mjs scan --bundle <app>` checks that against
the programs themselves, and the App Store lane runs it on the signed app. It
reads what each program imports and the names written in it, and compares them
with Apple's list of required-reason APIs
(`shell/src-tauri/privacy/required-reason-symbols.json`). A use that the bundle's
manifest does not declare is refused (`privacy_manifest_undeclared`), and so are
a declared category that no program uses (`privacy_manifest_unused`), a code
Apple does not give for that category (`privacy_manifest_reason_unknown`), a
program or manifest it cannot read (`privacy_manifest_unreadable`) and a bundle
without a program (`privacy_manifest_no_binaries`). Four names have no fitting
reason, because the program links them and never does what the reason is about;
the table lists each one with the program and why, and the scan prints them.

### Each program's signature

The app carries more programs than the one that draws its window: the kernel,
`shell-talk`, `shell-vision`, `brain-afm` and, in the direct edition, `gjc`.
Before the app runs one of them, or gives the kernel to launchd, it asks macOS
about that file's signature (`shell/src-tauri/src/signature.rs`, the kit's
`signature.check`). The program runs when the signature is unbroken, leads to
Apple, names that program and carries the team of the app that is running. No
kind of certificate is listed. A build signed with a Developer ID was seen to
pass; an App Store, TestFlight or Apple Development build is expected to pass by
the same rule, and none has been tried yet.

The kernel is asked about at every start, before anything is written, and
before the background service is installed, reloaded, restarted or repaired.
Any other program the app runs is asked about at its first use. The kernel
starts `brain-afm`, `shell-vision` and `gjc` itself, so once it answers, the
app asks about every program it carries.

A refusal is `sidecar_signature_mismatch`, or `sidecar_signature_unreadable`
when macOS could not read the file. The app names the program and says to
install StewardMem again; it removes and repairs nothing. A refused kernel does
not start. A refused program that the kernel starts is reported, not stopped.

An app that no team signed, such as a local build, has nothing to compare with
and starts everything as before. The app reads that from its own signature,
never from a file. Three things are not noticed: another build signed by the
same team, a file changed between the question and the start, and a kernel that
launchd starts at login while the app is closed.

Apple's Enhanced Security keys can make a program harder to attack, and can make
it slower. No program of the app carries them today. The App Store lane gives a
program these keys only after it was measured with and without them, and refuses
a build that says otherwise (`enhanced_security_unmeasured`). The bounds and the
rows are in [the measurements](MACOS_27_ENHANCED_SECURITY_EVIDENCE.md).

### The hosts the app downloads from

Both editions download the search model `minishlab/potion-retrieval-32M` from
`huggingface.co`, once and only after a yes: about 131 MB. On a Mac without the
whole model the app starts its kernel with `BRAIN_MODEL_DOWNLOAD=off` and asks
when it is open. Until the yes, search uses words only and a save is refused with
the reason. **Not now** leaves the button in Settings. The yes is kept in
`search-model-v1.json` beside the other choices, and the kernel, or the background
service, starts again once without the switch. A Mac that has the model whole is
not asked, and a kernel the app does not own is never asked for or changed.
Settings shows "Downloading" and "one time" meanwhile.
The app answers with Apple's own model and downloads no chat model. When an
operator sets another one for the background service, `brain-afm` fetches it from
`huggingface.co` too.

The direct edition also gets its updates from `github.com`, and, when the person
turns it on, the model behind better search ranking from `huggingface.co`. From
macOS 27.4 a download fails when the server leaves out a certificate that macOS
used to fetch by itself. So the direct edition's release script reads the
certificates both hosts send and publishes nothing while one is missing
(`tls_chain_incomplete`). The configuration of the App Store edition names no
host outside this Mac; the search model is its one download.

## The menu bar and `stewardmem://` links

The desktop app has a menu-bar item with four entries: **Show StewardMem**, a
status line (the running import, reindex or coding run as "Import · Adding
records: 12 of 40", or **No activity**), **Settings…** and **Quit**. All four are
in the language the page shows, from the same catalogs. So is every entry StewardMem
puts in the menu at the top of the screen. Closing the window
hides it and leaves StewardMem in the menu bar; **Show** or a click on the Dock
icon brings it back. Settings → General → **Keep in the menu bar** turns this
off, and then closing the window quits. In the App Store edition the first close
says once: "StewardMem stays in the menu bar. Quit to stop it." Quit reads
**Quit and Stop Memory** when the app started the memory itself, and **Quit
(Memory Keeps Running)** when the memory runs as a background service or was
already running. In the direct edition a second launch hands its arguments to
the running app and exits.

The app opens five kinds of link:

| Link | Opens |
|---|---|
| `stewardmem://record/<id>` | one memory; the id is 1 to 19 digits |
| `stewardmem://recall?q=<text>` | Memory, searching for the text |
| `stewardmem://job/<id>` | the chat; the id is the job's, 36 characters |
| `stewardmem://settings/<section>` | Settings at that section; an unknown section opens Settings |
| `stewardmem://capture?text=<text>` | the chat, with the text in the composer; nothing is sent |

Text is at most 480 bytes once decoded, and a whole link at most 2,048 bytes.
The app's Rust core parses the link and refuses anything else with a code:
`deep_link_too_long`, `deep_link_scheme_refused`, `deep_link_host_refused`,
`deep_link_id_invalid`, `deep_link_query_invalid`, `deep_link_query_too_long`
or `deep_link_capture_empty`. The page receives only the parsed value, and it
holds no permission over the menu-bar item.

## What StewardMem is doing

Under the chat composer, and in Settings → Import, one status line names the
newest job and its state, or its phase and count while it runs: "Import ·
Adding records: 12 of 40", "Reindex · Completed". The kernel names a phase with
one English word; the app says each it knows in the reader's language
(`jobs.phase.*` in the catalogs) and any other as "Working". In the desktop app the app's core
follows the kernel's job stream (`GET /jobs/events`) and passes each change to
the page. When the stream closes the core opens it again after 1, 2, 4 and
8 s, then every 10 s, back to 1 s once the kernel admits it, and at once
after the rerank switch or a folder restart. It stops after two minutes in
which `/health` never answered, or at once on a refused bearer or a bad
frame; then a second line names why (`job_stream_unauthorized`, for
example). A refusal holds until the streams start anew. After a token is saved,
rotated or healed the core asks the kernel once a second, at most twelve times,
whether it accepts that token, because the kernel looks at its token file every
five seconds. Then it ends every stream and opens them again. The page hears
that a token was saved only after that answer; then it drops the bearer it held
and reads everything again. A repair waits while a token is being saved, and
never takes a token from a file older than the one a person saved
(`older_than_saved`). Before every reconnect, and before each timed sync of the records
mirror and the Spotlight index, the core checks who holds the port: in the
service posture the listener's pid must be the agent's pid in `launchctl
list`, in the app posture the app's own child; an external kernel is the
user's own choice. Nothing is sent to any other listener, and one that
passes this check must still prove itself (**Who gets the credential**).
Install,
uninstall, a posture change and any stop of the app's own kernel end every
stream at once; they come back from the next start or status that answers.
Stopping the background service starts the app's own kernel. In a browser the line shows what
`GET /jobs` answered when the page opened. An import started from Settings is
a job of its own, and a run past its five-minute limit is cancelled.

On macOS 27.3 and later a running import, reindex or coding run also shows in
the menu bar as a Live Activity: a phase word, two counts and whether it waits
for you, never text from a record. The rules are in
`shell/src-tauri/src/activity.rs`:

- One job at a time. The newest running job takes the place and keeps it until
  it ends; then the newest job still running takes it.
- It starts only while the window is visible, and moves at most once a second.
- When the job stream opens again the core asks the kernel for the job it shows
  (`GET /jobs/<id>`). A running job keeps its activity, and a job that ended or
  is gone ends it. At launch the same question ends what an earlier run left in
  the menu bar.
- Only a job that waits for your approval alerts, once, with the kind of job and
  "Waiting for approval" in the language of the system.
- A finished job stays for 15 minutes and a failed one for 30, each with its
  last counts; a new job takes their place. A cancelled job, or one the kernel
  no longer knows, goes at once.
- What it shows is good for 90 seconds. A job can be quiet for longer, so after
  70 seconds without news the core asks the kernel for it again and renews the
  90 seconds. When the app no longer renews it, the menu bar says "No recent
  update" and shows no count. When the kernel is silent for two minutes the
  activity ends.
- Quitting ends it, also when the memory keeps running as a background service.
- A start that macOS refuses is tried once for each job. With Live Activities
  switched off in System Settings nothing is tried and no error shows.

The status line of the menu-bar item carries the same job on every version of
macOS, also while the window is hidden. Below 27.3, or with Live Activities
switched off, the Dock icon also shows a badge with the number of unfinished
imports, reindexes and coding runs. A sync the app runs by itself is in neither.

## Who gets the credential

The app sends the kernel's credential only to a kernel that has just proved it
is one this app started. The app gives its own kernels a second secret:
`proof-key`, 64 random hexadecimal digits in a file only the person can read,
one in `kernel/` and one in `service/`. The kernel reads it from the path in
`BRAIN_PROOF_KEY_FILE`. It is never logged and never sent.

`GET /proof?nonce=<64 hexadecimal digits>` needs no credential and answers
with an HMAC-SHA256 over the port and the nonce. The port is part of it, so a
program on the kernel's port cannot pass the question on to the real kernel on
another port. Who asks, and when:

| Client | The proof |
| --- | --- |
| Job stream, the menu bar's question about its job, records mirror, Spotlight index, folder grants, import progress, wire diagnosis, credential repair, the store edition's search for its own kernel, Siri and Shortcuts | on the same connection, right before the request that carries the credential |
| The page, chat and coding runs included | `kernel_proven`, right before each request, also while no token is stored; the page is handed the token (`kernel_token`) only after a proof |
| The folder import (`brain-server --ingest-dir`) | right before each file |

Nothing is remembered between requests: another program can take the port
between two of them without any request failing. The app's own Rust code opens its
connections itself, so it always asks for the proof and sends the credential on
the same one. The page cannot: the web view opens and picks the connection for
each request, and the page has no say in which. The kernel's folder import opens
one connection for the proof and another for the file. In those two a program that
takes the port in the moment between them could still receive that one request.
Siri and Shortcuts open one connection for each request, prove the kernel on it
and send the request on that same one; one that closes after the proof is never
replaced.

A kernel that gives no proof gets nothing. The page names it (`unproven`), the
core's clients treat it as a kernel that is not there, and at start the app
asks how StewardMem should run, with the running kernel preselected. A kernel
the person runs themself is their own choice (**How StewardMem runs** ›
external): it is asked for no proof and gets the credential as before. Siri
and Shortcuts are given none in that mode, because the app cannot name that
kernel's store. The core never hands them a credential without a key to prove
the kernel with, and hands both over again after each start and each finished
install of the background service.

When a kernel the app started ends by itself, the core sees it within a fifth of
a second, takes the credential back from Siri and Shortcuts, and tells the page
once. If the kit cannot be told, that is logged and the page is told all the same.
A start that came in between keeps what it handed over. The page drops the credential from its memory,
shows **The local kernel stopped** with how it ended, and sends nothing until a
kernel is started or found again with **Retry**. What was on the page stays there
behind that screen, hidden and out of reach of the keyboard and a screen reader, so
text typed and not yet sent is there again after **Retry**; Talk and reading aloud
stop. A stop on purpose shows no such screen (quitting, changing how StewardMem
runs, or the restart after a setting that needs one), but it takes the credential
back from Siri and Shortcuts all the same: when the next start fails, they hold
none. They get it again each time the job stream opens. The app does not watch a kernel it did not start itself, the background
service included; there the proof before each request holds the credential back.

The App Store edition's kernel has three ports of its own (18765, 28765,
38765). At start, a program on one of them that gives no proof is passed over,
whatever version it says it is, and the kernel starts on the next free port. A
kernel left over from an earlier launch does give a proof: the start waits up
to 8 seconds for it to leave, because two kernels must not share one store.

When no token is stored, a listener that gives no proof is still reported as
`unproven`, not as a missing token.

## The terminal

The **Terminal** button in the chat composer opens a pane at the right edge of
the desktop app's window; the pane's close button, Escape, or the button again
closes it. The side chat uses the same pane, so opening one closes the other. A
program keeps running while the pane is closed, and its output is there when
the pane opens again. The terminal runs one of the programs inside the app and
shows what it prints, line by line. There are two:
**Bundled kernel version** (`brain-server --version`) and **Talk language**
(`shell-talk status --locale <language>`). The text field is the language, or,
while a program runs, one line for it to read; it is never run as a command,
and nothing outside the app runs. A line of JSON shows as its fields, one per
line. A line over 1 MiB is left out and named (`term_line_over_cap`), a program
that ends on a signal is named with the signal and what to do next
(`term_child_dead`), and an unknown program is refused (`term_command_unknown`).
The program gets none of the app's environment.

## What the shell never does

- No business logic: a decision lives in the kernel or it does not exist.
- No second raw-fetch path: reads go through the generated typed client;
  only the chat spine streams. The desktop app's core holds the job stream;
  the page still streams only the chat.
- No command line: the terminal runs only the programs inside the app, each
  with its own fixed arguments.
- No unbounded input from the page: the core classifies an answer of at most
  4 MiB (`exchange_too_large`) and draws at most 64 icons in one call
  (`too_many_names`).
- No silent fallback: when the kernel refuses, the surface shows the
  refusal, never a queue that quietly emptied. A refusal from the app's own
  core is shown by its name and figures, such as
  `exchange_too_large: bytes 4194305, max 4194304`.
- No offline content presented as live: cached metadata is named as cached,
  with its age.

## Testing

The Playwright lanes in `shell/e2e/` cover the shell end to end against a real
kernel: the chat spine, decisions, `stewardmem://` links, folders, the import
posture, jobs, the copy as files, the palette, sessions, the system surfaces,
Today, the trace viewer, and the WebKit engine. `pnpm test` runs the unit pins;
`pnpm test:e2e` runs the lanes.

Four tests hold that text from outside stays text. A capture link that carries
markup fills the composer with those characters and runs nothing. A diagram
whose label carries `onclick`, or whose link is `javascript:`, is drawn without
either, also when the diagram asks for looser settings. A drawn diagram keeps
the bold text in its labels and nothing that loads from outside: no image, no
SVG reference, no CSS url. And the policy built into the page names the same
sources as the app's own, in both editions, apart from the app's own bridge.

`scripts/witness-macos.sh` starts the clean macOS 27.3 virtual machine the
system features are checked on and prints its address; `check` also confirms
its version over SSH, and `stop` shuts it down.
