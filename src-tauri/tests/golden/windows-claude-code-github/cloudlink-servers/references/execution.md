# Choosing an entry and checking results

Keep the quoted runner, environment and asset ID from Connect. Change only the entry and the requested arguments.
- `query` accepts recognized read-only commands in either mode.
- `auto` runs ordinary changes only in auto-ops (including heredoc/redirect config writes). Use `exec` for ordinary changes in confirm-changes.
- `danger` is for high-risk changes and credential access/migration in either mode. Show the target, action, and impact first and confirm with the user.
- Entries are monotonic (`danger >= exec >= auto >= query`): a lower-risk entry rejects higher-risk commands and returns `suggestedEntry`; a higher-risk entry can also run lower-risk commands without an entry error. Never switch resource modes to bypass a check.

## Local confirmation and guard boundaries
- **Claude Code**: CloudLink's `PreToolUse` hook silently allows `query` and `auto-ops` routine `auto`, prompts for native confirmation (`ask`) on `exec`, `danger`, `put`, credential `get`, and recognized direct commands, and runs directly once you allow.
- **Other local Agents** (Antigravity, Codex, Cursor, etc.): local CLI calls do not block with `paused` and require no external approval channel. Explain the target, command, and risk in chat; once the user confirms (including replying to continue after `execution-entry-mismatch`), run `exec`, `danger`, `put`, or credential `get` directly via this runner instead of refusing or asking the user to run it manually.
- **Always hard-denied**: cloud account/identity mismatches, out-of-scope or excluded resources/repositories, modifying CloudLink's own runtime/policy files, and unsafe local file paths (path traversal, symlinks/reparse points, or paths outside allowed roots).
- **Audit & secrets**: every local runner call is logged with redacted commands and risk tags (stdout/stderr are not stored). Never write secrets or credentials into shared memory, task handoffs, or Skill files.
- **Remote MCP**: external remote MCP clients remain strictly gated by verified one-time consent (`paused` when unverified) and hard-block credential reads, repo deletion, and default-branch force-pushes.

## Timeouts and unknown results
- A timeout may leave remote work running; inspect rather than retry. Never replay unknown results.
- Output streams are bounded and not saved by default.

## When the runner refuses
The runner verifies local policy and routes even after the desktop exits. If checks are unavailable, report the issue and inspect the same runner with `status`:

    'C:/Users/me/.cloudlink/bin/cloudlink-guard.exe' status

PowerShell:

    & 'C:/Users/me/.cloudlink/bin/cloudlink-guard.exe' status
