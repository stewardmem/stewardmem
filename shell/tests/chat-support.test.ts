import { describe, expect, test } from 'vitest';
import {
	citeTitles,
	mapClaimsToSentences,
	partitionClaims,
	sentencesOf,
	splitSentences
} from '../src/lib/chat/claims';
import {
	generatedFromFinal,
	isUnbacked,
	parseSupportLabel,
	withSupportLabel,
	type TurnRendering
} from '../src/lib/chat/turn';
import { replayTurns } from '../src/lib/chat/replay';
import { buildTurnMeta } from '../src/lib/chat/turn-meta';
import type { StoredTurn } from '../src/lib/shell/sessions.svelte';

/**
 * LL-04 §1.4 — the support render's PURE half, pinned at the module
 * boundary (the M3-a module-split law: the page draws what these functions
 * decide, so the pins drive the functions, not the DOM).
 *
 * The law this file holds: the kernel's verdict is THE label — the shell
 * renders it and never re-derives it; the sentence mapping is honest
 * structure over the model's OWN typed claims (a sentence no claim covers
 * renders dimmed with the `unsupported` chip, never deleted, never kept
 * silently as supported); and a cite resolves BY INDEX into the hits the
 * kernel sent — the kernel's own universe, the exact distinction the
 * flagship red-proof turned on.
 */

describe('splitSentences', () => {
	test('splits_on_terminators_followed_by_a_boundary_and_keeps_an_terminated_tail', () => {
		expect(splitSentences('One sentence. Two follows! Three?')).toEqual([
			'One sentence.',
			'Two follows!',
			'Three?'
		]);
		// The tail of a streaming answer grew no terminator — still a sentence.
		expect(splitSentences('One. Two')).toEqual(['One.', 'Two']);
		// A terminator with NO following whitespace is an abbreviation shape,
		// not a boundary — deterministic, no dictionary.
		expect(splitSentences('v1.2 of the spec. Done.')).toEqual(['v1.2 of the spec.', 'Done.']);
		expect(splitSentences('')).toEqual([]);
	});
});

describe('mapClaimsToSentences', () => {
	const claims = [
		{ text: 'Green tea is steamed Camellia sinensis.', cites: [0] },
		{ text: 'It contains EGCG [1].', cites: [1] }
	];

	test('a_sentence_a_claim_covers_carries_it_and_one_without_renders_uncovered', () => {
		const mapped = mapClaimsToSentences(
			['Green tea is steamed Camellia sinensis.', 'A sentence the model never claimed.'],
			claims
		);
		expect(mapped[0]?.claim).toEqual(claims[0]);
		expect(mapped[1]?.claim).toBeNull();
	});

	test('matching_survives_the_prose_citation_markers_and_case', () => {
		const mapped = mapClaimsToSentences(['it contains egcg [2], which is real.'], claims);
		expect(mapped[0]?.claim).toEqual(claims[1]);
	});

	test('a_null_or_empty_claim_set_renders_every_sentence_plain', () => {
		const sentences = ['One.', 'Two.'];
		for (const claims of [null, []]) {
			const mapped = mapClaimsToSentences(sentences, claims);
			expect(mapped).toEqual([
				{ text: 'One.', claim: null },
				{ text: 'Two.', claim: null }
			]);
		}
	});
});

describe('partitionClaims', () => {
	const hits = [{ id: 1 }, { id: 2 }, { id: 3 }, { id: 4 }];

	test('a_claim_citing_hit_four_of_four_is_uncited', () => {
		const inside = { text: 'Inside.', cites: [3] };
		const outside = { text: 'Outside.', cites: [4] };
		const both = { text: 'Both.', cites: [9, 0] };
		const none = { text: 'None.', cites: [] };
		expect(partitionClaims([inside, outside, both, none], hits)).toEqual({
			cited: [inside, both],
			uncited: [outside, none]
		});
		expect(partitionClaims([{ text: 'x', cites: [-1] }], hits).cited).toEqual([]);
	});
});

