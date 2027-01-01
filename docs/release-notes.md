# Release notes

Per version, what changed for the person using StewardMem. The full record,
with the engineering detail and every commit, is in
[CHANGELOG.md](./CHANGELOG.md).

## v1.29.61 (2027-01-01)

True answers keep their source in a long chat.

**Before you upgrade.** Nothing to do. The store keeps its format.

### Added

- **The App Store edition asks before Apple's cloud answers.** When a chat is too
  long for your Mac, it asks first and says what would be sent. Nothing goes to
  Apple's Private Cloud Compute until you allow it. The direct download does not
  use that cloud.

### Bug fixes

- **True answers keep their source in a long chat.** From about the third question
  in one chat, a correct answer could be shown as "No answer from your memory".
- **The first question starts its own chat.** After the app opened, it went into one
  shared chat with older questions you could not see.
- **Long chats that still fit are no longer refused.**
- **A Mac without Apple Intelligence gets the right message.** The app blamed your
  language.

### Known limits

- A short follow-up late in a long chat can still be taken to be about something
  else.
- An answer in other words than your record can be marked as partly grounded.
- The limits listed under v1.29.59 still hold.

## v1.29.60 (2026-12-31)

Clean answers in the chat.

**Before you upgrade.** Nothing to do. The store keeps its format.

### Changed

- **An answer is only the answer.** The words "not found word for word" are gone
  from the chat. A sentence StewardMem did not find in your memory is still shown
  dimmed, and the line under the answer says what that means.

### Bug fixes

- **A copied answer is clean.** It pastes as one paragraph, without a label in
  between.

### Security fixes

- **A prepared diagram can no longer use up the app's memory.** A diagram of more
  than 50,000 characters is refused with a message.

### Known limits

- Without the label an answer is not more accurate. A dimmed sentence can be
  true, because StewardMem compares words, not meaning.
- The limits listed under v1.29.59 still hold.

## v1.29.59 (2026-12-31)

No change without a log row, and fewer false marks.

**Before you upgrade.** The store keeps its format. A script that saves or
deletes can now get the answer `503 audit_key_unavailable`; see below.

### Bug fixes

- **No change without a log row.** While the key of the audit log cannot be
  read, StewardMem answers questions but refuses to save, approve or delete. The
  message says what to put back.
- **Fewer false marks.** Sentences that are in your memory were marked as
  "unsupported", mostly with the local model. Short sentences are found now, and
  what memory says after a sentence counts against it only when it takes the
  sentence back.
- **Ending a client is one step.** A client registered on the same domain at
  that very moment could lose its records too. That cannot happen any more.

### Changed

- **The mark says what was checked.** It now reads "not found word for word". A
  marked sentence can still be true.

### Known limits

- A sentence in other words than your memory uses is still marked.
- The limits listed under v1.29.58 still hold.

## v1.29.58 (2026-12-29)

A check on saved chats, and changes that wait their turn.

**Before you upgrade.** The store keeps its format. A script that ends clients
can now get the answer `409 client_domain_shared`; see below.

### New

- **A check on saved chats.** Every question and answer leaves a fingerprint in
  the audit log, never the text. `GET /ump/audit/verify` says whether a saved
  chat was changed or taken away afterwards. It covers chats from this version
  on.

### Bug fixes

- **Deleting, erasing and other changes wait their turn** when something else is
  being written at that moment. They were refused at once before.
- **Marking a record as replaced** no longer reports success when nothing was
  recorded.

### Security fixes

- **A client is ended only when its domain is its own.** When another client
  uses the domain, or used it before, or the client is on `global`, StewardMem
  refuses and names the others. To do it anyway, name the domain in
  `confirm_domain`, or in `--confirm-domain` on the command line. Every record
  in that domain then goes, whoever it belongs to.

### Known limits

- The app does not show the check on saved chats yet. It runs on request, over
  the API or as an MCP tool.
- The audit log and its key are on the same machine. The check is no proof
  against somebody who has both. It does not cover the sources of an answer.
- The limits listed under v1.29.57 still hold.

## v1.29.57 (2026-12-28)

Siri, Shortcuts and Spotlight, folders you pick yourself, and answers that
say when memory does not back them.

The Mac app now works with Siri, Shortcuts, Spotlight and the menu bar, and
lists every folder it can read. Chat says so when your memory does not back
an answer. Deleting a document or a person no longer takes away what somebody
else also sent, and a security round covered the whole server.

**Before you upgrade.** Make a backup: an older version cannot open the store
once this one has upgraded it. Every file in `~/.config/brain-server/connectors/`
has to be `-rw-------` and must not be empty. Some pending approvals ask for a
fresh review. `brain key prune` now deletes the private half of every signing
key but the newest.

### New

- **Siri, Shortcuts and Spotlight.** Find, open and save notes from Shortcuts
  and Siri, in the app's five languages. Spotlight finds records by title,
  topic and date. A saved note waits in Review. The text of your records stays
  out of Spotlight and out of spoken answers until you turn that on.
