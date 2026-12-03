//! The provider-facing protocol vocabulary — the port of gjc's unified
//! message shape: one [`Message`] with content blocks, one [`Usage`]
//! aggregation (input / output / cache_read / cache_write / reasoning_output).
//!
//! Serde where the wire is tagged (note 06 §5): [`ContentBlock`] carries a
//! `"type"` tag. `deny_unknown_fields` stays OFF here — this side faces the
//! providers, which evolve; untrusted content is screened at the crate's
//! edges, per the kernel law.

use serde::{Deserialize, Serialize};

/// The message role vocabulary. Closed; the wire names are lowercase.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    User,
    Assistant,
}

/// One message in the context: a role plus its content blocks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    pub content: Vec<ContentBlock>,
}

/// The content-block vocabulary, tagged on the wire by `"type"`. Field names
/// follow the port contract (note 08 S3): tool arguments ride as a JSON
/// string, exactly as the providers emit them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentBlock {
    Text {
        text: String,
    },
    /// Reasoning text. `signature` is the provider's proof over it
    /// (Anthropic's `signature_delta`), replayed verbatim; absent for the
    /// wires that sign nothing. Optional on the wire so contexts written
    /// before rp8-replan W4 still read.
    Thinking {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signature: Option<String>,
    },
    /// Anthropic's encrypted reasoning (rp8-replan W4): opaque bytes,
    /// never shown, replayed verbatim to the wire that produced them.
    RedactedThinking {
        data: String,
    },
    ToolUse {
        id: String,
        name: String,
        arguments_json: String,
    },
    ToolResult {
        call_id: String,
        ok: bool,
        preview: String,
        truncated: bool,
    },
}

/// The unified usage shape (gjc's run accounting, slimmed to aggregation —
/// cost tables stay with the operator profile): input/output tokens plus the
/// cache and reasoning splits the metered providers report.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub reasoning_output: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Roundtrip through JSON for every protocol variant: the wire shapes
    /// are the port's contract, and each one must survive a serialize /
    /// deserialize cycle unchanged.
    #[test]
    fn pinned_protocol_roundtrips_every_variant() {
        let blocks = vec![
            ContentBlock::Text { text: "hi".into() },
            ContentBlock::Thinking {
                text: "hm".into(),
                signature: None,
            },
            ContentBlock::Thinking {
                text: "hm".into(),
                signature: Some("sig".into()),
            },
            ContentBlock::RedactedThinking {
                data: "opaque".into(),
            },
            ContentBlock::ToolUse {
                id: "t1".into(),
                name: "read".into(),
                arguments_json: "{}".into(),
            },
            ContentBlock::ToolResult {
                call_id: "t1".into(),
                ok: true,
                preview: "let x = 1;".into(),
                truncated: false,
            },
        ];
        for block in &blocks {
            let bytes = serde_json::to_string(block).expect("block serializes");
            let back: ContentBlock = serde_json::from_str(&bytes).expect("block roundtrips");
            assert_eq!(block, &back);
        }
        for role in [Role::System, Role::User, Role::Assistant] {
            let bytes = serde_json::to_string(&role).expect("role serializes");
            let back: Role = serde_json::from_str(&bytes).expect("role roundtrips");
            assert_eq!(role, back);
        }
        let usage = Usage {
            input: 1,
            output: 2,
            cache_read: 3,
            cache_write: 4,
            reasoning_output: 5,
        };
        let bytes = serde_json::to_string(&usage).expect("usage serializes");
        let back: Usage = serde_json::from_str(&bytes).expect("usage roundtrips");
        assert_eq!(usage, back);

        let message = Message {
            role: Role::User,
            content: blocks,
        };
        let bytes = serde_json::to_string(&message).expect("message serializes");
        let back: Message = serde_json::from_str(&bytes).expect("message roundtrips");
        assert_eq!(message, back);
    }

    /// The wire tag is "type" — a block without the tag, or with an unknown
    /// one, is a typed error, never a string pass-through.
    #[test]
    fn pinned_content_block_tag_is_typed() {
        assert!(
            serde_json::from_str::<ContentBlock>(r#"{"text":"x"}"#).is_err(),
            "a block without its type tag is refused"
        );
        assert!(
            serde_json::from_str::<ContentBlock>(r#"{"type":"not_a_block"}"#).is_err(),
            "an unknown block tag is refused"
        );
    }
}
