// Mock 的总 Skill 渲染（PRD 5.2、5.3、5.6）。只为界面提供接近真实的内容，真正的渲染在 Rust 编译器
import type { Asset, CliAsset, EnvId, Project, ProjectLinkRole, ServerAsset, Settings, SkillConfig } from "@/bindings"
import { relationLines } from "./relations"
import { handleOf, isCli, isServer } from "@/stores/assets"

const BUILTIN_RULES = [
  "Before accessing, inspecting, or migrating credential files (`.env`, `*.pem`, `*.key`, `id_*`, `/etc/shadow`, `~/.ssh/`, `docker inspect`, `env`, CLI secret exports), explain the target and risk to the user and get confirmation first. Never echo secrets unnecessarily, and never write secrets or credentials into this Skill, shared memory, or task handoffs.",
  "Never ask for or record passwords, private keys or IP addresses in documentation; use the Connect entry in the resource's details file.",
  'If a host does not match its details file, report the difference to the user instead of "fixing" the server to match the document.',
  "If CloudLink's guard hard-denies a command (`hardDenied: true`, such as an out-of-scope target, wrong cloud account, or CloudLink runtime protection), report it to the user and never work around it. An `execution-entry-mismatch` (`hardDenied: false`) is NOT a hard block: once the user confirms in chat (or immediately for `auto`), re-run the same CloudLink runner with `suggestedEntry` instead of asking the user to run it manually.",
]

const HEALTH_CHECK = `# Health check

Check the servers the user asked about; if none were named, check every server in the overview table. Read each server's details first and use its Connect entry for one remote command, then report one table: server, status (OK / attention / unreachable), findings. Do not fix anything; list suggested actions separately and wait for the user.

For every server, pass each quoted remote command below after \`--\` in its absolute CloudLink runner Connect entry. Do not replace that entry with direct SSH, in either mode. Keep the stable resource ID and use the PowerShell variant when applicable. Use \`query\` for these checks.

    ssh <alias> 'uptime; nproc; free -m; df -hP -x tmpfs -x devtmpfs -x overlay -x squashfs; docker ps -a --format "{{.Names}}\\t{{.Status}}"; systemctl --failed --no-legend --plain; journalctl -p err --since "24 hours ago" --no-pager | tail -n 30'

Mark a server as attention when:
- any filesystem is at 85% or more
- available memory is under 10% of the total
- the 1-minute load is above the number of CPU cores
- a container is exited, restarting or unhealthy (compare with the services in the details file)
- a systemd unit has failed
- the same error repeats in the last 24 hours

Certificates: for each site in the server's details file, run on that server

    ssh <alias> 'echo | openssl s_client -connect 127.0.0.1:443 -servername <site> 2>/dev/null | openssl x509 -noout -enddate'

and mark certificates that expire within 14 days.

If a command is missing on a server (no docker, no systemd), skip it and say so. If a server is unreachable, report it and continue with the next one.

## Continuous health history
When continuous monitoring is enabled for a server, query cached historical metrics, anomaly events, and explicit collection gaps read-only through the same CloudLink runner (without recompiling this skill and strictly within this target's authorized resources):
- \`<runner> monitor overview --env <env> --target <target> --window-hours 24\`
- \`<runner> monitor history --env <env> --target <target> --asset <asset-id> --window-hours 24\`
- \`<runner> monitor events --env <env> --target <target> --window-hours 24\`

Report the returned source, observed time, coverage, and any collection gaps honestly; do not treat missing intervals as healthy.
`

const code = (s: string) => `\`${s.slice(0, 128)}\``
const oneLine = (s: string) =>
  s
    .split(/\r?\n/)
    .map((l) => l.trim())
    .filter(Boolean)
    .join(" ")
const cell = (s: string) => {
  const one = oneLine(s)
  return one ? one.replaceAll("|", "\\|") : "-"
}
const portText = (p: ServerAsset["services"][number]["ports"][number]) =>
  `${p.hostIp}:${p.hostPort}->${p.containerPort}${p.proto === "udp" ? "/udp" : ""}`

export const isDefaultAlias = (alias: string) => /^cloudlink-\d+$/i.test(alias.trim())

export function skillHandle(a: Asset): string {
  if (!isServer(a) || a.export.resolvedConnection) return handleOf(a)
  const alias = a.connection.sshAlias.toLowerCase()
  const privateAlias = [a.connection.host, a.connection.resolved?.hostname].some((host) =>
    host && !a.servedHostnames.some((site) => site.toLowerCase() === host.toLowerCase()) &&
    [host.toLowerCase(), host.replace(/[.:]/g, "-"), host.replace(/[.:]/g, "_")].some((value) => alias.includes(value.toLowerCase()))
  )
  return privateAlias ? `server-${a.id.toLowerCase().replaceAll("_", "-")}` : handleOf(a)
}