- **Folders you pick yourself.** The app imports from a folder, or changes
  one, only after you picked it. The OpenClaw import adds its own workspace
  folder the first time you use it. Settings lists every folder, with a Remove
  button. The direct download can also import a whole folder.
- **A copy of your records as files** (direct download). Markdown files in a
  folder you choose, kept up to date. Any app that may read the folder can
  read them.
- **See what StewardMem is doing.** Imports, reindexes and coding runs show
  their progress in the app and in the menu bar, and a coding run can be
  cancelled. On macOS 27.3 or later a running job is a Live Activity.
- **Talk, Dictate and side chats.** Speak with StewardMem on macOS 27, dictate
  a question, or ask about one answer without changing the main chat.
- **Appearance settings.** Light or dark, a theme, the font and the text size.
- **`stewardmem://` links** open a record, a search or a page of Settings.

### Improvements

- **An answer your memory does not back is no longer shown as one.** Every
  sentence is checked against what was found, and a sentence that turns "not"
  or "before" around does not count as backed.
- **The same question asked twice in one chat gets a fresh answer.** A kept
  answer belongs to one person and one whole chat.
- **Text you type into Add knowledge waits in Review** in the App Store
  edition, and wherever the app cannot tell which edition it is.
- **Every chat message is on record before a model sees it**, as a fingerprint
  and never as text. If the record cannot be written, StewardMem says so and
  asks no model. Send the message again.
- **An answer says when it is not known where it was made**, and no longer
  claims that it was made on your device.
- **The search model is downloaded only after you say yes.** The app says what
  it downloads, how large it is and from where.
- **The Mac app follows the system's look**, and every text a page shows comes
  in all five languages.
- **Review stays honest.** A text that changed elsewhere is not approved
  unread, and the first of two approvals says it waits for the second.

### Bug fixes

- **Deleting one document or person keeps what somebody else also sent**, text
  and graph links alike. A PDF you deleted can be sent again.
- **Erasing a person takes their own chats, work entries, targets and
  check-ins.** Run an earlier erasure again to remove what it left behind.
- **A leftover search vector no longer blocks every new text**, and a store
  with a corrected link starts again.
- **Records marked not exportable stay out of `/export` and parcels.**
- **Long scans and long PDFs** no longer fail in the document helper.
- **Closing the page or pressing Stop ends a running answer.**
- **A failed update check says what went wrong.**
- **Expired and quarantined articles** cannot be approved or published, and
  the public site leaves them out.
- **The Mac installer works on a fresh clone**, and the Docker image builds
  again.
- **`brain` opens only the store it was told to use**, and an unknown flag no
  longer starts the server.
- **Two backups at the same moment** no longer break each other.

### Security fixes

- **Two people who use the same chat name no longer share a chat.** Chats two
  people already shared stay with the person who used the name first.
- **A stored decision run opens only to someone who may read its domain**, and
  a console command acts only on cases of the console's own domain.
- **A server without a token refuses a web page from another site.** An empty
  token setting now stops the start.
- **Hidden links, tags and markers** no longer slip through in text shown to a
  model or a browser, and more phone numbers and addresses are masked.
- **Revoking a token ends its whole refresh family**, and a retired key can no
  longer sign.
- **An import is checked before it is used**, and a store's own schema is not
  trusted.
- **The app checks the signature of each bundled program before it runs**, and
  programs the server starts no longer inherit its credentials.
- **The release build stops on arithmetic overflow again.** Releases 1.29.38
  to 1.29.56 did not have this.

### Known limits

These are true of v1.29.57. They are written here so that nobody has to find
them out from a wrong answer.

- When the model declines to answer, the answer is not marked as a decline
  yet.
- StewardMem does not check first whether your records cover a question, and
  it does not yet answer with a passage from them, word for word, without a
  model.
- A sentence that swaps who did what can still read as backed.
- An answer that your memory does back can still read "Partly grounded". That
  happened with 2 of 21 recorded answers and 3 of 21 fresh ones.
- Review does not show yet which question a waiting text came from.
- The interview has no page yet, and three of its views and the page limits
  of its lists are not built.
- What the care edition answers when no model runs on the organisation's own
  host is not decided.
- Erasing a chat does not clear the model helper's live copy: a new chat under
  the same name can continue it until the helper restarts.
- How far the text of a chat message may go is recorded. Nothing enforces it
  yet.
- While an approved coding change is being applied, a chat message can be
  refused. Send it again.

### Where to read more

- [Features](./features.md) lists what the release does, with these limits
  beside it.
- [The course](./course/README.md) teaches the release in three levels: use,
  operate, verify.
- [When the system says no](./course/l1-operator/04-when-it-says-no.md) names
  every refusal and what to do next, including the new one.
- [The architecture](./architecture.md) describes where a chat message is
  decided and recorded before anything else happens.
