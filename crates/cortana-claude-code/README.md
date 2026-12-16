# cortana-claude-code

Open `ClaudeCode` with the executable, its extra arguments, a registry path, and an application-provided `Approver`. Register the returned tools on the agent. Each `claude_code` call launches one local Claude Code turn using the owner's Claude Code login and settings.

Start a session with an absolute working directory, a short title, and a self-contained prompt. Continue related work with the session ID, and supply a title again to update its purpose. List recent sessions with `claude_code_sessions`. The JSON registry records recent prompts and replies, how many turns Cortana has sent, the last context size, and session metadata. Claude Code keeps the full history in its own storage.

The approver receives each permission request with its `ToolContext`, session, and an `OwnerWait` handle. Call `wait.enter()` just before asking the owner. Automatic decisions leave the task running without reporting an owner wait. Only `Approval::AllowAlways` applies the proposed rules and directories.

Each question goes to `Approver::answer` with the same tool context, session and wait handle. Return an exact option label, multiple labels joined by `, `, or custom text. Returning `None` skips the remaining group. A group answered automatically emits no wait events. Call `wait.enter()` when forwarding a question to produce one wait and resume pair for the group. Dropping a turn ends its Claude Code process and makes the session available again.