const displayName = (a: Asset) => oneLine(a.name) || skillHandle(a)

function semanticAlias(a: ServerAsset): string | undefined {
  const raw = a.connection.sshAlias.trim()
  if (!raw || isDefaultAlias(raw)) return undefined
  const pub = skillHandle(a)
  if (pub !== raw) return undefined
  const name = oneLine(a.name)
  if (!name || name.toLowerCase() === pub.toLowerCase()) return undefined
  return pub
}

function descriptionSubject(a: Asset): string {
  const name = displayName(a)
  const alias = isServer(a) ? semanticAlias(a) : undefined
  return alias ? `${name} / ${alias}` : name
}

function overviewLabel(a: Asset): string {
  const name = cell(displayName(a))
  const alias = isServer(a) ? semanticAlias(a) : undefined
  return alias ? `${name} (${code(alias)})` : name
}

function detailHeading(a: Asset): string {
  const name = displayName(a)
  const alias = isServer(a) ? semanticAlias(a) : undefined
  return alias ? `${name} (${alias})` : name
}

function runnerPath(settings: Settings, envId: EnvId): string {
  return `${inboxPath(settings.dataDir, envId).slice(0, -"/inbox".length)}/bin/cloudlink-guard.exe`
}

function runnerCommand(settings: Settings, envId: EnvId, op: string, assetId?: string, tail = "", powershell = false): string {
  const path = runnerPath(settings, envId)
  const quote = (s: string) => powershell ? `'${s.replaceAll("'", "''")}'` : `'${s.replaceAll("'", "'\\''")}'`
  return `${powershell ? "& " : ""}${quote(path)} ${op}${op === "status" ? "" : ` --env ${quote(envId)}`}${assetId ? ` --asset ${quote(assetId)}` : ""}${tail ? ` ${tail}` : ""}`
}

function entryLines(settings: Settings, envId: EnvId, op: string, assetId?: string, tail = ""): string[] {
  return ["", `    ${runnerCommand(settings, envId, op, assetId, tail)}`, ...(envId === "windows" ? ["", "PowerShell:", "", `    ${runnerCommand(settings, envId, op, assetId, tail, true)}`] : []), ""]
}

/** 详情文件名：别名转小写，非法字符换成连字符；重名时后创建的加 -2（5.3）。两份固定的参考文件占着自己的名字 */
export function detailNames(assets: Asset[]): Map<string, string> {
  const out = new Map<string, string>()
  const used = new Set<string>(["health-check", "execution"])
  ;[...assets]
    .sort((a, b) => a.createdAt.localeCompare(b.createdAt))
    .forEach((a) => {
      const base = skillHandle(a).toLowerCase().replace(/[^a-z0-9-]/g, "-")
      let name = base
      for (let n = 2; used.has(name); n++) name = `${base}-${n}`
      used.add(name)
      out.set(a.id, name)
    })
  return out
}

/** 笔记收件箱的绝对路径：Windows 环境渲染成 C:/…；WSL 中指向 Windows 侧的同一个目录（F-308） */
export function inboxPath(dataDir: string, envId: EnvId): string {
  const forward = dataDir.replace(/\\/g, "/")
  if (envId === "windows") return `${forward}/inbox`
  const m = /^([A-Za-z]):\/(.*)$/.exec(forward)
  return m ? `/mnt/${m[1].toLowerCase()}/${m[2]}/inbox` : `${forward}/inbox`
}

/** 云平台勾选的范围（未勾选的不进入产物，F-104 AC3） */
const scopeNames = (a: CliAsset) => a.cli.scope.filter((x) => x.selected).map((x) => x.name)

/** 云平台／GitHub 写入 description 与总览表时的精简范围概括（P10d）：超过 3 项不再全量平铺 */
function compactCliScope(a: CliAsset): string {
  const items = scopeNames(a)
  const n = items.length
  if (a.cliProvider === "github") {
    const owner = oneLine(a.github?.owner?.login ?? "") || oneLine(a.account ?? "")
    if (n === 0) return owner
    if (n <= 3) return items.join(", ")
    return owner ? `${owner}, ${n} repos` : `${items.slice(0, 3).join(", ")} +${n - 3} more`
  }
  if (n === 0) return ""
  if (n <= 3) return items.join(", ")
  return `${items.slice(0, 3).join(", ")} +${n - 3} more`
}

function role(a: Asset): string {
  if (a.type === "cli") return [a.summary.trim(), compactCliScope(a)].filter(Boolean).join("; ")
  const sites = a.servedHostnames.filter((h) => !a.summary.includes(h))
  return [a.summary.trim(), sites.length ? `serves ${sites.join(", ")}` : ""].filter(Boolean).join("; ")
}

