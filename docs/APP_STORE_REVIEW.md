# App Store review notes

This page is for the person who reviews the App Store edition of StewardMem. It
goes through seven clauses of Apple's App Review Guidelines (last updated by
Apple on October 16, 2026, read on 2026-12-24) and says what the app does today.
The direct download is another build; where it can do more, the text says so.

## A first walk through the app

The app needs no account. Its memory is empty at first, and the chat answers
only from that memory, so give it something to remember first.

1. Open the app and read "Start the local kernel?". Press **Continue**.
2. At "Download the search model?" press **Download**. Without the model a new
   record cannot be saved.
3. In Settings, under General, find "Add knowledge". Choose "Pasted text", paste
   a few sentences, one on each line, and press **Add text**. The app answers
   "Saved for your review."
4. In the chat, press "Review queue". Read what waits there and press
   **Approve**: "Approved into memory."
5. Back in the chat, ask about one of those sentences. The answer names the
   record it comes from. A question about anything else is declined, because the
   memory holds nothing on it.

Answers need Apple Intelligence on the Mac. Without it the chat shows the records
it found instead of a written answer.

## 2.4.5 (iii): What runs, and when it stops

Nothing starts at login. This edition installs no login item and no background
service.

Closing the window keeps StewardMem in the menu bar. That is the setting **Keep
in the menu bar** in Settings, under General. It is on until the person turns it
off, and then closing the window quits. The first close says so once:
"StewardMem stays in the menu bar." "Quit to stop it."

The menu-bar item ends with "Quit and Stop Memory". It stops the app and its
memory service, the program `brain-server` inside the app. The memory service
also ends by itself when the app is gone.

The memory service listens on this Mac only (127.0.0.1). It hands out records
only for a request that carries a secret word. The app makes that word itself,
keeps it in the login keychain and in one file in its container that no other
account can read, and hands it to the memory service. **New token** in Settings
has the app make another one. No screen takes a word from outside. The app's page
and its Siri and Shortcuts actions forget it when the memory service stops by
itself, and get it back only after a new start has proved itself.

## 2.5.2: The container, picked folders and code

The app and every program in it run in the App Sandbox. The records, the
settings, the log and the search model are in the app's container.

A folder outside the container is reached only after the person picks it in
macOS's own Open panel. No place in this edition asks for a folder to keep. It
carries no coding engine, so it offers no project. A project picked in an earlier
build of this edition stays listed under **Projects StewardMem may change**, in
Settings under Advanced, until the person removes it, and nothing reads or
changes what is in it. The app keeps such a choice as a security-scoped bookmark:
a project's bookmark allows reading and writing in that folder, and the bookmark
of a folder picked only for reading allows only reading. This edition asks for no
such folder today. Once the bookmark is made, the app gives back the wider access
that came with the panel. **Remove** deletes the bookmark and ends the access.
Importing a folder, and keeping a copy of the records as files, are in the
direct download only. A single PDF to remember, or a file with terminal colors,
is picked in the same panel.

The app downloads no code, and updates come through the App Store. It downloads
one set of data files, once and only after the person says yes: the search model
`minishlab/potion-retrieval-32M`, about 131 MB, from huggingface.co. On a Mac
without it, the app asks "Download the search model?" as soon as it is open, with
the size, the host and what the host sees. **Not now** keeps the app usable:
search then uses words only and new records cannot be saved, and Settings keeps
the **Download** button. While it downloads, Settings shows "Downloading", the
model's name and "one time". macOS itself may fetch Apple's language files for speech the first
time Talk is used.

Before the app runs one of its own programs, it asks macOS whether that
program's signature is unbroken and from the team that signed the app. If not,
the program does not start. The memory service starts two programs itself,
`brain-afm` and `shell-vision`; if one of those fails the check, the app says so
and does not stop it. The terminal pane can run two fixed commands of the app's
own programs. What is typed there is never run as a command.

## 2.5.14: What is recorded

**Sound.** The microphone is used for Talk and for Dictation, after macOS has
asked with this sentence: "Talk listens to your question and turns it into text
on this Mac." Talk listens when the person presses "Talk", and shows
"Listening…" while it does. Apple's Speech framework turns the words into text on
this Mac, and the app keeps no sound. Dictation is macOS's own.

