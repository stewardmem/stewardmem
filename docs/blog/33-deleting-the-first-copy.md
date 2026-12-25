# Deleting the first copy deleted everyone's

*2026-12-19. A paper published on Thursday asks what happens to an agent's memory
when one of its sources has to go. We asked our own store the same question. Two
documents shared a page, we deleted one, and the page was gone for both. This is
the paper, the bug, the fix, and what is still open.*

Suppose two suppliers send you a contract, and both contracts contain the same
page of safety terms. Your memory store notices the repeat and keeps one copy.
That is what it should do.

Then the first supplier leaves and asks you to delete what they sent. You delete
it. Should the safety page go?

No. The second supplier still states it, and you still have the right to keep
their contract. But if the store only wrote down who sent the page *first*, it has
no way to know that.

Ours did not know.

## The paper

[Losing Track of Sources: Measuring and Preventing Revocation Errors in Agent
Memory Systems](https://arxiv.org/abs/2612.28144) is by Takumi Otsuka, Kentaroh
Toyoda, Alex Leung and Bhuvaneswari U. It is a preprint, dated 17 December 2026.
They built 40 small cases with two sources each, loaded them into three
open-source memory systems, and then revoked one source.

They looked for two mistakes that pull in opposite directions: keeping what
should go, and losing what should stay.

- **Graphiti kept too much.** It writes summaries that several sources share, and
  deleting a source does not rewrite them. Asked afterwards, a model still stated
  the revoked claim in 45 of 140 questions.
- **Mem0 lost too much.** In one test, deleting the first source also lost the
  claim both sources stated, in 28 of 40 cases. When the same source had been
  loaded second, it lost none.
- **Cognee showed neither mistake** at the level they could inspect.

That second result is the one to look at twice. Nothing about the claim changed
between the two runs. Only the order of arrival did.

Their explanation is one sentence long: the stores that fail remember which source
*wrote* each item, not which sources *support* it. And you cannot work it out
later. They gave a model the merged text and asked who had said what. It got 11 of
192 right. With the sources in front of it, it got 184.

## The same bug, at home

StewardMem never merges texts with a model, so we did not expect the summary
problem. Dropping exact repeats is different. We do that for
nearly everything that comes in; only files from a notes folder are kept apart.

So we tried it on a throwaway server. Two PDFs with a page in common. Delete the
first one's source. Search for the shared page.

Gone.

Sending the second PDF again did not bring it back either. The store recognised
the file, answered `duplicate`, and stored nothing. Erasing a person had the same
fault, and so did undoing an import. The knowledge graph had its own version: a
link between two things remembered only the first text that stated it, and
disappeared with that text.

No error appeared at any point. The store did what it was told and reported
success. A loss like that is found by the person who needed the page.

## The fix is a list

We now write down everyone who sent a text, not only the first. When someone is
withdrawn, the store asks one question for each text: does anybody else state
this?

- **Nobody does:** it is deleted.
- **Somebody does:** it stays, and passes to them. Their name, title, terms and
  expiry date replace the old ones, so nothing of the withdrawn sender stays on
  it.

Graph links follow the same rule. A link goes when the last text that states it
goes, and not before.

No model is involved. It is a lookup in a table, so the same input always gives
the same answer, and the preview of an erasure uses the same decision as the
erasure itself. The erasure certificate now lists what was *kept*, too. If a person asks
you to delete their data and some of it stays, they should be told.

## One fix, five more problems

The change was small. Testing it properly was not.

- **The PDF that could not come back.** Deleting a source left a row that said
  "this PDF is stored", so the file was refused for good. That row now goes with
  the last of its text.
- **The store that would not start.** Every start briefly rebuilt an old index,
  which failed on any store holding a corrected link.
- **The older program on a newer store.** An earlier build would have opened an
  upgraded store and deleted the old way. A build now refuses a store newer than
  itself.
- **The leftover.** While rehearsing the upgrade on a copy of a real store, we
  found one search vector whose text was long gone. Ids are used again after a
  delete. As soon as a new text reached that id, every save after it would have
  failed. Each start now clears such leftovers.
- **The chats nobody asked about.** Checking this post against the code showed
  that an erasure request found saved chats only by searching their text. A chat
  the person owned that never named them stayed. It now goes, and so do the
  person's work notes, which had the same gap.

We also gave bad advice and took it back. Our first notes said to send all files
again after upgrading, so the new lists would fill up. Then we measured it on that
copy: 293 of 300 files were stored anew, for very little gain. The advice is gone
from the changelog.

## What is still open

- **Saved chats.** If an answer in your chat history quotes a source and you then
  delete the source, the old answer still quotes it. A formal erasure request
  (DSAR) removes the person's own chats, and any other chat that contains the
  exact identifier you enter, such as an email address. It misses somebody else's
  chat that uses only another name for the person. Purging by owner does not
  touch chats at all. This is our nearest relative of the paper's summary leak.
- **The past.** Repeats skipped before the upgrade were never written down, and
  the store cannot rebuild that list by itself. Sending an ordinary text again
  records its sender. Sending a PDF again does not while all its text is still
  stored, but it does bring back a page that has since been deleted.
- **Claims that need two sources.** If a conclusion holds only because A *and* B
  say so, losing either should end it. We have no general record of that. Neither
  did the three systems in the paper.
- **Their test, on our store.** We borrowed the question, not the benchmark. The
  authors published their cases, and running them here is the obvious next step.

The work is on our main branch and will be in the next release.

## The part worth taking away

If your system removes duplicates, look at what it writes down when it skips one.
If the answer is "nothing", then deleting the first copy deletes everyone's, and
nobody gets an error.

You can check in ten minutes. Store the same paragraph from two sources. Delete
the first. Search. Then do it again in the other order, because it may fail in
only one of the two.

*The details, with the paper's numbers, our tables and the full list of limits,
are in the research note:
[Source revocation: who else said it](../research/27-source-revocation.md). On
what "deleted" means for the bytes on disk, see
[Delete is a verb, not a promise](./26-delete-is-a-verb-not-a-promise.md).*