/** 用途留空、也没有站点或范围可写时的替代说明：服务器兜底列出探测到的服务名 */
function standIn(a: Asset, withServices: boolean): string {
  if (a.type === "vps" && withServices) {
    const names = [...a.services]
      .filter((s) => !s.missing)
      .sort((x, y) => Number(y.critical) - Number(x.critical))
      .map((s) => s.name)
      .filter((n) => /^[A-Za-z0-9._@-]{1,64}$/.test(n) && !/ignore[\s_-]*(all[\s_-]*)?previous|system[\s_-]*prompt/i.test(n))
      .slice(0, 5)
    if (names.length) return `runs ${names.map(code).join(", ")}`
  }
  return ""
}

const roleOrStandIn = (a: Asset) => role(a) || standIn(a, true)

/** frontmatter 的值写成 YAML 双引号字符串：用途里的冒号、井号、引号不能让严格的解析器拒收整份 Skill */
const yamlString = (s: string) => `"${s.replace(/\\/g, "\\\\").replace(/"/g, '\\"').replace(/[\p{Cc}\u2028\u2029\ufeff]/gu, " ")}"`

/**
 * description（F-201 AC2）：超过 1024 字符时依次去掉站点名、缩短用途、只列前若干台并注明其余数量。
 * 只写「有什么、管什么」，不写档位：档位随时会切，而 description 在会话开始时就加载了
 */
export function description(assets: Asset[], projects: { name: string }[] = []): { text: string; rawChars: number } {
  const item = (a: Asset, withRole: boolean, short: boolean) => {
    const r = (withRole ? role(a) : a.summary.trim()) || standIn(a, withRole)
    const text = short && r.length > 40 ? `${r.slice(0, 39)}…` : r
    const subj = descriptionSubject(a)
    return text ? `${subj} (${text})` : subj
  }
  const hasServer = assets.some((a) => a.type === "vps")
  const hasCli = assets.some((a) => a.type === "cli")
  // 接了 GitHub 时，仓库相关的任务也要能触发这份 Skill（F-110）
  const hasGithub = assets.some((a) => a.type === "cli" && a.cliProvider === "github")
  const hasCloud = assets.some((a) => a.type === "cli" && a.cliProvider !== "github")
  const servers = hasServer || !hasCli
  const subject = hasServer && hasCli ? "servers and cloud platforms" : hasCli ? "cloud platforms" : "servers"
  const targetWords = [...(servers ? ["servers", "sites"] : []), ...(hasCloud ? ["cloud projects"] : []), ...(hasGithub ? ["repositories"] : [])]
  const targets = targetWords.length > 1 ? `${targetWords.slice(0, -1).join(", ")} or ${targetWords.at(-1)}` : targetWords[0]
  const topicWords = ["deployments", "logs", ...(servers ? ["Docker containers"] : []), ...(hasCloud ? ["DNS"] : [])].join(", ")
  const topics = servers ? `${topicWords}, configuration, troubleshooting, or a health check of the servers` : `${topicWords}, configuration or troubleshooting`
  const wrap = (list: string) => `The user's ${subject} and how to operate them — ${list}. Use for any task on these ${targets}: ${topics}.`
  const projectNames = projects.map((p) => oneLine(p.name)).filter(Boolean)
  const projectSuffix = projectNames.length
    ? `; projects: ${projectNames.length <= 3 ? projectNames.join(", ") : `${projectNames.slice(0, 3).join(", ")} +${projectNames.length - 3} more`}`
    : ""
  const baseFull = wrap(assets.map((a) => item(a, true, false)).join(", "))
  if (projectSuffix) {
    const withPrj = wrap(`${assets.map((a) => item(a, true, false)).join(", ")}${projectSuffix}`)
    if (withPrj.length <= 1024) return { text: withPrj, rawChars: withPrj.length }
  }
  if (baseFull.length <= 1024) return { text: baseFull, rawChars: baseFull.length }
  for (const [withRole, short] of [[false, false], [false, true]] as const) {
    const t = wrap(assets.map((a) => item(a, withRole, short)).join(", "))
    if (t.length <= 1024) return { text: t, rawChars: baseFull.length }
  }
  for (let n = assets.length - 1; n > 0; n--) {
    const t = wrap(`${assets.slice(0, n).map((a) => item(a, false, true)).join(", ")} and ${assets.length - n} more`)
    if (t.length <= 1024) return { text: t, rawChars: baseFull.length }
  }
  return { text: wrap(`${assets.length} resources`), rawChars: baseFull.length }
}

const SCOPE_WORD = { zone: "DNS zone", worker: "Worker", pages: "Pages project", project: "Project", instance: "Compute instance", repo: "Repository" } as const

