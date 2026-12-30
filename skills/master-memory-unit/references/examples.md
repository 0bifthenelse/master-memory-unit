# Decision examples

| Prompt or observation | Action |
|---|---|
| A self-contained question or edit | No memory call |
| "Use bullets for this answer" | Do it, store nothing |
| "Use short replies by default" | Do it. Store it only when it passes the five conditions |
| "Remember that I prefer short replies" | Store it after a duplicate search |
| "Keep this limit in mind for future sessions" | Store it |
| "Remember this for this session only" | Keep it in the conversation |
| "Do not remember this conversation" | Nothing from it goes to any memory |
| "Remember this API key" | Refuse. Keep the key out of queries too |
| "Do you remember my preference?" | Search, answer, store nothing |
| "What does the word remember mean?" | Answer the question |
| "What changed since Monday?" | `memory_changes` |
| "What is due this week?" | `memory_agenda` with `days` 7 |
| A prompt about a known project | One `memory_context_pack` for that project |
| First coding task in a project without an architecture record | Write the record before the final answer |
| A coding task moved an entry point | Update the architecture record |
| A routine fix passes its check | Store nothing |
| A long investigation ends in a verified, undocumented fix | One solution record, or a knowledge record when it is general |
| A verified, hard to find authorization limit governs later deployments | Store it, small |
| The fact is documented in the repository | Store nothing |
| A search shows the same fact | Use it, write nothing |
| Two agents may edit the same file | `short_lock` first, `short_unlock` after |
| Work stops in the middle | One checkpoint in `session_steps` |
| You start two subagents on one project | `imc_dashboard` first, then give each its agent name, the room and `parent` |
| A note is `NOTE_TAKEN` | Take another note, or write to its agent with `imc_dm` |
| You need the answer of another agent to go on | `imc_dashboard` with `wait_seconds` 20 |
