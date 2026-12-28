# Lesson 9: Your second brain (solo use)

**Level:** L1 · **Time:** about 20 minutes · **For the one-person deployment**

## Questions people ask

**Do I need a team for this?** No. Everything works solo: you are the
reviewer, the operator, and the audience. This lesson is the one-person
path through the same machine.

**What changes solo?** Your disciplines, not the machinery. Three habits
carry everything:

1. **End-of-day capture.** Five minutes: file what mattered today as
   proposals (facts, decisions, procedures). Tomorrow-you approves them
   with fresh eyes. The queue-as-separation still works with an audience
   of one.
2. **Weekly ten minutes.** `brain check-consistency`, clear duplicates,
   supersede what changed. Lesson 7, unchanged.
3. **Anchor + backup rhythm.** `brain anchor` recorded off-host after
   anything precious, `brain backup` on a schedule. Your memory is now
   the thing you would most hate to lose.

**What is temporal recall and why will you love it?** Ask what you knew
at a moment in time: recall accepts point-in-time queries, so "what did I
believe about the project in March, before the pivot" is one query, not
archaeology. Facts supersede, nothing is silently rewritten, so your past
selves stay reachable.

**Reminders?** The valet: `brain valet add "renew the domain" --at
2027-01-02 --repeat yearly`, `brain valet brief` each morning. Consent
control is yours by default (it tells you, it does not act).

**Can I use it without opening the app?** On the Mac, yes. Siri and
Shortcuts find, open and save notes, search, and add a dated journal entry.
Spotlight finds your records by title, topic and date. A note you save this
way waits in Review like any other, so tomorrow-you still approves it.
Letting Shortcuts and Siri use StewardMem, and letting Spotlight find your
records, start on. Letting Spotlight search the text of your records, and
full answers in Siri and Shortcuts, start off. Until you turn those on, the
text of your records stays out of Spotlight and out of spoken answers.
Whoever asks through Siri sends the question, and the titles in the answer,
to Apple.

**Can I just talk to it?** Talk, on macOS 27, listens for a spoken question,
answers aloud, and listens again until you stop or stay silent. Dictate
starts the Mac's own dictation in the box you type in. And a side chat asks
about one answer without changing the main chat: it copies the chat up to
that answer and opens the copy in a column at the side.

**Do I have to hand over my whole home folder?** No. The app imports from a
folder, or changes one, only after you picked it. Settings lists every
folder it can read, with a Remove button. On the direct download you can
import a whole folder, and you can keep a copy of your records as files:
Markdown files in a folder you choose, kept up to date. Any app that may
read that folder can read them, and Spotlight indexes their text, so pick a
folder that is yours alone.

## The solo setup, start to finish

```bash
brain setup                 # pick the personal profile
brain ingest-dir ~/notes --dry-run   # your existing notes, dry-run first
brain procedure "Weekly review" --step "clear queue" --step "consistency" --step "anchor"
brain anchor                # record the line somewhere off-host
```

## Exercise

1. Capture three facts about a current project as proposals. Approve them
   tomorrow. Note whether tomorrow-you edits one: that gap is the value.
2. Supersede one of them with a correction. Recall at the pre-correction
   time point.
3. Anchor, record off-host, install a weekly backup, and put "weekly
   review" in your calendar. The system is now a habit, which is the only
   form of memory that survives.
4. On a Mac, save one note through Shortcuts or Siri. Find it waiting in
   Review and approve it. Then look for a record in Spotlight.

## Next

This is the last L1 lesson. [Back to the course index](../index.html).
