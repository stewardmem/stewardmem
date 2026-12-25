# Source revocation: who else said it

*2026-12-19 · source: Otsuka, Toyoda, Leung and Bhuvaneswari U, "Losing Track of
Sources: Measuring and Preventing Revocation Errors in Agent Memory Systems",
[arXiv:2612.28144](https://arxiv.org/abs/2612.28144) v1, 17 December 2026
([full text](https://arxiv.org/html/2612.28144v1),
[their cases and scoring tool](https://github.com/ronin207/02-memory-support)).
Preprint, read in full. Its header names the 42nd ACM/SIGAPP Symposium on Applied
Computing, April 2027. Status of the work described here: on `main`, not yet in a
release.*

## The problem the paper solves

A memory system takes in many sources and stores them as fewer objects. It drops
repeats, merges related facts and writes summaries. Then one source has to go:
consent is withdrawn, a contract ends, an erasure request arrives. Which stored
claims must go with it?

Most systems offer only "delete this record". The paper names the two ways that
goes wrong:

- **Over-retention.** Something stays that should go. If it only sits in the
  store it is *residue*. If a reader then states it as fact, it is a *leak*.
- **Over-redaction.** Something goes that should stay, because another source
  that is still allowed says the same thing.

The distinction behind both is **attribution** against **support**. Attribution
is which source wrote the object. Support is which sources are enough, each on
its own or together, to establish the claim. A store that keeps only the first
cannot answer the question a revocation asks.

The rule they test against fits on one line. With `L` the sources still allowed
and `J(c)` the sets of sources that each establish claim `c`:

```text
keep(c, L)  if and only if  some set in J(c) lies wholly inside L
```

That covers three kinds of claim: one only A states, `{A}`; one A and B each
state, `{A}` or `{B}`; and one that needs both, `{A,B}`. The rule is taken from
assumption-based truth maintenance (de Kleer, 1986).

## The reference implementation

The authors wrote 40 cases in ten domains. Each has two sources and four claims:
one only in A, one only in B, one in both, and one that needs both. Because the
cases are constructed, the right outcome of each revocation is known. They ran
them on Graphiti 0.29.3, Mem0 2.0.18 and Cognee 1.5.2.

**What remained and what was lost** (their Table 5, A ingested first):

| System | Events scored | Revoked claim remains (delete A / B) | Shared claim lost (delete A / B) |
|---|---|---|---|
| Graphiti | 40 of 80 | 15/20 · 12/20 | 0/20 · 0/20 |
| Mem0 | 76 of 80 | 2/38 · 0/38 | 5/38 · 0/38 |
| Cognee | 78 of 80 | 0/39 · 0/39 | 0/39 · 0/39 |

**Graphiti leaks through summaries.** Deleting an episode removes the nodes only
that episode mentions, but does not rewrite a summary other episodes share. In
their reader study a model still asserted the revoked claim in 45 of 140
questions, 35 of them under a stricter reading. When retrieval served only
relation facts and no summaries, the count was 0 of 136.

**Mem0 loses shared claims, and the order decides.** In a separate test, deleting
A lost the shared claim in 28 of 40 events when A was ingested first and in 0 of
40 when it was ingested second. In all 28 losses the store held one record of the
claim, tagged with A only. B's statement had never been written down.

**It cannot be repaired afterwards.** They merged two sources into one note and
asked a model which source supported which claim. With the sources visible it was
right on 184 of 192 claims. From the note alone it was right on 11, and it never
once recognised a shared claim.

**Recording support at write time fixes the loss.** When each Mem0 record carried
its full set of sources, and a revocation removed only the sets naming the
revoked source, the shared claim survived in all 78 events scored; deleting by
tag would have lost it in 28. One failure remained: a record that had fused two
claims with opposite outcomes kept the revoked one.

## What we found here

We did not run their cases on StewardMem. We used their question: *who else
said it?* Two parts of the store gave the Mem0 answer.

**Texts.** The store keeps one row for identical text in a domain (files from a
notes folder excepted), and that row named one source and one owner, the first. A second sender was skipped without a
trace. We reproduced it on a throwaway server: two PDFs that share a page, delete
the first one's source, and the page was gone for both. Erasing a person and
undoing an import did the same.

**Graph edges.** The graph keeps one current edge per pair of entities and
relation type, and the edge named one text. Deleting that text deleted the edge,
even when another text stated it. The paper describes the same shape in Graphiti,
which deletes an edge when the removed episode is first on the edge's list.

## The deterministic way brain-server implements it

Two tables record the further statements, and two modules own the rule:

| | Table | Module | Schema |
|---|---|---|---|
| Texts | `knowledge_support` | `src/service/chunk_support.rs` | `1.32.39` |
| Graph edges | `relationship_support` | `src/service/edge_support.rs` | `1.32.40` |

1. **Write.** Each path that skips a duplicate now names the sender it skipped,
   with their own title, owner, terms and expiry. A text sent once costs no extra
   row.
2. **Decide.** A withdrawal sorts the texts it reaches into *delete* (nobody else
   states it) and *keep* (somebody does). That step only reads, and the dry run
   uses the same one, so the preview and the erasure cannot disagree.
3. **Hand on.** A kept text passes to the longest-standing other sender, with that
   sender's details. Nothing of the withdrawn one stays on it. A kept edge passes
   to the next text that states it, with the dates that text gave.
4. **Refuse or stay strict.** A legal hold on a shared text refuses the
   withdrawal of any of its sources. A quarantine flag is never cleared by a
   hand-over.

No model takes part. The question is answered by a lookup on what was recorded,
which is the paper's third finding in its plainest form.

**In the paper's terms.** For a stored text, support is a list of single sources,
each enough on its own: `{A}` or `{B}`. The "fused record" failure does not arise
for texts, because two senders share a row only when they sent identical text, so
both state all of it. The price is that the same claim in other words is stored
twice. Each copy then goes with its own source.

| Paper's error | StewardMem before | Now |
|---|---|---|
| Shared claim lost with its first source | yes, texts and graph edges | closed for anything sent since the upgrade |
| Revoked claim left in a shared summary | does not arise: ingest and consolidation merge and summarise nothing | unchanged |
| Revoked claim left in the graph | an edge could outlive its last text after two kinds of delete | closed |
| Claim needing both sources | no general record | still none, see below |

**The pins.** `split_keeps_exactly_what_somebody_else_states` covers the decision
for texts. `an_edge_two_texts_state_outlives_either_and_goes_with_the_last` runs
every way to remove a text against an edge two texts state.
`every_path_that_deletes_a_text_withdraws_its_edges` scans the source and fails
when a new delete forgets the graph.

## The ceiling

- **Saved chats are copies.** Deleting a source does not touch chat answers
  already given, and those can quote it. A DSAR erasure removes chats whose label
  or text contains the exact identifier entered. It does not look at who owns the
  chat, so it misses a person's own chats when the identifier is not in them, and
  any chat that uses only another name for them. `/purge` by owner does not touch
  chats. This is the nearest thing here to the paper's summary leak. We read it in
  the code and have not measured it.
- **What was never recorded cannot be recovered by the store itself.** Duplicates
  skipped before the upgrade left no trace, as the paper's recovery check would
  predict. Sending an ordinary text again records its sender. Sending a PDF again
  records no missing link while all its text is still stored, but restores a page
  that has since been deleted.
- **"Needs both" is not modelled.** A text recorded as derived from others goes
  with any one of them in a personal erasure. That link has to exist, and deleting
  a source does not follow it.
- **The graph reads only an edge's first text.** While that text is private or
  quarantined, the edge is hidden from a reader who may see the second.
- **Naming a text deletes it.** `DELETE /memory/{id}` and `/purge` by id remove
  the text whoever states it. That is intended.
- **Deleted rows are not deleted bytes.** Backups, logs and flash storage are a
  separate subject: see [Durable Local-First State](./16-durable-local-first-state.md).

The paper has limits of its own, and says so: two sources per case, planted
identifiers, one revocation at a time, one annotator and one reader model. Half
of Graphiti's events could not be scored in the main run, because the small
extraction model often failed. Its rates describe those versions under those
conditions. The mechanism is what carries over, and it is what we found here.

**A next step:** run their published cases against StewardMem, with chat answers
included. That would replace "read in the code" with a number.

The story of finding and fixing it is in the blog:
[Deleting the first copy deleted everyone's](../blog/33-deleting-the-first-copy.md).