**What the person does.** The app keeps the conversations, the list of its jobs
(such as building the search index again) and one line for each act on the
memory. All three are in the container. The conversations are in the sidebar,
where each one can be deleted. A job that runs shows under the chat's text field
and in the menu bar. The lines are on the page "Audit".

The app has no analytics, no advertising and no tracking, and it sends no usage
data or crash reports to us.

## 5.1.1 (i): The privacy policy

The policy is <https://stewardmem.com/privacy>. In the app, the link **Privacy
policy** is in Settings under General, in the section "What StewardMem can read".
The App Store Connect field takes the same address.

## 5.1.1 (iii): Only what is needed

The app asks for no access to all files. It uses the Open panel, and the person
picks. The Siri and Shortcuts actions that find or save a record ask for an
unlocked Mac first.

The same list ships inside the app, as "What each part reads, writes and connects
to" in the section named above. These are its rows for this edition. A row says
what a program can do, also where this edition does not do it yet: it offers no
choice of chat model, so `brain-afm` downloads none and uses Apple's own
on-device model.

| Program | Act | What |
|---|---|---|
| brain-shell | reads | its own settings in the app config folder: consent-v1.json, posture-v1.json, rerank-v1.json, search-model-v1.json, token-v1.json (whether a person set the token, never the token) and appearance |
| brain-shell | reads | the kernel's auth-token in the app data folder, and its permissions |
| brain-shell | reads | the size of brain-server.log in the app data folder, to start a new log when it grows too big |
| brain-shell | reads | the sealed SIDECAR_PROVENANCE.json inside the app |
| brain-shell | reads | the folders the person picked in Settings (folders it may read, and projects it may change), and nothing outside them |
| brain-shell | writes | its own settings in the app config folder, and the size and place of its window |
| brain-shell | writes | the kernel's auth-token and brain-server.log in the app data folder |
| brain-shell | writes | one record per folder grant it made, the OpenClaw workspace or a folder the person picked, in grants in the app data folder |
| brain-shell | writes | one bookmark per folder grant, next to that record, deleted when the grant is removed |
| brain-shell | connects to | its kernel at 127.0.0.1:18765, 28765 or 38765 |
| brain-shell | connects to | 127.0.0.1:8080, to see whether a Signal gateway answers |
| brain-shell | asks macOS for | the keychain, for the kernel's token |
| brain-shell | asks macOS for | the microphone, for Talk and Dictation, after macOS asks |
| brain-shell | asks macOS for | the clipboard, written when the person copies an answer |
| brain-shell | asks macOS for | the files and folders the person picks in an Open panel, and one app-scoped bookmark per picked folder so it stays picked after a relaunch |
| brain-shell | asks macOS for | Spotlight: writes titles, topics and dates to this Mac's system index; text only when Let Spotlight search the text of my records is on |
| brain-shell | asks macOS for | Siri: when Siri is used, the question and the titles it finds go to Apple, also with Full answers off; with Full answers on, the start of a record goes too, also of a note saved through Siri or Shortcuts |
| brain-server | reads | its own store in the data folder the app gives it: brain.db, one brain-\<domain>.db per extra domain, and the copy it makes before it upgrades an old store |
| brain-server | reads | audit-chain.key beside the store |
| brain-server | reads | auth-token in that data folder, and when that file last changed |
| brain-server | reads | the search model, in the Hugging Face cache of this account or, on the store channel, in the data folder |
| brain-server | writes | its own store in the data folder the app gives it: brain.db, one brain-\<domain>.db per extra domain, and the copy it makes before it upgrades an old store |
| brain-server | writes | audit-chain.key beside the store |
| brain-server | writes | the search model, where it is read from |
| brain-server | connects to | listens on the loopback address 127.0.0.1 only |
| brain-server | connects to | huggingface.co, for the search model minishlab/potion-retrieval-32M, until the model is on this Mac, and only after the person says yes |
| brain-afm | reads | the kernel's requests on standard input |
| brain-afm | reads | the chat models the person chose, in the Hugging Face cache |
| brain-afm | reads | the size and date of each model file, to see whether its prepared form is still current |
| brain-afm | reads | the free space on the disk that holds the cache, before it writes a prepared form |
| brain-afm | writes | answers on standard output |
| brain-afm | writes | the chat models, and the prepared form of each, in the Hugging Face cache |
| brain-afm | connects to | huggingface.co, for a chat model that is not yet on this Mac |
| brain-afm | connects to | Apple's Private Cloud Compute, through the system's own model framework, when a conversation is too long for the on-device model and the person allowed it |
| shell-vision | reads | the document, on standard input |
| shell-vision | writes | the recognized text, on standard output |
| shell-talk | reads | the app's stop signal, on standard input |
| shell-talk | reads | an audio file named with --file, which the app never passes |
| shell-talk | writes | what it heard, on standard output |
| shell-talk | asks macOS for | the microphone, for one spoken question at a time |
| shell-talk | asks macOS for | the system's speech recognizer, which downloads its language model once |
| StewardMemJobs | | nothing |

