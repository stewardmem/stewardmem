# SSE fixtures — HAND-AUTHORED, not recorded traffic

Every fixture here was written by hand against the providers' DOCUMENTED
wire shapes (OpenAI chat-completions `stream_options.include_usage`;
Anthropic messages raw stream events) and gjc's provider sources
(`openai-completions.ts` :775-785/:1208/:1407-1444, `anthropic.ts`
:1041-1085/:1191-1212). No test in this crate hits a network; nothing here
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
