use brain_interview_core::ambiguity::{FloorBreakdown, floor_of, score_to_units};
use brain_interview_core::draft::{DRAFT_TTL_SECS, DraftStore, MAX_DRAFTS};
use brain_interview_core::inspect::{floor, topology, triggers};
use brain_interview_core::receipt::{Receipt, content_sha256, verify};
use brain_interview_core::recorder::verify_and_apply;
use brain_interview_core::state::*;
use serde_json::{Value, json};

fn units(score: f64) -> u32 {
    score_to_units(score).expect("on the 1e-4 grid")
}

fn component(id: &str, scores: [Option<f64>; 4]) -> Component {
    let [goal, constraints, criteria, context] = scores.map(|score| score.map(units));
    Component {
        name: id.into(),
        clarity_scores: ClarityScores {
            goal,
            constraints,
            criteria,
            context,
        },
        ..id.into()
    }
}

fn fact(id: &str, disputed: bool, superseded_by: Option<&str>) -> Fact {
    Fact {
        id: id.into(),
        disputed,
        superseded_by: superseded_by.map(Into::into),
    }
}

fn round(id: &str, lifecycle: &str) -> Round {
    Round {
        id: id.into(),
        question_id: "q".into(),
        lifecycle: lifecycle.into(),
        ..Round::default()
    }
}

fn state(set: impl FnOnce(&mut InterviewState)) -> InterviewEnvelope {
    let mut env = initialize_context(units(0.05), "default");
    set(&mut env.state);
    env
}

fn floor_units(set: impl FnOnce(&mut InterviewState)) -> FloorBreakdown {
    floor_of(&state(set).state)
}

#[test]
fn ambiguity_suite_the_floor_is_counted_from_the_state() {
    assert_eq!(floor_units(|_| ()).floor_units, 0);
    let disputed = floor_units(|s| {
        s.established_facts = vec![
            fact("f1", true, None),
            fact("f2", true, None),
            fact("f3", false, None),
        ]
    });
    assert_eq!(disputed.floor_units, units(0.2));
    assert_eq!(disputed.disputed_count, 2);
    let superseded = floor_units(|s| {
        s.established_facts = vec![fact("f1", true, Some("f9")), fact("f9", false, None)]
    });
    assert_eq!(superseded.floor_units, 0);
    assert_eq!(superseded.disputed_count, 0);
}

#[test]
fn ambiguity_suite_an_unscored_active_component_raises_the_floor() {
    let gaps = floor_units(|s| {
        s.topology = Some(Topology {
            components: vec![
                component("a", [Some(0.9), Some(0.8), Some(0.9), Some(0.9)]),
                component("b", [Some(0.9), None, Some(0.9), Some(0.9)]),
                Component {
                    deferred: true,
                    ..component("c", [None; 4])
                },
                component("d", [None; 4]),
            ],
            ..Topology::default()
        })
    });
    assert_eq!(gaps.unscored_active, 2);
    assert_eq!(gaps.floor_units, units(0.1));
}

#[test]
fn ambiguity_suite_auto_answers_dilute_the_floor_and_no_further_than_their_cap() {
    let diluted = |auto_answered_rounds| {
        floor_units(|s| {
            s.rounds = vec![round("k1", "scored"), round("k2", "scored")];
            s.auto_answered_rounds = auto_answered_rounds;
        })
    };
    assert_eq!(diluted(1).auto_ratio_units, units(0.5));
    assert_eq!(diluted(1).floor_units, units(0.025));
    assert_eq!(diluted(4).auto_ratio_units, units(1.0));
    assert_eq!(diluted(4).floor_units, units(0.05));
}

#[test]
fn repair_suite_the_floor_view_projects_its_bookkeeping() {
    let env = state(|s| {
        s.weighted_ambiguity = Some(units(0.45));
        s.current_ambiguity = units(0.5);
        s.rounds = vec![round("k1", "scored"), round("k2", "scored")];
        s.auto_answered_rounds = 1;
        s.established_facts = vec![
            fact("disputed", true, None),
            fact("superseded", true, Some("replacement")),
        ];
        s.topology = Some(Topology {
            components: vec![
                component("zero", [Some(0.0), Some(0.7), Some(0.8), None]),
                component("missing-constraints", [Some(0.7), None, Some(0.8), None]),
                component("missing-criteria", [Some(0.7), Some(0.8), None, None]),
            ],
            ..Topology::default()
        });
    });
    assert_eq!(
        floor(&env).expect("view").items,
        [json!({
            "floor": units(0.225),
            "disputed_fact_count": 1,
            "unscored_active_component_count": 2,
            "auto_answer_ratio": units(0.5),
            "weighted_ambiguity": units(0.45),
            "effective_ambiguity": units(0.5),
        })]
    );
}

