# A label nobody earned

*2026-12-05. Our memory chat stamps every answer with a verdict: grounded,
partly grounded, not grounded. This week I went looking for why the answers
were short and found that the strongest-sounding stamp was being printed on
answers nobody had checked. Four different ways, each one measured, each one
closed. The short answers were the smaller problem.*

## The stamp that prints itself

The chat's job is narrow and hard to fake. It searches your own memory, hands
what it found to a small on-device model, and shows you the answer with a
verdict underneath. The model proposes claims. The kernel, with no model in
it, checks each claim's citation against the text it actually sent.

That design is sound. The label on the answer was not.

The verdict judges the claims a model sends. Our default chat model at the
time was a tier that sends no claims at all: it answers in plain prose and
reports `abstain: false, claims: []`. A verdict over an empty list has
nothing to reject, so every branch fell through to the best label:

> **Grounded: every claim cites the memory it came from.**

True by vacuity. There were no claims. I wrote a test that drives the real
kernel with a stub model answering in that shape, one sentence the stored
memory carries and one I invented, and the kernel said `supported`.

The fix has two halves. The default model is now the tier whose typed answer
carries the abstain flag and sentence-level claims. And when a tier sends no
claims, the kernel derives them from the answer's own sentences, with the
same text matcher the cascade already used, and judges those. The same test
now comes back `partial`: one cited, one uncited, and the invented sentence
is the one flagged.

## The model that answers anyway

The second one was hiding in a rule that looked careful.

When memory holds nothing, the kernel is supposed to answer itself and never
ask the model. It did, for two of three recall decisions. On the third, an
`ok` over an empty store, it asked the model anyway, so the model could "say
nothing matched in its own words".

Here is what the model says with an empty memory and the question *"Who wrote
Antigone?"*:

```
{"abstain": false, "text": "Sophocles", "tier": "on_device"}
```

A correct fact, from the model's own knowledge, wearing a memory answer's
clothes. For a product whose promise is that it does not invent, that is
worse than a wrong answer. It looks grounded. I reproduced it through the
real kernel, and then found the repo's own live test describing the path in
its assertion message: *"turn 1 answers through the bridge (empty store,
honest ok)."*

Zero hits is now the kernel's own notice whatever the recall decided. A
recall with hits still goes to the model. That is the whole change.

## One number, two meanings

The third was the best kind of bug: the system was right, and still wrong.

Each memory the kernel sends is wrapped in a fence, and the fence labelled
it like this:

```
Source: memory id 1 (domain global, score 0.912)
```

The claims schema asks the model to cite by **0-based position**. The
instructions teach "hit 0". So the model was shown a database row id and
asked for an index. When the row id happened to be 0 everything lined up.
When it was 1, every claim cited a hit that did not exist and a perfectly
faithful answer was stamped `not grounded`.

On a fresh test store the row id is 0 or 1, so it looked like a coin flip. On
a real store, where ids are in the thousands, it would have been every
answer. Nobody had seen it because the old default tier never sent a claim.

The fence now leads with the index, `hit 0 (memory id 1, …)`. On the real
model, the same session went from `unsupported` (four claims, zero cited) to
`supported` (three cited, three quoted).

## The decline that read as a yes

I only found the third because I finally executed two "golden" sessions that
had sat in the repo for a month as a reviewed record no test ever read. The
fourth came from measuring something else.

Ask the on-device model for a 600-word guide from a five-sentence memory and
it does the honest thing: it sets `abstain: true`, and then still lists the
claims the memory does support. Our verdict called a turn "abstained" only if
the abstain flag came with an empty claim list. So that turn read
`supported`. The model said *I am declining to answer* and we stamped it
*Grounded*.

The model's flag now wins. A fabricated citation still outranks it, because
a lie is the thing a reader must not glide past.

## The thing I did not change

The question I started with was "why are the answers short", and my first
instinct was to raise the reply cap. I measured before touching it. The same
request gave the identical 409-token answer at a cap of 512, at 1,024, and
with no cap at all. The cap was never reached. The typed answer was spending
its output on the claim list and leaving the prose a summary.

So the cap stays, and I corrected the comment that made it look like the
limiter. What moves the prose is what the schema tells the model about each
field. With the answer field described as the complete answer and the claims
capped at six, a plain question's prose went from 19 words to 103 with the
claim list intact, and "in three sentences" still produced three sentences.

One more came out of the gate run, not out of a measurement. With the
answers now longer, a reply cap of 64 tokens cuts the typed answer off
inside its first claim, and the framework reports a failure instead of a
short answer. Every cap from 16 to 96 failed; 112 was the smallest that
finished. Our kernel used to take a too-small request, clamp it up to 16
and send it anyway. It now refuses by name before the model is asked.
A knob that cannot work should say so.

The last thing I measured, I left alone. The prose can hold sentences that
are not among the claims, and those go unjudged. Over 18 real turns that was
8 sentences out of 67, and every one of them was the model saying what the
memory does *not* contain: "the provided memory contains only emergency
first-aid instructions for minor burns." Dimming those would grey out the
most honest line in the answer.

## What I would take from it

Three habits did the work here, and none of them is clever.

**Run the fixture.** A golden file nobody executes is a decoration. Two of
the four findings came from replaying sessions that had been "recorded" for a
month.

**Make the red say the true thing.** For every fix I restored the old code
and watched the new test fail on exactly the defect, so the green afterwards
meant something. A test that was never red is a test you have not read.

**Measure before the knob.** The cap was not the problem. A reply budget is
the easiest number to raise and the easiest raise to regret: ours is also
the reserve that keeps an answer inside its window.

The law I would write over all of it: choose the model by its guarantee, and
never print a label that nothing checked.

---

*The engineering record, with every measurement and commit, is in the
repository: `docs/CHAT_TRUTH_EVIDENCE_2026-12-05.md`. The mechanism this
round closed the gaps in is explained in
[Calibrated Abstention + Faithful Span Verification](../research/06-abstention-verify.md),
and each guarantee is mapped to the test that proves it in the
[proof map](../trust/proof-map.md). The chat architecture it builds on is
described in
[Speed is a knob. Honesty is a route.](./28-speed-is-a-knob-honesty-is-a-route.md).*
