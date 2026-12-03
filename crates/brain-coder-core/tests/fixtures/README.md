# SSE fixtures — HAND-AUTHORED, not recorded traffic

Every fixture here was written by hand against the providers' DOCUMENTED
wire shapes (OpenAI chat-completions `stream_options.include_usage`;
Anthropic messages raw stream events; OpenAI Responses typed event
stream) and gjc's provider sources (`openai-completions.ts`
:775-785/:1208/:1407-1444, `anthropic.ts` :1041-1085/:1191-1212,
`openai-responses-shared.ts` :509-1113 — gjc v0.22.3, the wire-port round).
No test in this crate hits a network; nothing here
claims to be recorded provider traffic. A fixture that WAS recorded from a
live provider must say so in its own header and name the recording date.

Wire shapes the fixtures pin:

- OpenAI: `data: {json}\n\n` frames, terminator `data: [DONE]\n\n`,
  optional `: comment` keep-alive lines, `choices[0].delta` carrying
  `content` / `reasoning_content` / `tool_calls[{index,id,function:{name,arguments}}]`,
  `finish_reason`, and a usage chunk (`stream_options.include_usage`).
- Anthropic: `event: {type}\ndata: {json}\n\n` pairs — `message_start`
  (input usage), `content_block_{start,delta,stop}`
  (`text_delta` / `thinking_delta` / `input_json_delta.partial_json`),
  `message_delta` (cumulative `usage.output_tokens` + `stop_reason`),
  `message_stop`. A stream that ends before `message_stop` is an
  envelope error (the gjc law).
- OpenAI Responses (`openai-responses/`): `event: {type}\ndata: {json}\n\n`
  pairs, the `type` repeated in the payload — `response.created`,
  `response.output_item.added` (`reasoning` / `message` /
  `function_call` items), `response.reasoning_summary_part.added`,
  `response.reasoning_summary_text.delta`, `response.reasoning_summary_part.done`
  (a paragraph break), `response.function_call_arguments.{delta,done}`,
  `response.output_text.delta`, `response.output_item.done` (the CANONICAL
  item — the source of a call's arguments), and exactly one terminal
  `response.completed` / `response.incomplete` carrying `response.status`
  and `response.usage` (`input_tokens_details`, `output_tokens_details`).
  A stream that ends without a terminal event is a protocol error; an
  `error` event or a `failed`/`cancelled` status is an upstream error; an
  `incomplete` response pauses and any call still open hands the assembler
  its partial bytes (refused there, never executed).
- Ollama chat (`ollama-chat/`, rp8-replan W4): NDJSON, one JSON object per
  line (`application/x-ndjson`), no `data:` prefix and no terminator line.
  Each line carries `message` (`role`, `content`, `thinking`,
  `tool_calls[{id?, function:{index?, name, arguments}}]`, where
  `arguments` is a JSON object on Ollama and a JSON string on some
  compatible servers) and `done`; the last line has `done: true`,
  `done_reason` (`stop` / `length` / `tool_calls` / absent) and the counts
  `prompt_eval_count` / `eval_count`. An `{"error": "..."}` line is an
  upstream failure. A stream without its `done` line is a protocol error;
  a `length` stop, or string arguments that are not complete JSON, pause
  the message so the call never runs. Shapes from Ollama's documented
  `/api/chat` stream and gjc's `ollama.ts` plus its
  `ollama-truncated-toolcall` tests (gjc v0.22.3).