describe('sentencesOf', () => {
	const cited = [{ text: 'It contains EGCG.', cites: [0] }];
	const uncited = [
		{ text: 'It cures cancer.', cites: [] },
		{ text: 'A claim the prose never made.', cites: [] }
	];

	test('a_sentence_only_an_uncited_claim_covers_is_not_carried', () => {
		const shown = sentencesOf('It contains EGCG. It cures cancer.', cited, uncited);
		expect(shown.sentences).toEqual([
			{ text: 'It contains EGCG.', claim: cited[0] },
			{ text: 'It cures cancer.', claim: null }
		]);
		expect(shown.unplaced, 'a claim no sentence shows is still listed').toEqual([uncited[1]]);
	});

	test('a_carried_sentence_is_matched_through_its_markdown', () => {
		const shown = sentencesOf('**It contains `EGCG`** [1]. It cures cancer.', cited, uncited);
		expect(shown.sentences.map((sentence) => sentence.claim)).toEqual([cited[0], null]);
	});

	test('a_claim_covers_a_sentence_by_whole_words_only', () => {
		const tea = [{ text: 'Tea', cites: [0] }];
		const shown = sentencesOf('Steam rises. Tea steeps.', tea, []);
		expect(shown.sentences.map((sentence) => sentence.claim)).toEqual([null, tea[0]]);
		const team = sentencesOf('The team left.', tea, []);
		expect(team.sentences.map((sentence) => sentence.claim)).toEqual([null]);
	});

	test('a_sentence_an_uncited_claim_touches_is_dimmed', () => {
		const tea = [{ text: 'Green tea', cites: [0] }];
		const whole = [{ text: 'Green tea cures cancer.', cites: [] }];
		const shown = sentencesOf('Green tea cures cancer.', tea, whole);
		expect(shown.sentences.map((sentence) => sentence.claim)).toEqual([null]);
		expect(shown.unplaced).toEqual([]);
		const run = sentencesOf('It contains EGCG.It cures cancer.', cited, [uncited[0]!]);
		expect(run.sentences.map((sentence) => sentence.claim)).toEqual([null]);
		expect(run.unplaced).toEqual([]);
	});

	test('a_table_a_listing_or_a_numbered_list_is_never_cut_into_sentences', () => {
		for (const answer of [
			'```\nfoo. bar\n```\nDone.',
			'See:\n\n| a. b | c |\n| --- | --- |',
			'Two steps:\n\n1. It contains EGCG.\n2. It cures cancer.'
		]) {
			expect(sentencesOf(answer, cited, uncited)).toEqual({ sentences: [], unplaced: uncited });
		}
	});
});

describe('citeTitles', () => {
	const hits = [
		{ id: 42, title: 'Green tea', domain: 'global' },
		{ id: 7, title: 'Gate law', domain: null },
		{ id: 99, title: null, domain: 'kitchen' }
	];

	test('a_cite_resolves_by_INDEX_into_the_hits_not_by_hit_id', () => {
		// THE FLAGSHIP'S SHELL-SIDE ECHO: cites[1] is the SECOND hit (id 7),
		// never "the hit whose id is 1" — resolving by id is the drifted
		// second gate the kernel's index arithmetic exists to prevent.
		expect(citeTitles([1], hits)).toEqual(['Gate law']);
		expect(citeTitles([0], hits)).toEqual(['Green tea · global']);
	});

	test('an_out_of_range_index_resolves_to_nothing_the_label_is_the_kernels', () => {
		expect(citeTitles([7], hits), 'index 7 of 3 hits names no hit here').toEqual([]);
		expect(citeTitles([-1], hits)).toEqual([]);
	});

	test('a_hit_without_a_title_still_names_its_domain_and_a_barren_hit_names_nothing', () => {
		expect(citeTitles([2], hits)).toEqual(['kitchen']);
	});
});

