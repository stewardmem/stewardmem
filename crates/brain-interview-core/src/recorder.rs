use crate::state::{InterviewEnvelope, InterviewError};

pub const MAX_AUTO_ANSWERED_IN_A_ROW: usize = 3;

pub fn verify_and_apply(
    env: &mut InterviewEnvelope,
    round_id: &str,
    score: u32,
    expected_rev: u64,
) -> Result<(), InterviewError> {
    let rounds = &env.state.rounds;
    let automatic = rounds.iter().any(|r| r.id == round_id && r.auto_answered);
    let in_a_row = rounds
        .iter()
        .rev()
        .filter(|r| r.lifecycle == "scored")
        .take_while(|r| r.auto_answered)
        .count();
    if automatic && in_a_row >= MAX_AUTO_ANSWERED_IN_A_ROW {
        return Err(InterviewError::Conflict(
            "DI_ANSWER_LIFECYCLE_CONFLICT".into(),
        ));
    }
    crate::state::apply_round_result(env, round_id, score, expected_rev)
}