#[test]
fn repair_suite_the_topology_view_projects_deferrals() {
    let env = state(|s| {
        s.topology = Some(Topology {
            components: vec![
                Component {
                    name: "Core".into(),
                    ..component("core", [None; 4])
                },
                Component {
                    name: "Later".into(),
                    deferred: true,
                    ..component("later", [None; 4])
                },
            ],
            confirmed_at: Some(1_767_225_600),
            last_targeted_component_id: None,
        })
    });
    assert_eq!(
        topology(&env).expect("view").items,
        [json!({
            "status": "confirmed",
            "confirmed_at": 1_767_225_600,
            "components": [{
                "id": "core",
                "name": {"value": "Core", "truncated": false, "original_bytes": 4},
                "description": null,
                "active": true,
                "deferred": false,
                "scores": {"goal": null, "constraints": null, "criteria": null, "context": null},
                "weakest_dimension": null,
            }],
            "deferrals": [{
                "component_id": "later",
                "reason": {"value": "", "truncated": false, "original_bytes": 0},
                "created_at": 1_767_225_600,
                "until_round": null,
            }],
            "last_targeted_component_id": null,
        })]
    );
}

#[test]
fn repair_suite_an_oversized_topology_view_is_refused() {
    let named = |bytes: usize| {
        state(|s| {
            s.topology = Some(Topology {
                components: (0..16)
                    .map(|index| Component {
                        name: "x".repeat(bytes),
                        ..component(&format!("component-{index}"), [None; 4])
                    })
                    .collect(),
                ..Topology::default()
            })
        })
    };
    assert!(topology(&named(16)).is_ok());
    assert_eq!(
        topology(&named(1024)).err(),
        Some(InterviewError::LimitExceeded(
            "DI_OUTPUT_LIMIT_EXCEEDED".into()
        ))
    );
}

#[test]
fn repair_suite_the_triggers_view_projects_each_trigger_in_order() {
    let trigger = |kind, name: &str, status, rationale: Option<&str>| Trigger {
        kind,
        name: name.into(),
        status,
        component: "core".into(),
        dimension: Dimension::Goal,
        rationale: rationale.map(Into::into),
        evidence: None,
        contradicted_fact_id: None,
        metrics: None,
    };
    let metrics = TriggerMetrics {
        prior_dimension_score: Some(units(0.1234)),
        new_dimension_score: Some(units(0.1)),
        prior_effective_ambiguity: Some(units(0.8766)),
        new_effective_ambiguity: Some(units(0.9)),
    };
    let env = state(|s| {
        s.rounds = vec![
            round("nointerview::rid:r1", "scored"),
            Round {
                triggers: vec![
                    Trigger {
                        metrics: Some(metrics.clone()),
                        ..trigger(TriggerKind::A, "Contradiction", TriggerStatus::Active, None)
                    },
                    trigger(
                        TriggerKind::B,
                        "Dispute",
                        TriggerStatus::Disputed,
                        Some("Conflicting evidence"),
                    ),
                    trigger(
                        TriggerKind::C,
                        "Unresolved",
                        TriggerStatus::Unresolved,
                        Some("Needs clarification"),
                    ),
                ],
                ..round("nointerview::rid:r2", "scored")
            },
        ]
    });
    let item = |kind: &str, name: Value, status: &str, scores: [Option<u32>; 4], why: Value, at| {
        json!({
            "kind": kind,
            "name": name,
            "status": status,
            "source_round": 2,
            "source_round_key": "nointerview::rid:r2",
            "component_id": "core",
            "dimension": "goal",
            "prior_dimension_score": scores[0],
            "new_dimension_score": scores[1],
            "prior_effective_ambiguity": scores[2],
            "new_effective_ambiguity": scores[3],
            "evidence": null,
            "rationale": why,
            "contradicted_fact_id": null,
            "insertion_index": at,
        })
    };
    let text = |value: &str, original_bytes: usize| json!({"value": value, "truncated": false, "original_bytes": original_bytes});
    let measured = [0.1234, 0.1, 0.8766, 0.9].map(|score| Some(units(score)));
    assert_eq!(
        triggers(&env).expect("view").items,
        [
            item(
                "A",
                text("Contradiction", 13),
                "active",
                measured,
                Value::Null,
                0
            ),
            item(
                "B",
                text("Dispute", 7),
                "disputed",
                [None; 4],
                text("Conflicting evidence", 20),
                1
            ),
            item(
                "C",
                text("Unresolved", 10),
                "unresolved",
                [None; 4],
                text("Needs clarification", 19),
                2
            ),
        ]
    );
}

fn answered(
    env: &mut InterviewEnvelope,
    id: &str,
    auto_answered: bool,
) -> Result<(), InterviewError> {
    let answer = Round {
        auto_answered,
        ..round(id, "answered")
    };
    let revision = env.state.state_revision;
    record_answer(env, answer, revision)?;
    verify_and_apply(env, id, units(0.5), revision + 1)
}

