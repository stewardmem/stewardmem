//! The crate's one error type. Hand-written `Display`, no `thiserror` — the
//! workspace does not carry it, and a hand impl keeps dependencies at zero.
//!
//! The Display law (note 07 A7, inherited): never a secret, never an
//! absolute path, never a raw payload. Each variant renders a fixed label
//! and nothing else; the `String` payloads are diagnostic detail reachable
//! through `Debug`, never through `Display`.

/// The coding body's one error vocabulary.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum CoderError {
    /// A protocol-level failure: a malformed frame, an unknown event tag, a
    /// stream that ended mid-structure. The detail string is for logs.
    Protocol(String),
    /// The provider failed upstream. Detail for logs, not for Display.
    Provider(String),
    /// A tool invocation was refused by policy. The refusal reason is for
    /// logs.
    ToolRefused(String),
    /// The run's budget (turns or tokens) is exhausted.
    BudgetExceeded,
    /// The context would overflow the model's window.
    ContextOverflow,
    /// The run was canceled (receiver dropped, or the token fired).
    Canceled,
}

impl std::fmt::Display for CoderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Fixed labels only — a Display that interpolates a payload can
        // carry a secret or a host path onto a user-facing surface.
        match self {
            CoderError::Protocol(_) => write!(f, "coder protocol error"),
            CoderError::Provider(_) => write!(f, "coder provider error"),
            CoderError::ToolRefused(_) => write!(f, "coder tool refused"),
            CoderError::BudgetExceeded => write!(f, "coder budget exceeded"),
            CoderError::ContextOverflow => write!(f, "coder context overflow"),
            CoderError::Canceled => write!(f, "coder run canceled"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Display pin, structural: for every variant, Display emits a fixed
    /// label — the raw payload never appears and no label carries a newline,
    /// so no Display can smuggle a newline-delimited secret pattern (the A7
    /// law: never a secret, never an absolute path, never a raw payload).
    #[test]
    fn pinned_display_never_interpolates_the_payload() {
        let secret = "SECRET-PAYLOAD\n/host/absolute/path";
        let cases: Vec<CoderError> = vec![
            CoderError::Protocol(secret.into()),
            CoderError::Provider(secret.into()),
            CoderError::ToolRefused(secret.into()),
            CoderError::BudgetExceeded,
            CoderError::ContextOverflow,
            CoderError::Canceled,
        ];
        for err in &cases {
            let rendered = err.to_string();
            assert!(
                !rendered.contains("SECRET-PAYLOAD"),
                "Display must never interpolate the raw payload: {rendered}"
            );
            assert!(
                !rendered.contains("/host/absolute/path"),
                "Display must never carry a host path: {rendered}"
            );
            assert!(
                !rendered.contains('\n'),
                "Display must be a single line — no newline-delimited pattern: {rendered}"
            );
        }
    }
}