/** 同一家接了多个账号时，每条命令都要指明账号（不靠 CLI 当前登录的默认账号） */
const ACCOUNT_FLAG: Record<CliAsset["cliProvider"], (account: string) => string> = {
  cloudflare: (x) => `Target this account on every command: set \`CLOUDFLARE_ACCOUNT_ID\` to the id of \`${x}\` from \`cf auth whoami\`. Do not add \`--profile\`.`,
  vercel: (x) => `Target this team on every command: append \`--scope ${x}\`.`,
  oracle: (x) => `Target this profile on every command: append \`--profile ${x}\`.`,
  github: () => "The repository owner is not the active `gh` login; never switch accounts to expand access. The `gh` identity does not identify SSH Git or custom Git credential helpers.",
}

/** 云平台的详情文件（references/cloudflare.md）：只写勾选的范围和关联的服务器，不写凭据 */
function renderCliDetails(a: CliAsset, aliasById: (id: string) => string | undefined, settings: Settings, envId: EnvId): string {
  const account = a.account ?? Object.values(a.cli.envStates).find((s) => s?.account)?.account
  const scope = a.cli.scope.filter((x) => x.selected)
  const github = a.github
  const snapshot = github?.envStates[envId]
  return [
    `# ${detailHeading(a)}`,
    "",
    `> Mode: ${a.agent.mode}`,
    "",
    "## Connect",
    "Use `query` for inspection. For changes, choose `auto`, `exec` or `danger` as described in `references/execution.md`. Use separate CLI arguments after `--`, without the provider binary or a shell wrapper. Confirm with the user before exporting secrets and never write credentials into shared memory or handoffs:",
    ...entryLines(settings, envId, "query", a.id, "-- <command arguments>"),
    ...(a.cliProvider === "github"
      ? [`- Host: ${code(github?.host ?? "github.com")}`, `- Owner: ${github?.owner ? code(github.owner.login) : "not verified; preserve the historical selection"}`, `- Effective \`gh\` login in this environment: ${snapshot?.identity ? code(snapshot.identity.login) : "not verified"}`, `- Snapshot: ${snapshot?.status ?? "not verified"}. The owner is not the login identity; never switch accounts to expand access. A \`gh\` login does not identify SSH Git or custom Git credential helpers.`]
      : account ? [`- Account: ${account}`, `- ${ACCOUNT_FLAG[a.cliProvider](account)}`] : []),
    ...(a.summary.trim() ? [`- Role: ${a.summary.trim()}`] : []),
    ...(a.guardrails.rules.length ? ["", "## Guardrails (must follow)", ...a.guardrails.rules.map((r, i) => `${i + 1}. ${r.text}`)] : []),
    "",
    ...(a.cliProvider === "github"
      ? [
          "## Repositories",
          github?.mode === "auto" && !github.migrationPending
            ? "Auto scope follows the verified owner: current and future repositories this environment's login can access, including private repositories, except the excluded stable IDs below. Repository renames do not remove an exclusion; a repository transferred out of the owner is no longer in scope. This table is a known snapshot, not an exhaustive future list."
            : "Manual scope: only the selected stable repository IDs represented below. Historical selections never expand automatically; an unverified owner must be confirmed in CloudLink, not inferred from names.",
          ...(github?.mode === "auto" && github.excludedRepoIds.length ? [`Excluded stable repository IDs: ${github.excludedRepoIds.map(code).join(", ")}.`] : []),
          "A valid login does not mean the repository scope was completely verified. Partial, offline or denied refreshes preserve known history and cannot enlarge authorization. Refresh through this read-only metadata entry before relying on a new repository, changed identity or deployment relation; failure is not permission to switch accounts or broaden scope:",
          ...entryLines(settings, envId, "discover", a.id),
          "| Repository | Default branch | Visibility |",
          "| --- | --- | --- |",
          ...scope.map((x) => `| ${code(x.name)} | ${x.defaultBranch ? code(x.defaultBranch) : "-"} | ${x.visibility ?? "-"} |`),
          "",
          "Deleting repositories, exporting credentials, or force-pushing the default/unspecified branch are high-risk (`danger`) locally (confirm with the user first; still hard-denied over remote MCP) and still require an in-scope repository. Ordinary commits/pushes are not blanket-protected by CloudLink. Deployment relations are collected evidence, not additional authorization.",
          "For the specifically checked high-risk Git operations, use `--tool git` and explicit Git arguments/branch; the runner verifies the actual push remote and repository. This is not an arbitrary local-program runner:",
          ...entryLines(settings, envId, "danger", a.id, "--tool git -- <git arguments>"),
        ]
      : a.cloudScope?.mode === "auto"
        ? [
            "## Resources",
            "Auto scope follows this account: current and future resources this account can access (including products not listed below), except any excluded items.",
            ...(a.cloudScope.excludedIds.length
              ? [
                  `Excluded resources (do not touch): ${a.cloudScope.excludedIds
                    .map((id) => {
                      const item = a.cli.scope.find((x) => x.id === id)
                      return item ? `${code(item.name)} (${code(item.id)})` : code(id)
                    })
                    .join(", ")}.`,
                ]
              : []),
            ...(scope.length
              ? [
                  "",
                  "Known snapshot (not an exhaustive list):",
                  "",
                  "| Kind | Name | Linked server |",
                  "| --- | --- | --- |",
                  ...scope.map((x) => `| ${SCOPE_WORD[x.kind]} | ${code(x.name)} | ${(x.linkedAssetId && aliasById(x.linkedAssetId)) || "-"} |`),
                ]
              : []),
          ]
        : [
            "## Scope",
            "Only operate on these resources; ask the user before touching anything else in the account.",
            "| Kind | Name | Linked server |",
            "| --- | --- | --- |",
            ...scope.map((x) => `| ${SCOPE_WORD[x.kind]} | ${code(x.name)} | ${(x.linkedAssetId && aliasById(x.linkedAssetId)) || "-"} |`),
          ]),
    "",
  ].join("\n")
}