describe('the support label on the turn', () => {
	test('parseSupportLabel_admits_only_the_five_word_vocabulary', () => {
		for (const label of ['supported', 'partial', 'unsupported', 'abstained', 'degraded']) {
			expect(parseSupportLabel(label)).toBe(label);
		}
		expect(parseSupportLabel('hallucinated')).toBeNull();
		expect(parseSupportLabel(undefined)).toBeNull();
		expect(parseSupportLabel(42)).toBeNull();
	});

	test('generatedFromFinal_carries_the_typed_fields_and_starts_unlabeled', () => {
		const rendering = generatedFromFinal(
			'q',
			{
				text: 'An answer.',
				tier: 'on_device',
				abstain: false,
				claims: [{ text: 'An answer.', cites: [0] }]
			},
			[]
		);
		expect(rendering).toMatchObject({
			kind: 'generated',
			abstain: false,
			claims: [{ text: 'An answer.', cites: [0] }],
			support: null
		});
		// UI1 S1: the turn starts UNCOUNTED — the counts arrive with the
		// trailing verdict, never the final.
		expect(rendering).toMatchObject({ quoted: null, paraphrase: null });
	});

	test('an_absent_typed_pair_reads_as_the_untyped_posture', () => {
		const rendering = generatedFromFinal('q', { text: 'x', tier: null, abstain: null, claims: null }, []);
		expect(rendering).toMatchObject({ abstain: false, claims: null, support: null });
	});

	test('withSupportLabel_patches_the_generated_turn_and_ignores_every_other_member', () => {
		const generated = generatedFromFinal('q', { text: 'x', tier: null, abstain: null, claims: null }, []);
		const labeled = withSupportLabel(generated, 'unsupported');
		expect(labeled).toMatchObject({ kind: 'generated', support: 'unsupported' });
		// UI1 S1: a caller without counts keeps the omit law (null, never 0).
		expect(labeled).toMatchObject({ quoted: null, paraphrase: null });
		const counted = withSupportLabel(generated, 'partial', { quoted: 2, paraphrase: 1, carried: 2 });
		expect(counted).toMatchObject({ support: 'partial', quoted: 2, paraphrase: 1, carried: 2 });
		const pending: TurnRendering = { kind: 'pending', query: 'q' };
		expect(withSupportLabel(pending, 'supported')).toBe(pending);
	});
});

describe('replay carries the stored verdict', () => {
	function storedTurns(support: string | null): StoredTurn[] {
		return [
			{
				seq: 1,
				role: 'user',
				content: 'q',
				grounding: null,
				tier: null,
				support: null,
				created_at: 1
			},
			{
				seq: 2,
				role: 'assistant',
				content: 'a',
				grounding: null,
				tier: 'on_device',
				support,
				created_at: 1
			}
		];
	}

	test('an_unsupported_turn_stays_flagged_in_history_and_junk_reads_null', () => {
		const replayed = replayTurns(storedTurns('unsupported'));
		expect(replayed[0]?.rendering.support).toBe('unsupported');
		expect(replayed[0]?.rendering.abstain).toBe(false);
		const junk = replayTurns(storedTurns('hallucinated'));
		expect(junk[0]?.rendering.support, 'a name outside the vocabulary is not a label').toBeNull();
		const old = replayTurns(storedTurns(null));
		expect(old[0]?.rendering.support, 'pre-LL-04 rows render unlabeled').toBeNull();
	});

	test('a_withheld_answer_stays_withheld_after_a_reload', () => {
		const replayed = (support: unknown) => {
			const [user, assistant] = storedTurns('partial');
			const row = { ...assistant!, grounding: { hits: [], support } };
			return replayTurns([user!, row])[0]!.rendering;
		};
		const counts = { cited: 1, uncited: 0, unknown_refs: 0, quoted: 0, paraphrase: 1 };
		const withheld = replayed({ ...counts, carried: 0, decision: 'partial' });
		expect(isUnbacked(withheld.support, withheld.carried)).toBe(true);
		const grounded = replayed({ ...counts, carried: 1, decision: 'supported' });
		expect(grounded).toMatchObject({ support: 'supported', quoted: 0, paraphrase: 1, carried: 1 });
		for (const junk of [null, 'partial', { ...counts, carried: -1, decision: 'supported' }]) {
			expect(replayed(junk)).toMatchObject({ support: 'partial', quoted: null, carried: null });
		}
	});

	test('replay_rows_omit_the_counts_never_zero', () => {
		// UI1 S1 — the counts' OMIT LAW: the stored row predates the counts
		// (they ride only the live support event), so replay carries `null` —
		// the field is PRESENT and null, never `0`, never `undefined`. Zero
		// is a fact only the kernel's verdict can state (falsifier F5): a
		// replay row that rendered "0 quoted" would assert a count the store
		// never made.
		const replayed = replayTurns(storedTurns('partial'));
		expect(replayed[0]?.rendering.quoted).toBeNull();
		expect(replayed[0]?.rendering.paraphrase).toBeNull();
		// An unlabeled row omits them identically — the absence is the
		// stored shape's, not the label's.
		const old = replayTurns(storedTurns(null));
		expect(old[0]?.rendering.quoted).toBeNull();
		expect(old[0]?.rendering.paraphrase).toBeNull();
	});
});

