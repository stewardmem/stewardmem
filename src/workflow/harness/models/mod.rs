//! The kernel-side models — this round: the deterministic reference rules
//! model (a declared, serializable rule table whose canonical
//! serialization hashes to the config digest). No learned models,
//! no inference runtime — the learned-model/Laya gate is untouched.

pub(crate) mod rules;