/** 每台服务器的详情文件（5.2 的 references/hk-edge.md） */
export function renderDetails(a: ServerAsset, settings: Settings, envId: EnvId): string {
  const f = a.facts
  const critical = a.services.filter((s) => s.critical)
  const rules = [
    ...a.guardrails.rules.map((r) => r.text),
    ...critical.map((s) => `Stopping or restarting the ${code(s.name)} ${s.kind === "docker" ? "container" : "service"} is high risk (critical); request the user's one-time approval through the CloudLink runner`),
  ]
  const system = [
    f.os,
    f.cpuCores && f.memoryTotalMiB ? `${f.cpuCores} vCPU / ${Math.round(f.memoryTotalMiB / 1024)} GB RAM` : null,
    f.panel ? `managed by ${f.panel.type === "1panel" ? "1Panel" : "aaPanel (BT)"} (${f.panel.installPath})` : null,
  ].filter(Boolean)
  const snapshot = settings.writeSnapshotTime && a.probe.lastSuccessAt ? ` | Snapshot: ${a.probe.lastSuccessAt.slice(0, 10)}` : ""
  const resolved = a.connection.resolved
  return [
    `# ${detailHeading(a)}`,
    "",
    `> Mode: ${a.agent.mode}${snapshot}`,
    "",
    "## Connect",
    "Use `query` for inspection. For changes, choose `auto`, `exec` or `danger` as described in `references/execution.md`. Pass exactly one quoted remote command after `--`; the stable ID maps to the private SSH configuration. Do not replace this entry with a direct alias:",
    ...entryLines(settings, envId, "query", a.id, "-- '<command>'"),
    ...(system.length ? [`- System: ${system.join(" | ")}`] : []),
    ...(a.summary.trim() ? [`- Role: ${role(a)}`] : []),
    ...(a.export.resolvedConnection && resolved ? [`- Resolved: HostName ${resolved.hostname}, User ${resolved.user}, Port ${resolved.port}`] : []),
    ...(rules.length ? ["", "## Guardrails (must follow)", ...rules.map((r, i) => `${i + 1}. ${r}`)] : []),
    ...(a.paths.length
      ? ["", "## Key directories", "| Key | Path | Purpose |", "| --- | --- | --- |", ...a.paths.map((p) => `| ${p.key} | ${code(p.path)} | ${p.label} |`)]
      : []),
    ...(a.services.length
      ? [
          "",
          "## Services",
          "| Name | Kind | Image | Ports | Role | Critical |",
          "| --- | --- | --- | --- | --- | --- |",
          ...a.services.map(
            (s) =>
              `| ${code(s.name)} | ${s.kind} | ${a.export.image && s.image ? code(s.image) : "-"} | ${s.ports.map((p) => code(portText(p))).join(", ") || "-"} | ${s.role ?? "-"}${s.missing ? " (not seen in last probe)" : ""} | ${s.critical ? "yes" : "no"} |`
          ),
        ]
      : []),
    ...(a.servedHostnames.length ? ["", "## Sites served", a.servedHostnames.map(code).join(", ")] : []),
    ...(a.export.listeningPorts && a.listeningPorts.length
      ? ["", "## Listening ports", ...a.listeningPorts.map((p) => `- ${code(`${p.addr}:${p.port}/${p.proto}`)}`)]
      : []),
    "", "## Single-file transfer", "Only new destination paths, never overwrite, recurse, glob or resume. Upload is a write and binds the source digest; download follows no local links. Local CLI allows credential-file migration after user confirmation and tags the audit log; never write transferred secrets into shared memory or handoffs. Failure may leave remote partial data; do not delete user directories. The remote existence check is not an exclusive safe-publication guarantee.",
    ...entryLines(settings, envId, "put", a.id, "-- '<localFile>' '<remoteFile>'"),
    ...entryLines(settings, envId, "get", a.id, "-- '<remoteFile>' '<localFile>'"),
    "",
    "Live metrics such as free disk or memory are not recorded here; check them on the host when needed (e.g. `df -h`, `free -m`).",
    "",
  ].join("\n")
}