## 5.1.1 (iv): Where each access is switched off

- The microphone: System Settings, under Privacy & Security. Typing works
  without it.
- **Keep in the menu bar**: Settings, under General. On at first.
- **Let Shortcuts and Siri use StewardMem**: Settings, under General, in "Siri &
  Spotlight". On at first. They find a record by its title, and what they save
  waits for the person's review.
- **Let Spotlight find my records**: the same place. On at first. Titles, topics
  and dates go into this Mac's own search index.
- **Let Spotlight search the text of my records**: the same place. Off at first.
- **Full answers in Shortcuts and Siri**: the same place. Off at first.
- A project picked in an earlier build of this edition: **Remove**, in Settings
  under Advanced. This build offers none.
- The status of a job in the menu bar, on macOS 27.3 and later: System Settings ›
  Menu Bar › Live Activities, one switch for each app. The section "What
  StewardMem can read" in Settings names this place.
- **Let Apple answer chats that are too long for this Mac**: the same place, in
  "Private Cloud Compute". Off until the person allows it. See the next section.

The rest of the app works without any of these.

## 5.1.2 (i): What leaves this Mac

Nothing is sent to us. Three things can leave the Mac:

- **A long conversation, to Apple's Private Cloud Compute, after a yes.** On
  macOS 27 and later, a conversation can get too long for the on-device model.
  The first time that happens the chat asks "This chat is too long for this Mac",
  and says what would be sent, and to whom: "Apple's Private Cloud Compute can
  answer it. Your question and the memory passages that go with it are then sent
  to Apple." With **Allow** the app sends the question, the records that go with
  it and the chat's own fixed instructions. The earlier messages stay on the Mac.
  With **Keep it on this Mac** nothing is sent, and the chat asks the person to
  start a new one. Before a yes nothing goes to the service, no test request
  either. The answer is kept: it is the switch **Let Apple answer chats that are
  too long for this Mac**, in Settings under General, and a change holds from the
  next question.
  The first screen of the chat says so before the first question: "This chat is
  an AI assistant. Answers are generated from your own memory, on this device or,
  if a conversation gets too long for it and you allow it, on Apple's Private
  Cloud Compute. It can be wrong, so every claim names its source, or the
  assistant declines to answer." An answer that was made there is marked
  "generated on Apple's Private Cloud Compute".
- **A question to Siri.** When the person asks through Siri, the question and the
  titles it finds go to Apple. With **Full answers in Shortcuts and Siri** on, the
  first 200 characters of a record go too, also of a note saved through Siri or
  Shortcuts. Full answers is off until the person turns it on.
- **The download of the search model**, after a yes. huggingface.co sees the Mac's network
  address, and nothing of the records.

The app uses no other AI service. Its privacy manifest declares no tracking and
no collected data.

## What a signed App Store build has shown

In the TestFlight build of January 1, 2027, the app's programs passed the
signature check and the memory service started. A chat that was too long asked
before it went to Apple's Private Cloud Compute.

Not tried yet: a first start on a new account on the Mac, an update over an older
build, and a question through Siri.