describe('UI1 S2 · buildTurnMeta (the one row\'s token list)', () => {
	test('the_generated_row_is_verdict_tier_counts_sources_in_reading_order', () => {
		const rendering = withSupportLabel(
			generatedFromFinal('q', { text: 'a', tier: 'on_device', abstain: false, claims: null }, []),
			'partial',
			{ quoted: 2, paraphrase: 1, carried: 2 }
		);
		const tokens = buildTurnMeta(rendering, 3);
		expect(tokens.map((t) => t.kind)).toEqual(['verdict', 'tier', 'counts', 'sources']);
		expect(tokens[0]).toMatchObject({ kind: 'verdict', support: 'partial' });
		expect(tokens[1]).toMatchObject({ kind: 'tier', tier: 'on_device' });
		expect(tokens[2]).toMatchObject({ kind: 'counts', quoted: 2, paraphrase: 1 });
		expect(tokens[3]).toMatchObject({ kind: 'sources', count: 3 });
	});

	test('the_counts_name_the_claims_carried_by_words_apart_from_the_quotes', () => {
		const counts = (quoted: number, paraphrase: number, carried: number | null) =>
			buildTurnMeta(
				withSupportLabel(
					generatedFromFinal('q', { text: 'a', tier: null, abstain: false, claims: null }, []),
					'supported',
					{ quoted, paraphrase, carried }
				),
				null
			).find((token) => token.kind === 'counts');
		expect(counts(1, 3, 3)).toEqual({ kind: 'counts', quoted: 1, words: 2, paraphrase: 1 });
		expect(counts(2, 1, 2)).toEqual({ kind: 'counts', quoted: 2, words: 0, paraphrase: 1 });
		expect(counts(2, 1, null)).toEqual({ kind: 'counts', quoted: 2, words: 0, paraphrase: 1 });
		expect(counts(2, 1, 9)).toEqual({ kind: 'counts', quoted: 2, words: 1, paraphrase: 0 });
	});

	test('null_facts_are_absent_tokens_never_zero_tokens', () => {
		// A verdict-less, count-less generated turn with no evidence: the row
		// carries NOTHING but what exists — the omit law as an ABSENCE, never
		// a zero-valued token (F5).
		const rendering = generatedFromFinal('q', { text: 'a', tier: null, abstain: null, claims: null }, []);
		expect(buildTurnMeta(rendering, null)).toEqual([]);
		// The counts ride only when BOTH keys are non-null (the spine's
		// all-or-nothing law) — one-sided counts never half-render.
		const oneSided = { ...rendering, quoted: 1, paraphrase: null };
		expect(buildTurnMeta(oneSided as typeof rendering, null).map((t) => t.kind)).toEqual([]);
	});

	test('the_answered_row_is_recalled_then_sources_and_the_streaming_row_is_sources_only', () => {
		const answered: TurnRendering = {
			kind: 'answered',
			query: 'q',
			passages: [{}, {}] as never[],
			confidence: 0.82
		};
		const tokens = buildTurnMeta(answered, 2);
		expect(tokens.map((t) => t.kind)).toEqual(['recalled', 'sources']);
		expect(tokens[0]).toMatchObject({ count: 2, confidence: 'high' });
		const streaming: TurnRendering = { kind: 'streaming', query: 'q', text: 'a', passages: [] };
		expect(buildTurnMeta(streaming, 1).map((t) => t.kind)).toEqual(['sources']);
	});
});