export interface RenderedSkill {
  files: { path: string; content: string }[]
  descriptionChars: number
  rawDescriptionChars: number
  bodyLines: number
  /** 每台服务器的详情文件路径 */
  detailPath: Map<string, string>
}

/** 分级入口、单次许可与结果核对（references/execution.md）；SKILL.md 正文只留一句指向它 */
function renderExecution(settings: Settings, envId: EnvId): string {
  return [
    "# Choosing an entry and checking results",
    "",
    "Keep the quoted runner, environment and asset ID from Connect. Change only the entry and the requested arguments.",
    "- `query` accepts recognized read-only commands in either mode.",
    "- `auto` runs ordinary changes only in auto-ops (including heredoc/redirect config writes). Use `exec` for ordinary changes in confirm-changes.",
    "- `danger` is for high-risk changes and credential access/migration in either mode. Show the target, action, and impact first and confirm with the user.",
    "- Entries are monotonic (`danger >= exec >= auto >= query`): a lower-risk entry rejects higher-risk commands and returns `suggestedEntry`; a higher-risk entry can also run lower-risk commands without an entry error. Never switch resource modes to bypass a check.",
    "",
    "## Local confirmation and guard boundaries",
    "- **Claude Code**: CloudLink's `PreToolUse` hook silently allows `query` and `auto-ops` routine `auto`, prompts for native confirmation (`ask`) on `exec`, `danger`, `put`, credential `get`, and recognized direct commands, and runs directly once you allow.",
    "- **Other local Agents** (Antigravity, Codex, Cursor, etc.): local CLI calls do not block with `paused` and require no external approval channel. Explain the target, command, and risk in chat; once the user confirms (including replying to continue after `execution-entry-mismatch`), run `exec`, `danger`, `put`, or credential `get` directly via this runner instead of refusing or asking the user to run it manually.",
    "- **Always hard-denied**: cloud account/identity mismatches, out-of-scope or excluded resources/repositories, modifying CloudLink's own runtime/policy files, and unsafe local file paths (path traversal, symlinks/reparse points, or paths outside allowed roots).",
    "- **Audit & secrets**: every local runner call is logged with redacted commands and risk tags (stdout/stderr are not stored). Never write secrets or credentials into shared memory, task handoffs, or Skill files.",
    "- **Remote MCP**: external remote MCP clients remain strictly gated by verified one-time consent (`paused` when unverified) and hard-block credential reads, repo deletion, and default-branch force-pushes.",
    "",
    "## Timeouts and unknown results",
    "- A timeout may leave remote work running; inspect rather than retry. Never replay unknown results.",
    "- Output streams are bounded and not saved by default.",
    "",
    "## When the runner refuses",
    "The runner verifies local policy and routes even after the desktop exits. If checks are unavailable, report the issue and inspect the same runner with `status`:",
    ...entryLines(settings, envId, "status"),
  ].join("\n")
}

const PROJECT_ROLE_WORD: Record<ProjectLinkRole, string> = {
  "source-repo": "source",
  deployment: "deployment",
  domain: "domain",
  runtime: "runtime",
  "release-source": "release source",
  dependency: "dependency",
}

function isScopeAuthorizedForSkill(cli: CliAsset, scopeItemId: string): boolean {
  const item = cli.cli.scope.find((x) => x.id === scopeItemId)
  if (!item) return false
  if (cli.cliProvider === "github") {
    const gh = cli.github
    if (gh?.mode === "auto" && !gh.migrationPending) return !gh.excludedRepoIds.includes(item.id)
    return item.selected
  }
  if (cli.cloudScope?.mode === "auto") return !cli.cloudScope.excludedIds.includes(item.id)
  return item.selected
}

