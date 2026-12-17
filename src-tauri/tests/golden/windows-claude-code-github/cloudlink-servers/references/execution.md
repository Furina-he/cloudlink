# Choosing an entry and checking results

Keep the quoted runner, environment and asset ID from Connect. Change only the entry and the requested arguments.
- `query` accepts recognized read-only commands in either mode.
- `auto` runs ordinary changes only in auto-ops. Use `exec` for ordinary changes in confirm-changes.
- `danger` requires fresh one-time approval for each high-risk change in either mode. Show the target, action and impact first.
- If the runner rejects a wrong entry, review `suggestedEntry` and the scope before proceeding. Never switch modes to bypass a check.

## One-time approval
- Windows Claude Code CLI 2.1.332+ (signed interactive build): the user can register the local adapter once in PowerShell, then restart Claude Code:

    claude mcp add --scope user --transport stdio cloudlink -- 'C:/Users/me/.cloudlink/bin/cloudlink-guard.exe' consent-stdio

- For `exec`, `danger` or a confirmation-required `put`, call `mcp__cloudlink__change` with `entry`, `envId`, `assetId`, and `args` (one SSH command or separate CLI arguments). Keep the same working directory, use `tool: "git"` for Git. Review the target and action, then check Allow once and accept. Plain CLI, headless runs, and clients without this channel pause these changes.
- The host must verify the user's choice for this exact action. Permanent permissions, skipped prompts and model-supplied tokens cannot authorize it.
- Approval expires after 5 minutes and permits at most one start. A changed account, target, input or policy invalidates it.
- A `paused` result means the change did not start. Explain why, keep authorized queries available and never resubmit it through another tool.
- Cancellation and rejection leave the change unstarted. Restarting CloudLink never approves or resumes an old request.

## Timeouts and unknown results
- A timeout may leave remote work running; inspect rather than retry. Never replay unknown results.
- Output streams are bounded and not saved by default.

## When the runner refuses
The runner verifies local policy and routes even after the desktop exits. If checks are unavailable, report the issue and inspect the same runner with `status`:

    'C:/Users/me/.cloudlink/bin/cloudlink-guard.exe' status

PowerShell:

    & 'C:/Users/me/.cloudlink/bin/cloudlink-guard.exe' status
