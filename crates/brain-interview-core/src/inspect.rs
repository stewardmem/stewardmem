use crate::ambiguity::floor_of;
use crate::receipt::canonical_sha256;
use crate::state::{InterviewEnvelope, InterviewError, TriggerStatus};
use serde_json::{Value, json};

const TEXT_LIMIT: usize = 1024;
const DATA_LIMIT: usize = 16 * 1024;

#[derive(Debug)]
pub struct Page {
    pub items: Vec<Value>,
    pub cursor: Option<String>,
    pub digest: String,
}

fn page(items: Vec<Value>) -> Page {
    Page {
        digest: canonical_sha256(&json!(items)),
        items,
        cursor: None,
    }
}

fn bounded(items: Vec<Value>) -> Result<Page, InterviewError> {
    if json!(items).to_string().len() > DATA_LIMIT {
        return Err(InterviewError::LimitExceeded(
            "DI_OUTPUT_LIMIT_EXCEEDED".into(),
        ));
    }
    Ok(page(items))
}

fn text(value: &str) -> Value {
    let shown = &value[..value.floor_char_boundary(TEXT_LIMIT)];
    json!({
        "value": shown,
        "truncated": shown.len() < value.len(),
        "original_bytes": value.len(),
    })
}

fn optional_text(value: &Option<String>) -> Value {
    value.as_deref().map_or(Value::Null, text)
}

pub fn summary(env: &InterviewEnvelope) -> Page {
    page(vec![json!(env)])
}

pub fn pending(env: &InterviewEnvelope) -> Page {
    let answered = env
        .state
        .rounds
        .iter()
        .filter(|r| r.lifecycle == "answered");
    page(answered.map(|r| json!(r.id)).collect())
}

pub fn topology(env: &InterviewEnvelope) -> Result<Page, InterviewError> {
    let topology = env.state.topology.clone().unwrap_or_default();
    let (deferred, kept): (Vec<_>, Vec<_>) = topology.components.iter().partition(|c| c.deferred);
    let components: Vec<Value> = kept
        .into_iter()
        .map(|component| {
            json!({
                "id": component.id,
                "name": text(&component.name),
                "description": optional_text(&component.description),
                "active": component.active,
                "deferred": false,
                "scores": component.clarity_scores,
                "weakest_dimension": component.weakest_dimension,
            })
        })
        .collect();
    let deferrals: Vec<Value> = deferred
        .into_iter()
        .map(|component| {
            json!({
                "component_id": component.id,
                "reason": text(""),
                "created_at": topology.confirmed_at,
                "until_round": null,
            })
        })
        .collect();
    let confirmed = env.state.topology.is_some();
    bounded(vec![json!({
        "status": if confirmed { "confirmed" } else { "pending" },
        "confirmed_at": topology.confirmed_at,
        "components": components,
        "deferrals": deferrals,
        "last_targeted_component_id": topology.last_targeted_component_id,
    })])
}

pub fn triggers(env: &InterviewEnvelope) -> Result<Page, InterviewError> {
    let mut items = Vec::new();
    for (index, round) in env.state.rounds.iter().enumerate() {
        for (insertion_index, trigger) in round.triggers.iter().enumerate() {
            let active = trigger.status == TriggerStatus::Active;
            let metrics = trigger
                .metrics
                .clone()
                .filter(|_| active)
                .unwrap_or_default();
            items.push(json!({
                "kind": trigger.kind,
                "name": text(&trigger.name),
                "status": trigger.status,
                "source_round": index + 1,
                "source_round_key": round.id,
                "component_id": trigger.component,
                "dimension": trigger.dimension,
                "prior_dimension_score": metrics.prior_dimension_score,
                "new_dimension_score": metrics.new_dimension_score,
                "prior_effective_ambiguity": metrics.prior_effective_ambiguity,
                "new_effective_ambiguity": metrics.new_effective_ambiguity,
                "evidence": optional_text(&trigger.evidence),
                "rationale": optional_text(&trigger.rationale),
                "contradicted_fact_id": trigger.contradicted_fact_id,
                "insertion_index": insertion_index,
            }));
        }
    }
    bounded(items)
}

pub fn floor(env: &InterviewEnvelope) -> Result<Page, InterviewError> {
    let floor = floor_of(&env.state);
    bounded(vec![json!({
        "floor": floor.floor_units,
        "disputed_fact_count": floor.disputed_count,
        "unscored_active_component_count": floor.unscored_active,
        "auto_answer_ratio": floor.auto_ratio_units,
        "weighted_ambiguity": env.state.weighted_ambiguity,
        "effective_ambiguity": env.state.current_ambiguity,
    })])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::*;
    #[test]
    fn deterministic() {
        let e = initialize_context(3000, "native");
        let a = summary(&e);
        let b = summary(&e);
        assert_eq!(a.digest, b.digest);
    }
}