/** 项目只向本机 Skill 输出已确认、已核实且已列入当前资源的摘要，绝不写入工作区路径或源码 */
function visibleProjectsForSkill(assets: Asset[], projects: Project[]): { name: string; line: string }[] {
  const byId = new Map(assets.map((a) => [a.id, a]))
  const out: { name: string; line: string }[] = []
  for (const p of projects) {
    const parts: string[] = []
    for (const l of p.links) {
      if (l.status !== "confirmed" || l.verification !== "valid") continue
      const asset = byId.get(l.assetId)
      if (!asset) continue
      if (l.scopeItemId) {
        if (asset.type !== "cli" || !isScopeAuthorizedForSkill(asset, l.scopeItemId)) continue
      }
      const target = l.domain
        ? code(l.domain)
        : l.scopeItemName
          ? l.subpath
            ? `${code(l.scopeItemName)} (${code(l.subpath)})`
            : code(l.scopeItemName)
          : overviewLabel(asset)
      const assetSuffix = l.domain || l.scopeItemName ? ` on ${overviewLabel(asset)}` : ""
      parts.push(`${PROJECT_ROLE_WORD[l.role]}: ${target}${assetSuffix}`)
    }
    if (parts.length === 0) continue
    const title = oneLine(p.name)
    const summary = oneLine(p.summary)
    out.push({
      name: title,
      line: `**${title}** (${code(p.id)})${summary ? `: ${summary}` : ""} — ${parts.join("; ")}`,
    })
  }
  return out
}

