# Choosing an entry and checking results

Keep the quoted runner, environment and asset ID from Connect. Change only the entry and the requested arguments.
- `query` accepts recognized read-only commands in either mode.
- `auto` runs ordinary changes only in auto-ops. Use `exec` for ordinary changes in confirm-changes.
- `danger` requires fresh one-time approval for each high-risk change in either mode. Show the target, action and impact first.
- If the runner rejects a wrong entry, review `suggestedEntry` and the scope before proceeding. Never switch modes to bypass a check.

## One-time approval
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
