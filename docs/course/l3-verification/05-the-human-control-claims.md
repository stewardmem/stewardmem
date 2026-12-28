# Lesson 5: The human-control claims

**Level:** L3 · **Time:** about 20 minutes · **A few checks, one argument**

## The claims

Every "human in the loop" vendor makes the same three promises. Here they
are as this system makes them, each with the check that turns the promise
into evidence.

**Claim one: nothing becomes memory without a person.** Checked by the
reproduce script, section two: file a proposal, confirm it is held, watch
an undigested approval refuse, watch the digested one write memory. The
scope caveat you must record: the direct write endpoints, on an
`open` posture instance, insert immediately, screened but not gated. The
console and assistant captures ride the proposal path. Which posture a
deployment runs is a configuration fact, visible in the running config,
and your report should state it as a fact, not assume it. One scope fact
new to this release: in the Mac app, text typed into Add knowledge is always
a proposal in the App Store edition, and whenever the app cannot tell which
edition it is, whatever the posture.

**Claim two: the approval binds to the exact bytes.** The digest mechanics,
level 1 lesson 3, are enforced server-side. The check: edit a pending
proposal's content between reading and approving, and the approval is
refused as a mismatch. What this closes is the quiet swap, showing a
reviewer one text and storing another. It also closes the subtler variant:
edits invisible to the eye, zero-width characters and the like, still move
the digest. The digest binds to raw bytes, not to the displayed
impression, which is the strict direction.

**Claim three: the assistant cannot do human things.** The agent token
cannot approve, cannot purge, cannot delete memory at all (the capability
does not exist for it, not merely forbidden). The check: attempt each with
the agent credential and record the refusals. Then the negative control
that makes the test meaningful: succeed at each with the operator
credential. A refusal test without a success control proves only that
something is broken.

## The surveillance counterweight

Human control that nobody watches degrades into rubber-stamping. The
system measures its own loop: review independence risk and approval
uniformity on the scoreboard. As an assessor, this is where the interesting
questions live, because it converts "do humans review" (trivially yes)
into "are the reviews real" (the question that matters). Ask to see the
scoreboard over a few weeks of real queue data. A team of four with
perfectly uniform approval rhythm is a finding, and the system will show
it to you itself.

## Revocation and its one refusal

Agent and JWT identities revoke mid-flight. The static operator bearer
refuses revocation loudly, naming rotation plus restart as the remedy,
because a success reply over an unkilable credential would be a lie
during an incident. You can verify both behaviors in minutes, and the
refusal's existence is itself evidence of design intent: someone thought
about what a revoke verb owes the person clicking it during a bad day.

## The disabled self-promotion, and why you should poke it

The machinery for the system authoring and promoting its own knowledge
exists, and ships inert, behind a compile-time off switch with no
environment override. The documentation states the non-claim in plain
words. As an assessor, this is a gift of a test: ask what the promotion
route answers on the deployment under review (a named refusal), and ask
to see the configuration that would enable it (there is none, by design,
until a deliberate future release). Claims about absence are only ever as
good as the machinery that enforces the absence.

## The claim a chat turn makes: no answer before the record

A chat turn carries a claim of its own in this release, and it checks the
same way as the three above. Before any model runs, the kernel decides
where the message goes (`src/service/front_door.rs`) and writes that
decision to the audit log beside the message, both as hashes. The row can
be checked and never read back as words.

There are two rows, and they do not carry the same weight:

- **The decision row fails closed.** If it cannot be written, for example
  because the store is locked for longer than the five-second busy timeout,
  the turn ends with 503 `chat_route_unrecorded` and no model is asked. The
  person sends the message again. Expect the same refusal while an approved
  coding change is being applied, because that approval holds the store's
  write lock across its files.
- **The departure row is best effort.** A turn whose text went to Apple's
  cloud, or may have (it failed, was stopped or lost its bridge while the
  cloud was permitted), gets a second row, `chat_left_device`. If that row
  fails, the error is logged and the turn stands. A turn cut off while the
  kernel itself stops may miss it.

Both rows store the message and the decision as keyed hashes
(`target_hash` and `detail_hash`: HMAC-SHA256 under the chain key, plain
SHA-256 where no key is set), never as text. A path is written under its
name alone, because its fields could repeat the message. That is the
property to record: the audit log can prove a message was routed, and
cannot tell you what it said.

## The verdict on screen, and the verdict in the store

Every sentence of a chat answer is checked against what recall found. A
sentence that turns "not" or "before" around, or any of the other negation,
modal, comparative and direction words the kernel lists, does not count as
backed, however many words it shares with a record. An answer that memory
does not back is not shown as one.

The check that matters for an assessor: the verdict a person sees and the
verdict stored on the turn's row can differ, and that is by design. The
shown verdict counts only the claims the cited memory carries, and a quote
that turns what memory says lowers it from `supported`. The stored verdict
(`chat_turns.support_decision`) still follows the shared six-word span
alone, turned or not. So one turn can read `supported` in the store and
`partial` on screen. The shown verdict rides the wire, in the `support`
event, and the screen. Do not read the stored column as what the person was
told.

## Exercise

1. All three claim checks above, including the negative controls. For the
   digest mismatch: file a proposal, fetch the queue, then file a SECOND
   edit of the same proposal if your flow allows it, or simply attempt the
   approve with a digest from different content, and read the refusal.
2. Attempt one write with a read-scoped capability token. Record the
   refusal code.
3. Read a scoreboard with any history available to you. If the history is
   synthetic, say so in your pack, and note what real data would show.
4. On your throwaway instance, hold the store's write lock for more than
   five seconds and post a chat turn. Keep the named refusal,
   `chat_route_unrecorded`, and confirm in the audit log that no decision
   row was written for it.

## Next

[Lesson 6: Freshness and limits](06-freshness-and-limits.md)