/** 总 Skill（5.2）：SKILL.md 排第一，然后是每项资源的详情和两份固定的参考文件。一项都没列入时没有文件 */
export function renderSkill(
  envId: EnvId,
  assets: Asset[],
  config: SkillConfig,
  settings: Settings,
  projects: Project[] = [],
  agentKey = "claude-code"
): RenderedSkill {
  const relationships = relationLines(assets, config)
  const visibleProjects = visibleProjectsForSkill(assets, projects)
  const names = detailNames(assets)
  const detailPath = new Map([...names].map(([id, n]) => [id, `references/${n}.md`]))
  if (assets.length === 0) return { files: [], descriptionChars: 0, rawDescriptionChars: 0, bodyLines: 0, detailPath }
  const desc = description(assets, visibleProjects)
  const snapshot = settings.writeSnapshotTime ? ` | Snapshot: ${new Date().toISOString().slice(0, 10)}` : ""
  const rules = [...BUILTIN_RULES, ...config.conventions.map((c) => c.text)]
  const servers = assets.filter(isServer)
  const clis = assets.filter(isCli)
  const quoteArg = (s: string) => `'${s.replaceAll("'", "'\\''")}'`
  const targetArg = `--target ${quoteArg(agentKey)}`
  const memoryIndex = runnerCommand(settings, envId, "memory index", undefined, targetArg)
  const memorySearch = runnerCommand(settings, envId, "memory search", undefined, `${targetArg} --query '<keywords>'`)
  const memoryRead = runnerCommand(settings, envId, "memory read", undefined, `${targetArg} --id '<id>'`)
  const memoryWrite = runnerCommand(
    settings,
    envId,
    "memory write",
    undefined,
    `${targetArg} --scope asset --asset '<id>' --title '<title>' --content '<note>' --idempotency-key '<request-id>'`
  )
  const handoffList = runnerCommand(settings, envId, "handoff list", undefined, targetArg)
  const handoffLoad = runnerCommand(settings, envId, "handoff load", undefined, `${targetArg} [--task '<id>']`)
  const handoffSave = runnerCommand(
    settings,
    envId,
    "handoff save",
    undefined,
    `${targetArg} --asset '<asset-id>' --title '<title>' --next-step '<step>' --idempotency-key '<request-id>'`
  )
  const body = [
    `# ${servers.length && clis.length ? "Servers and cloud platforms" : clis.length ? "Cloud platforms" : "Servers"}`,
    "",
    `> Generated by CloudLink — do not edit${snapshot}`,
    "",
    "Before operating on any resource, read its details file and use its exact CloudLink runner Connect entry, in both modes. Authentication stays in the local SSH/CLI configuration; never ask for or record passwords, IPs or private keys.",
    ...(servers.length
      ? [
          "",
          "| Name | Role | Details |",
          "| --- | --- | --- |",
          ...servers.map((a) => `| ${overviewLabel(a)} | ${roleOrStandIn(a) || "-"} | \`${detailPath.get(a.id)}\` |`),
        ]
      : []),
    ...(clis.length
      ? [
          "",
          "## Cloud platforms",
          "Only touch the owner/account and scope in each details file. Always use its runner entry, not a bare local CLI. CLI arguments remain separate arguments; do not wrap them in a shell string.",
          "",
          "| Platform | CLI | Role | Details |",
          "| --- | --- | --- | --- |",
          ...clis.map((a) => `| ${overviewLabel(a)} | \`${a.cli.binary}\` | ${roleOrStandIn(a) || "-"} | \`${detailPath.get(a.id)}\` |`),
        ]
      : []),
    ...(relationships.length ? ["", "## How they fit together", ...relationships.map((r) => `- ${r}`)] : []),
    ...(visibleProjects.length
      ? [
          "",
          "## Projects",
          "Project associations provide confirmed cross-resource context only; they never add credentials, local workspace paths, or extra authorization.",
          ...visibleProjects.map((p) => `- ${p.line}`),
        ]
      : []),
    "",
    "## Modes",
    "Each details file states its resource's mode.",
    "- **confirm-changes**: use `query` for inspection and `exec` for routine changes after explaining the target and getting user confirmation.",
    "- **auto-ops**: use `query` for inspection and `auto` for ordinary changes within scope (including heredoc/redirect config writes). Use `danger` for data deletion, explicitly named critical services, opaque scripts, host reboot or shutdown, firewall changes, SSH configuration or stopping sshd, and credential access/migration.",
    "- In both modes, use `danger` for high-risk changes and credential access/migration (`.env`, keys, `docker inspect`, CLI secret exports, repository deletion, default-branch force-push). Always explain the target and impact and get user confirmation first. Out-of-scope targets, wrong cloud accounts, uncertain identities, and CloudLink runtime changes remain strictly denied.",
    "",
    "## Running commands",
    "- Use the absolute runner path and stable resource ID in the details, never a name as a route. Git Bash/WSL and PowerShell examples use their own quoting; do not alter the executable path.",
    "- Identify your actual invoking Agent with `--agent <id>` before `--` in query/auto/exec/danger/put/get/discover when known (e.g. `claude-code`, `antigravity`, `codex`, `cursor`, `gemini-cli`, `windsurf`, `opencode`, `trae`, `kiro`); omit it when unknown. This is a display-only self-report, never approval.",
    "- Entries are monotonic (`danger >= exec >= auto >= query`): `execution-entry-mismatch` with `suggestedEntry` is NOT a hard block—re-run this runner with `suggestedEntry` (`auto` directly; `exec`/`danger` directly on local CLI once the user confirms in chat). No TTY; foreground execution defaults to 90 seconds (`--timeout <seconds>`, maximum 3600).",
    "- In Claude Code, the CloudLink hook prompts for native confirmation on `exec`, `danger`, `put`, and credential `get`, then runs directly once allowed. In other local Agents, explain the target, command, and impact in chat and get user confirmation before running `exec`, `danger`, `put`, or credential `get`. All executions are redacted and logged with risk tags. See `references/execution.md` for entry selection, timeouts, and unknown results.",
    "",
    "## Rules for every resource",
    ...rules.map((r, i) => `${i + 1}. ${r}`),
    "",
    "## Health check",
    "When the user asks for a health check of all or some servers, follow `references/health-check.md` using each resource's Connect entry.",
    "",
    "## Shared memory and handoff",
    "Shared memory and task handoffs are read and updated on demand through the CloudLink runner without recompiling this skill; access stays strictly within this target's authorized resources.",
    "- Before multi-step or follow-up work, search existing wiki pages, links, and unfinished task handoffs first (read only the entries you need):",
    `  - \`${memoryIndex}\``,
    `  - \`${memorySearch}\``,
    `  - \`${memoryRead}\``,
    `  - \`${handoffList}\``,
    `  - \`${handoffLoad}\``,
    `- When a task produces durable findings (deployment steps, config paths, root causes, pitfalls), update an existing matching page with \`--id '<id>' --expected-revision <rev>\` (create a new topic only if none matches) and attach explicit links via \`--link '<kind>:<id>:<relation>[:<meaning>]'\` using \`${memoryWrite}\`. For link edits use \`--stdin-json\` with the link id and expectedRevision from its backlink. Keep plain queries in operation logs and short-term progress in handoffs; never write secrets, credentials, IP addresses, or transient state; user conventions take priority and every edit keeps revision history.`,
    `- Simple read-only queries do not need a task. For multi-step, interrupted, or cross-Agent work, save progress and next steps with \`${handoffSave}\`. For a project, use \`--project '<project-id>'\` in place of \`--asset\`. To continue, use \`--task '<task-id>' --expected-revision <revision>\` from \`handoff load\` in place of the new task's asset and title. Link each relevant runner result with \`--operation '<operationId>'\`. Use a new request ID per save and reuse it for retries. If a handoff flags an unknown last outcome, verify live state with \`query\` first and never auto-replay.`,
  ]
  const skill = ["---", "name: cloudlink-servers", `description: ${yamlString(desc.text)}`, "---", "", ...body, ""].join("\n")
  return {
    files: [
      { path: "SKILL.md", content: skill },
      ...assets.map((a) => ({
        path: detailPath.get(a.id)!,
        content: a.type === "vps" ? renderDetails(a, settings, envId) : renderCliDetails(a, (id) => { const linked = assets.find((x) => x.id === id && x.type === "vps"); return linked && overviewLabel(linked) }, settings, envId),
      })),
      { path: "references/execution.md", content: renderExecution(settings, envId) },
      { path: "references/health-check.md", content: HEALTH_CHECK },
    ],
    descriptionChars: desc.text.length,
    rawDescriptionChars: desc.rawChars,
    bodyLines: body.length,
    detailPath,
  }
}
