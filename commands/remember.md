---
description: Save a one-line memory into the shared memHub brain
argument-hint: <what to remember> (optional: --parent node:id)
allowed-tools: mcp__memhub__memhub_find_nodes, mcp__memhub__memhub_save_note, mcp__plugin_memhub_memhub__memhub_find_nodes, mcp__plugin_memhub_memhub__memhub_save_note
---

Save the given text as a note in the shared memory so every agent across sessions and models can recall it.

Text: $ARGUMENTS

If the text mentions an existing project, topic or file, first call `memhub_find_nodes` on the most distinctive noun. Then call `memhub_save_note` once with `model: "claude-code"`, `tags: ["user"]`, and `parent` set to the best node id (or the `--parent` value if given). Keep the note distilled (decision/fact/state), never a transcript.