#[test]
fn after_three_auto_answered_rounds_the_user_must_answer() {
    let mut env = initialize_context(units(0.05), "default");
    for id in ["a1", "a2", "a3"] {
        answered(&mut env, id, true).expect("the first three may be automatic");
    }
    assert_eq!(env.state.auto_answered_rounds, 3);
    let before = env.clone();
    assert_eq!(
        answered(&mut env, "a4", true),
        Err(InterviewError::Conflict(
            "DI_ANSWER_LIFECYCLE_CONFLICT".into()
        ))
    );
    assert_eq!(env.state.auto_answered_rounds, 3);
    let mut env = before;
    answered(&mut env, "u1", false).expect("the user's answer goes through");
    assert_eq!(env.state.auto_answered_rounds, 3);
    answered(&mut env, "a5", true).expect("a user's answer lifts the guard");
    assert_eq!(env.state.auto_answered_rounds, 4);
}

#[test]
fn draft_suite_a_draft_expires_when_its_time_comes() {
    let now = 1_767_225_600;
    let mut store = DraftStore::default();
    store.create("d", "{}".into(), now).expect("create");
    let expires_at = store.get("d", now).expect("fresh").expires_at;
    assert_eq!(expires_at, now + DRAFT_TTL_SECS);
    assert!(store.get("d", expires_at - 60).is_ok());
    for late in [expires_at, expires_at + 1] {
        assert_eq!(
            store.get("d", late).err().as_deref(),
            Some("DI_DRAFT_EXPIRED")
        );
    }
}

#[test]
fn draft_suite_a_full_store_refuses_the_next_draft() {
    let mut store = DraftStore::default();
    for index in 0..=MAX_DRAFTS {
        store
            .create(&format!("quota-{index}"), "x".into(), 1)
            .expect("room");
    }
    assert_eq!(MAX_DRAFTS, 256);
    assert_eq!(
        store.create("over-quota", "x".into(), 1).err().as_deref(),
        Some("DI_DRAFT_STORAGE_QUOTA")
    );
}

const PATH: &str = "/tmp/state.json";

fn receipted(change: impl FnOnce(&mut Value)) -> Value {
    let mut envelope = json!({
        "skill": "deep-interview",
        "schema_version": 1,
        "receipt": {
            "version": 1,
            "skill": "deep-interview",
            "owner": "gjc-runtime",
            "command": "gjc deep-interview",
            "state_path": "/tmp/active.json",
            "storage_path": PATH,
            "mutated_at": "2026-01-01T00:00:00.000Z",
            "fresh_until": "2026-01-01T00:30:00.000Z",
            "status": "fresh",
            "mutation_id": "m1",
            "content_sha256": {
                "algorithm": "sha256",
                "value": "",
                "covered_path": PATH,
                "computed_at": "2026-01-01T00:00:00.000Z",
            },
        },
    });
    change(&mut envelope);
    envelope["receipt"]["content_sha256"]["value"] = content_sha256(&envelope).into();
    envelope
}

#[test]
fn ambiguity_suite_a_receipt_is_verified_before_its_state_is_trusted() {
    let whole = receipted(|_| ());
    assert_eq!(
        whole["receipt"]["content_sha256"]["value"],
        "10994ac3c922ce20feda799427052c40ce8ec22d491ee8612e02a4d77693789c"
    );
    assert_eq!(verify(&whole, PATH), Receipt::Valid);
    let respelled = receipted(|e| {
        e["receipt"]["storage_path"] = "/tmp/../tmp/state.json".into();
        e["receipt"]["content_sha256"]["covered_path"] = "/tmp/../tmp/state.json".into();
    });
    assert_eq!(verify(&respelled, PATH), Receipt::Valid);
    let malformed = [
        receipted(|e| e["receipt"]["skill"] = "ralplan".into()),
        receipted(|e| e["receipt"]["content_sha256"]["computed_at"] = "not-a-date".into()),
        json!({"receipt": null}),
    ];
    for envelope in malformed {
        assert_eq!(verify(&envelope, PATH), Receipt::Malformed);
    }
    let missing = json!({"skill": "deep-interview", "schema_version": 1});
    assert_eq!(verify(&missing, PATH), Receipt::Missing);
    assert_eq!(verify(&json!({"skill": "other"}), PATH), Receipt::Legacy);
    let mut altered = whole;
    altered["state"] = json!({"rounds": []});
    assert_eq!(verify(&altered, PATH), Receipt::ChecksumMismatch);
}

#[test]
fn each_refused_receipt_has_its_own_code() {
    let codes = [
        (Receipt::Valid, None),
        (Receipt::Legacy, None),
        (Receipt::Malformed, Some("DI_RECEIPT_MALFORMED")),
        (Receipt::Missing, Some("DI_RECEIPT_MISSING")),
        (
            Receipt::ChecksumMismatch,
            Some("DI_RECEIPT_CHECKSUM_MISMATCH"),
        ),
    ];
    for (receipt, code) in codes {
        assert_eq!(receipt.code(), code);
    }
}
