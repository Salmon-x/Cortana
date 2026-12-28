# cortana-topic

Create `Topics::new(store, config)` with the agent's tape store and `TopicsConfig::new(judge, title_model, summarizer, context_tokens)`. Pass a positive context budget. Cortana supplies its main OpenAI-compatible model for routing, with reasoning parameters and reasoning replay disabled. These model calls use no tools.

Call `route` or `route_with_activity` before running the agent. Pass a map of topic IDs to `TopicActivity` for running turns, pending interjections and queued requests. Use `route_in_space` to include background tasks, approvals and optional clarification.

Routing reads about 16 recent owner turns per candidate, including visible Cortana replies across compaction checkpoints, the opening request and the latest summary. For multiple candidates, routing and clarification also show a chronological timeline of the latest 16 owner turns across candidates, including prompts awaiting recording. Message and character limits bound both views. The model compares candidates in one call so it can resolve references against the immediately preceding exchange.

`RouteHint` supports automatic routing, a new topic, an explicit topic ID, and context from an unrecognized quote. Routing considers up to five candidates, prioritizing owner-facing work. Active work stays eligible past the 24-hour dormancy threshold. An explicit ID can wake a dormant topic. The default routing deadline is 30 seconds. If the model fails or returns an invalid answer, routing falls back to the most recent idle candidate or opens a new topic if the first candidate is running or queued. A clear short continuation can fall back to a single very recent candidate. Fallbacks are marked uncertain.

Each conversation's ledger records title and activity changes and recent associations for owner messages, Telegram replies, and tasks. The first topic uses the original conversation tape. Later topics use `{conv}~t{n}`. The host schedules turns, can generate titles with `generate_title`, and can add a summary of other active topics with `other_topics_prompt`.

Pass `TopicState` in the run state under `TOPIC_STATE_KEY` to make the topic available through `run_topic`.

## Compaction

With exclusive access to the topic tape, call `compact_with_input` before a turn to account for the incoming text. Register `Compactor` to compact context during longer runs. `Topic::hook` uses the same pre-run engine for single-tape routing. Both hooks replay version 2 checkpoints, verbatim tails, and pruned tool results with the default `LastAnchor` context. Set `AgentBuilder::context(Arc::new(CompactContext))` to replay compaction on agents without these hooks or to make compacted messages available to earlier hooks.

Compaction first tries to shorten older tool output by recording a prune event. Over-budget context can then produce a version 2 compact anchor containing a pinned goal, directives and facts, working progress, and a coverage range. The model receives the checkpoint followed by any recent verbatim steps that fit the tail budget. The continuation instruction for an active run is part of the handoff message. Legacy string checkpoints replay as before and can upgrade at the next checkpoint.

The summarizer returns a JSON delta. Cortana validates owner provenance for goal and directive changes, preserves existing pins, and records archive references when facts or directives need to be removed from the active window. An unparseable reply preserves the pins and supplies a bounded next step. An empty reply, error, or timeout leaves the current messages in use. In-run summarization retries after 4, 8, then at most 16 steps. The default deadline is 60 seconds per attempt.

The original records stay on tape. Handed-off ranges and shortened tool results carry references that `transcript_search` and `transcript_read` can recover for conversations, tasks, and dreaming. A shortened result links to a `limit=1` read. Use the returned `char_offset` to continue paging through longer results.
