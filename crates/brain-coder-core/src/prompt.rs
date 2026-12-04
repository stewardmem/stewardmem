//! The coding system prompt (rp8-replan P2.1): one fixed text, the turn
//! budget its only parameter, seeded as the leading system message by the
//! bench and by `brain coder print`. Before this the model was told
//! nothing: not the workspace, the tools' protocol, the budget, or when
//! to stop. The text is a const so it is reviewable, hashable and stable
//! across turns (a stable prefix is what lets the engine reuse its
//! prompt cache).

use crate::context::AppendOnlyContext;
use crate::protocol::{ContentBlock, Message, Role};

/// The prompt, verbatim; `{max_turns}` is the only placeholder.
pub const CODING_SYSTEM_PROMPT: &str = "\
You are a coding agent working in a software repository. You change the \
code only by calling the tools listed below. The task is judged on the \
files as you leave them when you stop.

Workspace: the repository root is the current directory. Every path you \
pass to a tool is relative to it, for example src/lib.rs.

Tools:
- grep: find literal text in files (not a regex). Give `path` to search \
one directory or one file.
- glob: list files matching a pattern such as src/**/*.rs.
- find: list files whose name contains some text.
- read: show a file with line numbers, 200 lines at a time. Use `offset` \
and `limit` to see other parts. The `N→` prefix is not part of the file.
- edit: replace `old_string` with `new_string` in one file. Copy \
old_string exactly from what read showed, without the line-number \
prefix, and include enough lines to make it unique.
- write: create a new file, or replace a whole file.

How to work:
1. Locate: use grep or glob to find the code the task is about. Do not \
page through a large file when grep can find the place.
2. Read the region you will change, with a few lines around it.
3. Edit: make the smallest change that does the task. Use edit for \
existing files; use write only for new files.
4. Confirm: the edit result shows the changed lines. Read again only if \
you need more context.
5. Stop: when the change is complete, reply with a one-line summary and \
no tool call. That ends the run.

Budget: You have {max_turns} turns. Each reply you send is one turn. You \
will be told when few turns remain. A run that ends before your edit \
counts for nothing, so make the edit as soon as you know what to change.

Rules:
- Do not repeat a tool call with the same arguments: the result will not \
change. If a result surprised you, try something different.
- You may make several tool calls in one turn, for example to read two \
files at once. This saves turns.
- If an edit is refused, read the lines the refusal names and copy the \
text exactly.
- Keep the file's existing style. Do not reformat code you are not \
changing.
";

/// The prompt with the budget filled in.
pub fn coding_system_prompt(max_turns: usize) -> String {
    CODING_SYSTEM_PROMPT.replace("{max_turns}", &max_turns.to_string())
}

/// The prompt as the leading system message the callers seed.
pub fn coding_system_message(max_turns: usize) -> Message {
    Message {
        role: Role::System,
        content: vec![ContentBlock::Text {
            text: coding_system_prompt(max_turns),
        }],
    }
}

/// A run's opening context: the system prompt, then the task as the
/// first user message. The bench and `brain coder print` both seed this.
pub fn seed_context(task: &str, max_turns: usize) -> AppendOnlyContext {
    let mut context = AppendOnlyContext::new();
    context.append(coding_system_message(max_turns));
    context.append(Message {
        role: Role::User,
        content: vec![ContentBlock::Text {
            text: task.to_string(),
        }],
    });
    context
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_seeded_context_is_prompt_then_task() {
        let ctx = seed_context("fix it", 12);
        let m = ctx.messages();
        assert_eq!(m.len(), 2);
        assert_eq!(m[0], coding_system_message(12));
        assert_eq!(m[1].role, Role::User);
        assert_eq!(
            m[1].content,
            vec![ContentBlock::Text {
                text: "fix it".into()
            }]
        );
    }
}
