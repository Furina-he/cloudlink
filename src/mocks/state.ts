// Mock 后端的内存数据库与公共逻辑：列入计算、重新编译、同步副本（PRD 3.4、8.2、8.4）
import { emit } from "@tauri-apps/api/event"

import type {
  TrayCopy,
  ActivityItem,
  AgentId,
  Asset,
  AssetInput,
  CliAsset,
  CompileStatus,
  Delivery,
  EnvId,
  Executor,
  GlobalExecutionConfig,
  HandoffRevision,
  HubConfig,
  HubRuntimeStatus,
  HubSyncConflict,
  RuntimeStatus,
  Inclusion,
  IpcError,
  MemoryEntry,
  MemoryLink,
  MemoryMigrationStatus,
  MemoryRevision,
  MonitorHistoryResponse,
  OfflineCloudAdapterConfig,
  OfflineServerAccess,
  Project,
  ProjectExecutionPreference,
  ProjectRemoteAccess,
  RemoteClient,
  RemoteConfig,
  RemoteServerStatus,
  SaveResult,
  ServerAsset,
  ServerMonitorStatus,
  Target,
  Task,
} from "@/bindings"
import { cliEnvStatus, handleOf } from "@/stores/assets"
import * as fx from "./fixtures"
import { compileSkill, toStatus } from "./lint"

export const EMPTY_PROJECT_REMOTE: ProjectRemoteAccess = {
  enabled: false,
  allowMetadata: false,
  allowWsRead: false,
  allowWsEdit: false,
  allowWsExec: false,
  allowDelegate: false,
  delegateOnly: false,
  summaryOnly: false,
}

export const EMPTY_PROJECT_EXEC_PREF: ProjectExecutionPreference = {}

export function defaultExecutors(ts = new Date().toISOString()): Executor[] {
  return [
    {
      id: "exec_win_codex",
      deviceId: "local",
      deviceLabel: "本机",
      envId: "windows",
      agent: "codex",
      label: "Codex · Windows",
      binaryPath: "C:\\Users\\me\\AppData\\Roaming\\npm\\codex.cmd",
      version: "codex-cli 0.34.0",
      enabled: false,
      online: true,
      available: true,
      remote: false,
      experimental: false,
      capabilities: {
        canStart: true,
        canQuery: true,
        canCancel: true,
        canResume: true,
        enforcesScope: true,
        returnsDiff: true,
        supportsSummaryOnly: true,
      },
      verifiedAt: ts,
      evidence: "codex --version / exec --help verified",
    },
    {
      id: "exec_win_claude",
      deviceId: "local",
      deviceLabel: "本机",
      envId: "windows",
      agent: "claude-code",
      label: "Claude Code · Windows",
      binaryPath: "C:\\Users\\me\\.local\\bin\\claude.exe",
      version: "2.1.14",
      enabled: false,
      online: true,
      available: true,
      remote: false,
      experimental: false,
      capabilities: {
        canStart: true,
        canQuery: true,
        canCancel: true,
        canResume: true,
        enforcesScope: true,
        returnsDiff: true,
        supportsSummaryOnly: true,
      },
      verifiedAt: ts,
      evidence: "claude --version / -p --help verified",
    },
    {
      id: "exec_wsl_codex",
      deviceId: "local",
      deviceLabel: "本机",
      envId: fx.WSL,
      agent: "codex",
      label: "Codex · WSL Ubuntu-24.04",
      enabled: false,
      online: true,
      available: false,
      remote: false,
      experimental: false,
      capabilities: {
        canStart: false,
        canQuery: false,
        canCancel: false,
        canResume: false,
        enforcesScope: false,
        returnsDiff: false,
        supportsSummaryOnly: false,
      },
      unavailableReason: "binary-missing",
      verifiedAt: ts,
      evidence: "codex binary not found in WSL PATH",
    },
    {
      id: "exec_win_orca",
      deviceId: "local",
      deviceLabel: "本机",
      envId: "windows",
      agent: "orca",
      label: "Orca · Windows",
      version: "0.4.0-exp",
      enabled: false,
      online: true,
      available: false,
      remote: false,
      experimental: true,
      capabilities: {
        canStart: false,
        canQuery: false,
        canCancel: false,
        canResume: false,
        enforcesScope: false,
        returnsDiff: false,
        supportsSummaryOnly: false,
      },
      unavailableReason: "experimental-unverified",
      verifiedAt: ts,
      evidence: "experimental orchestration flags missing",
    },
  ]
}

export const db = {
  environments: structuredClone(fx.environments),
  settings: structuredClone(fx.settings),
  sshHosts: structuredClone(fx.sshHosts),
  sshConfig: structuredClone(fx.sshConfig),
  assets: structuredClone(fx.assets),
  projects: [] as Project[],
  changedWorkspaces: new Set<string>(),
  /** 本机各运行环境里 CLI 的实际情况和账号下的资源（F-104） */
  cliMachine: structuredClone(fx.cliMachine),
  cliCatalog: structuredClone(fx.cliCatalog),
  targets: structuredClone(fx.targets),
  deliveries: structuredClone(fx.deliveries),
  skillConfig: structuredClone(fx.skillConfig),
  guard: structuredClone(fx.guardStatuses),
  operations: structuredClone(fx.operations),
  notes: structuredClone(fx.notes),
  memoryEntries: [] as MemoryEntry[],
  memoryLinks: [] as MemoryLink[],
  deletedLinkRevisions: new Map<string, number>(),
  memoryRequests: new Map<string, string>(),
  taskRequests: new Map<string, string>(),
  collectionRevision: 0,
  memoryRevisions: {} as Record<string, MemoryRevision[]>,
  memoryOrganizeMeta: { writesSinceOrganize: 0, lastOrganizedAt: undefined as string | undefined },
  memoryMigration: { completed: true, migratedAssetNotes: 0, migratedInboxNotes: 0, skippedFlaggedNotes: 0 } as MemoryMigrationStatus,
  tasks: [] as Task[],
  handoffRevisions: {} as Record<string, HandoffRevision[]>,
  activity: structuredClone(fx.activity),
  inclusions: [] as Inclusion[],
  /** 键是 `<运行环境>|<AgentKey>` */
  compile: {} as Record<string, CompileStatus>,
  /** 凭据库（F-108）：服务器 id → 密码 */
  passwords: new Map<string, string>([["ast_dev_box", "devpass"]]),
  /** known_hosts：「运行环境:地址」。sg-db 只在 WSL 信任过（PRD 7.8：Windows 上探测会失败） */
  trusted: new Set<string>(["windows:203.0.113.10", `${fx.WSL}:203.0.113.10`, "windows:192.0.2.44", `${fx.WSL}:sg-db`, "windows:jp-relay", `${fx.WSL}:us-backup`]),
  /** CloudLink 生成或复制的私钥路径 */
  cloudlinkKeys: new Set<string>(),
  /** 测试通过的连接参数（signature → 测试时间），保存时据此保留验证结果（F-106 AC4） */
  passedTests: new Map<string, { at: string; envId: EnvId }>(),
  /** 前端交给托盘的文字（F-407），桌面版之外没有托盘 */
  trayCopy: null as TrayCopy | null,
  sharedMismatches: new Set<string>(),
  crossEnvironmentTargets: new Set<string>(),
  runtime: { state: "active", epoch: "mock-session", revision: 1, checkedAt: new Date().toISOString() } as RuntimeStatus,
  remoteConfig: {
    enabled: false,
    runningMode: "local-tunnel",
    tunnelMode: "quick",
    namedTunnelTokenConfigured: false,
    publicPort: 0,
    allowUnauthenticatedInitialize: false,
    revision: 1,
  } as RemoteConfig,
  namedTunnelToken: null as string | null,
  hubConfig: {
    enabled: false,
    deployMode: "systemd-binary",
    tlsMode: "acme",
    pairingConfigured: false,
    lastSyncSeq: 0,
    revision: 1,
  } as HubConfig,
  hubStatus: {
    connectionState: "disconnected",
    syncState: "idle",
    desktopOnlineOnHub: false,
    hubReachable: false,
    pendingRevocations: 0,
    pendingSyncItems: 0,
    unresolvedConflicts: 0,
    reconnectAttempt: 0,
    checkedAt: new Date().toISOString(),
  } as HubRuntimeStatus,
  hubPairingSecret: null as string | null,
  hubCloudSecrets: new Map<string, { apiToken?: string; ociPrivateKeyPem?: string }>(),
  offlineServers: [] as OfflineServerAccess[],
  offlineClouds: [] as OfflineCloudAdapterConfig[],
  hubConflicts: [] as HubSyncConflict[],
  serverMonitors: new Map<string, ServerMonitorStatus>(),
  monitorHistoryCache: new Map<string, MonitorHistoryResponse>(),
  remoteStatus: {
    running: false,
    publicUrlChanged: false,
    tunnelState: "stopped",
    reconnectAttempt: 0,
    cloudflared: {
      installed: true,
      path: "C:\\Users\\me\\.cloudlink\\bin\\cloudflared.exe",
      version: "cloudflared 2026.2.1",
      managed: true,
      downloading: false,
    },
    revision: 1,
    checkedAt: new Date().toISOString(),
  } as RemoteServerStatus,
  remoteClients: [] as RemoteClient[],
  directUrlSecrets: new Map<string, string>(),
  quickTunnelCounter: 0,
  executionConfig: {
    defaultPreference: "ask-as-needed",
    allowRemoteDelegation: false,
    revision: 1,
  } as GlobalExecutionConfig,
  executors: defaultExecutors(),
}

/**
 * 复现 PRD 6.10 状态用的场景，通过地址栏参数选择：
 * - ?mock=empty：首次启动，没有任何服务器
 * - ?mock=slow：每个命令延迟 1.5 秒（加载中、保存中）
 * - ?mock=fail：开头两次加载服务器失败（开发模式下 StrictMode 会把首次加载执行两遍），点「重试」后恢复
 * - ?mock=degraded：护栏未生效（Windows）、不可用（WSL），编译受阻（hk-edge 红线里有密钥）
 */
export const scenario = new URLSearchParams(window.location.search).get("mock")
if (scenario === "empty" || scenario === "memory-empty") {
  db.assets = []
  db.projects = []
  db.deliveries = []
  db.operations = []
  db.notes = []
  db.memoryEntries = []
  db.memoryLinks = []
  db.deletedLinkRevisions.clear()
  db.memoryRequests.clear()
  db.taskRequests.clear()
  db.memoryRevisions = {}
  db.tasks = []
  db.handoffRevisions = {}
  db.activity = []
  db.guard = db.guard.map((g) => ({ ...g, state: "not-installed", deniedToday: 0 }))
  db.targets = db.targets.filter((t) => t.agent !== "custom")
  db.sshHosts.hosts.forEach((h) => (h.imported = false))
}
if (scenario === "guard-off") {
  db.guard = db.guard.map((g) => ({ ...g, state: "not-installed", deniedToday: 0 }))
}
if (scenario === "p18") {
  const hk = db.assets.find((a): a is ServerAsset => a.type === "vps" && a.id === "ast_hk_edge")
  if (hk?.connection.auth) {
    const winKey = "C:\\Users\\me\\.ssh\\cloudlink_hk-edge"
    const wslKey = "/home/me/.ssh/cloudlink_hk-edge"
    hk.connection.auth = {
      method: "key",
      identityFile: { windows: winKey, [fx.WSL]: wslKey },
      generatedByCloudLink: true,
      passwordSaved: true,
    }
    db.cloudlinkKeys.add(winKey)
    db.cloudlinkKeys.add(wslKey)
    db.passwords.set(hk.id, "Hk#2026!DemoPass")
  }
}
if (scenario === "degraded") {
  // 让密钥告警指向实际写入 hk-edge.md 的自定义红线。
  db.guard = db.guard.map((g) =>
    g.envId === "windows"
      ? { ...g, state: "broken", detail: { id: "hooks-disabled" }, deniedToday: 0 }
      : { ...g, state: "unavailable", detail: { id: "interop-disabled" } }
  )
  const hk = db.assets.find((a) => a.id === "ast_hk_edge")
  if (hk) hk.guardrails.rules.push({ id: "r-degraded", text: "password: hunter2" })
}
// 新状态仍由目标/检测数据驱动，不给 Agent 页固定行数或品牌清单（P8a）。
if (scenario === "shared") {
  const common = db.targets.find((t) => t.envId === "windows" && t.agent === "universal")!
  common.enabled = true
  for (const brand of ["trae", "kiro"] as const) {
    db.targets.push({ id: `tgt_p8_${brand}`, envId: "windows", agent: brand, agentKey: brand, label: brand, path: brand === "trae" ? common.path : "C:\\Users\\me\\.kiro\\skills", enabled: true, detected: true })
    db.environments.find((e) => e.id === "windows")!.agents.push({ brand, reads: [brand] })
  }
}
if (scenario === "cross-env") {
  const common = db.targets.find((t) => t.envId === "windows" && t.agent === "universal")!
  common.enabled = true
  const wsl = db.targets.find((t) => t.envId === fx.WSL && t.agent === "universal")!
  wsl.path = "/mnt/c/Users/me/.agents/skills"
  db.crossEnvironmentTargets.add(wsl.id)
  const d = db.deliveries.find((d) => d.targetId === wsl.id)!
  d.status = "shared"
  d.statusDetail = { id: "shared-windows", params: { env: "windows" } }
}
if (scenario === "delivery-failed") {
  const d = db.deliveries.find((d) => d.status === "conflict")!
  d.status = "broken"
  d.statusDetail = { id: "path-unavailable" }
}
const P14_GRAPH_SCENARIOS = new Set(["p14", "memory-dense", "memory-dup"])
const P14D_SCENARIOS = new Set(["p14d", "p14d-changed"])
if (scenario === "local" || scenario === "memory-local") {
  // P16 本机情景：5 项资源、30 条资源记忆、零项目、零显式 Wiki 链接（对齐原型 assetMemoryExample）
  const localIds = new Set(["ast_hk_edge", "ast_sg_db", "ast_cloudflare", "ast_github", "ast_dev_box"])
  db.assets = db.assets.filter((a) => localIds.has(a.id))
  db.projects = []
  db.memoryLinks = []
  const topicsByAsset: Record<string, string[]> = {
    ast_hk_edge: [
      "回源超时排查", "代理规则", "证书续期", "静态文件缓存", "上游健康检查",
      "容器启动顺序", "日志位置", "部署后验证", "域名切换", "反向代理",
      "流量峰值", "夜间备份", "端口约定", "回滚步骤", "旧版证书路径",
    ],
    ast_sg_db: ["连接上限", "数据库备份", "慢查询", "定时任务", "服务恢复", "数据库迁移", "告警排查"],
    ast_cloudflare: ["DNS 切换", "缓存规则", "边缘证书", "站点回源", "重定向", "域名验证"],
    ast_dev_box: ["开发环境", "磁盘扩容"],
  }
  const entries: MemoryEntry[] = []
  const revisions: Record<string, MemoryRevision[]> = {}
  db.assets.forEach((asset, assetIdx) => {
    const list = topicsByAsset[asset.id] ?? []
    list.forEach((title, idx) => {
      const id = `mem_local_${asset.id.replace("ast_", "")}_${idx}`
      const stale = title === "旧版证书路径"
      const day = 3 + idx + assetIdx
      const date = `2026-12-${String(day).padStart(2, "0")}`
      const iso = `${date}T09:${String((idx * 7 + assetIdx * 3) % 60).padStart(2, "0")}:00Z`
      const content = `${asset.name} · ${title}。${stale ? "沿用早期记录，最近一次迁移后尚待核实。" : "复查时先对照变更前的记录，再核对最近一次验证结果。"}`
      const entry: MemoryEntry = {
        id,
        scope: "asset",
        topic: `local-${idx + 1}`,
        filePath: `assets/${asset.id.replace("ast_", "")}.md`,
        assetId: asset.id,
        assetIds: [asset.id],
        title,
        content,
        kind: stale ? "inferred" : "experience",
        status: stale ? "possibly-stale" : "active",
        conflictIds: [],
        source: "agent",
        caller: { agent: idx % 2 === 0 ? "codex" : "claude-code", provenance: "self-reported" },
        verificationEvidence: stale ? "迁移后尚待核实" : "本机巡检核实",
        verifiedAt: stale ? undefined : iso,
        writtenDate: date,
        revision: 1,
        createdAt: iso,
        updatedAt: iso,
      }
      entries.push(entry)
      revisions[id] = [
        {
          id: `mrev_${id}_1`,
          entryId: id,
          revision: 1,
          title,
          content,
          kind: entry.kind,
          status: entry.status,
          assetIds: [asset.id],
          source: "agent",
          caller: entry.caller,
          verificationEvidence: entry.verificationEvidence,
          verifiedAt: entry.verifiedAt,
          snapshotPath: `.revisions/${id}/rev_0001.md`,
          createdAt: iso,
        },
      ]
    })
  })
  db.memoryEntries = entries
  db.memoryRevisions = revisions
}
if (scenario === "website" || scenario === "projects" || scenario === "p11c" || scenario === "p12" || scenario === "p13" || (scenario && (P14_GRAPH_SCENARIOS.has(scenario) || P14D_SCENARIOS.has(scenario)))) {
  const cf = db.assets.find((a): a is CliAsset => a.type === "cli" && a.cliProvider === "cloudflare")
  if (cf) {
    cf.cli.scope.push(
      { id: "zone_blessc", kind: "zone", name: "blessc.com", selected: true },
      { id: "worker_cloudlink_web", kind: "worker", name: "cloudlink-web", selected: true },
      { id: "worker_staging_hidden", kind: "worker", name: "staging-web", selected: false }
    )
  }
  const gh = db.assets.find((a): a is CliAsset => a.type === "cli" && a.cliProvider === "github")
  if (gh) {
    gh.cli.scope.push(
      { id: "repo:R_cloudlink", kind: "repo", name: "Furina-he/cloudlink", selected: true, defaultBranch: "main", visibility: "public" }
    )
  }
}
if (scenario === "projects" || scenario === "p11c" || scenario === "p12" || scenario === "p13" || (scenario && (P14_GRAPH_SCENARIOS.has(scenario) || P14D_SCENARIOS.has(scenario)))) {
  const ts = fx.ago(2 * fx.HOUR)
  db.projects = [
    {
      id: "prj_website",
      name: "CloudLink 官网",
      summary: "产品官网与 Windows 安装包下载服务",
      revision: 1,
      workspaces: [
        {
          id: "ws_website",
          deviceId: "local",
          deviceLabel: "本机",
          envId: "windows",
          path: "D:\\desk\\Desktop\\cloudlink\\website",
          label: "website/",
          canonicalFingerprint: "windows|d:\\desk\\desktop\\cloudlink\\website",
          mode: "confirm-changes",
          remoteAccess: { enabled: false, readFiles: false, editFiles: false, runCommands: false, delegateOnly: false, summaryOnly: false },
          status: "ok",
          checkedAt: ts,
          createdAt: ts,
          updatedAt: ts,
        },
      ],
      links: [
        {
          id: "lnk_web_src",
          assetId: "ast_github",
          scopeItemId: "repo:R_cloudlink",
          scopeItemName: "Furina-he/cloudlink",
          scopeItemKind: "repo",
          subpath: "website/",
          role: "source-repo",
          source: "workspace-metadata",
          evidence: { id: "workspace-git-remote", params: { file: "../.git/config", repo: "Furina-he/cloudlink", subpath: "website/" } },
          status: "confirmed",
          verification: "valid",
          createdAt: ts,
          updatedAt: ts,
        },
        {
          id: "lnk_web_worker",
          assetId: "ast_cloudflare",
          scopeItemId: "worker_cloudlink_web",
          scopeItemName: "cloudlink-web",
          scopeItemKind: "worker",
          role: "deployment",
          source: "workspace-metadata",
          evidence: { id: "workspace-cloudflare-worker", params: { file: "cloudflare.config.ts", name: "cloudlink-web" } },
          status: "confirmed",
          verification: "valid",
          createdAt: ts,
          updatedAt: ts,
        },
        {
          id: "lnk_web_domain",
          assetId: "ast_cloudflare",
          scopeItemId: "zone_blessc",
          scopeItemName: "blessc.com",
          scopeItemKind: "zone",
          domain: "cloudlink.blessc.com",
          role: "domain",
          source: "workspace-metadata",
          evidence: { id: "workspace-cloudflare-domain", params: { file: "cloudflare.config.ts", domain: "cloudlink.blessc.com", zone: "blessc.com" } },
          status: "confirmed",
          verification: "valid",
          createdAt: ts,
          updatedAt: ts,
        },
        {
          id: "lnk_web_release",
          assetId: "ast_github",
          scopeItemId: "repo:R_cloudlink",
          scopeItemName: "Furina-he/cloudlink",
          scopeItemKind: "repo",
          role: "release-source",
          source: "workspace-metadata",
          evidence: { id: "workspace-release-source", params: { file: "worker/index.js", repo: "Furina-he/cloudlink" } },
          status: "confirmed",
          verification: "valid",
          createdAt: ts,
          updatedAt: ts,
        },
      ],
      remoteAccess: { ...EMPTY_PROJECT_REMOTE },
      executionPref: { ...EMPTY_PROJECT_EXEC_PREF },
      createdAt: ts,
      updatedAt: ts,
    },
    {
      id: "prj_api",
      name: "主站 API",
      summary: "对外 API 与边缘网关",
      revision: 1,
      workspaces: [],
      links: [
        {
          id: "lnk_api_repo",
          assetId: "ast_github",
          scopeItemId: "repo:R_api",
          scopeItemName: "octo-dev/api",
          scopeItemKind: "repo",
          role: "source-repo",
          source: "manual",
          evidence: { id: "manual" },
          status: "confirmed",
          verification: "valid",
          createdAt: ts,
          updatedAt: ts,
        },
        {
          id: "lnk_api_srv",
          assetId: "ast_hk_edge",
          role: "runtime",
          source: "manual",
          evidence: { id: "manual" },
          status: "confirmed",
          verification: "valid",
          createdAt: ts,
          updatedAt: ts,
        },
        {
          id: "lnk_api_zone_cand",
          assetId: "ast_cloudflare",
          scopeItemId: "zone_example",
          scopeItemName: "example.com",
          scopeItemKind: "zone",
          domain: "example.com",
          role: "domain",
          source: "existing-relation",
          evidence: { id: "relation-dns", params: { zone: "example.com", target: "香港边缘节点" } },
          status: "candidate",
          verification: "valid",
          createdAt: ts,
          updatedAt: ts,
        },
      ],
      remoteAccess: { ...EMPTY_PROJECT_REMOTE },
      executionPref: { ...EMPTY_PROJECT_EXEC_PREF },
      createdAt: ts,
      updatedAt: ts,
    },
  ]
}
if (scenario === "p11c" || scenario === "projects" || scenario === "p12" || scenario === "p13" || (scenario && (P14_GRAPH_SCENARIOS.has(scenario) || P14D_SCENARIOS.has(scenario)))) {
  const t1 = fx.ago(12 * 60 * 1000)
  const t0 = fx.ago(50 * 60 * 1000)
  const d1 = t1.slice(0, 10)
  db.memoryEntries = [
    {
      id: "mem_global_conv",
      scope: "global",
      topic: "conventions",
      filePath: "global/conventions.md",
      assetIds: [],
      title: "变更前先确认回滚方案与只读验证命令",
      content: "修改 OpenResty 或 Cloudflare Worker 路由前，先保留上一版配置并确认只读验证命令。",
      kind: "user-convention",
      status: "active",
      conflictIds: [],
      source: "user",
      verificationEvidence: "用户明确约定",
      verifiedAt: t0,
      writtenDate: d1,
      revision: 2,
      createdAt: t0,
      updatedAt: t1,
    },
    {
      id: "mem_hk_deploy",
      scope: "asset",
      topic: "hk-edge",
      filePath: "assets/hk-edge.md",
      assetId: "ast_hk_edge",
      assetIds: ["ast_hk_edge"],
      title: "API 容器部署目录与重载顺序",
      content: "API 通过 /opt/1panel/docker/compose/api 的 docker compose up -d --build 部署，改完配置先运行 nginx -t 再重载 OpenResty。",
      kind: "verified-fact",
      status: "active",
      conflictIds: [],
      source: "agent",
      caller: { agent: "claude-code", provenance: "self-reported" },
      verificationEvidence: "已通过 docker ps 与 nginx -t 只读探测核实",
      verifiedAt: t0,
      writtenDate: d1,
      revision: 1,
      createdAt: t0,
      updatedAt: t0,
    },
    {
      id: "mem_prj_release",
      scope: "project",
      topic: "deployment",
      filePath: "projects/prj-website/deployment.md",
      projectId: "prj_website",
      assetIds: ["ast_cloudflare", "ast_github"],
      title: "安装包直链依赖 GitHub Release 命名",
      content: "/download/windows 读取 Furina-he/cloudlink 最新 Release 中以 x64-setup.exe 结尾的安装包资产。",
      kind: "experience",
      status: "possibly-stale",
      staleReason: { id: "service-missing", params: { service: "download-proxy" } },
      conflictIds: [],
      source: "agent",
      caller: { agent: "codex", provenance: "self-reported" },
      verificationEvidence: "读取 worker/index.js 核实",
      verifiedAt: t0,
      writtenDate: d1,
      revision: 1,
      createdAt: t0,
      updatedAt: t0,
    },
  ]
  db.memoryRevisions = {
    mem_global_conv: [
      {
        id: "mrev_g_2",
        entryId: "mem_global_conv",
        revision: 2,
        title: "变更前先确认回滚方案与只读验证命令",
        content: "修改 OpenResty 或 Cloudflare Worker 路由前，先保留上一版配置并确认只读验证命令。",
        kind: "user-convention",
        status: "active",
        assetIds: [],
        source: "user",
        verificationEvidence: "用户明确约定",
        verifiedAt: t0,
        snapshotPath: ".revisions/mem_global_conv/rev_0002.md",
        createdAt: t1,
      },
      {
        id: "mrev_g_1",
        entryId: "mem_global_conv",
        revision: 1,
        title: "变更前先确认回滚方案",
        content: "修改 OpenResty 前先保留上一版配置。",
        kind: "user-convention",
        status: "active",
        assetIds: [],
        source: "user",
        verificationEvidence: "用户初始约定",
        verifiedAt: t0,
        snapshotPath: ".revisions/mem_global_conv/rev_0001.md",
        createdAt: t0,
      },
    ],
    mem_hk_deploy: [
      {
        id: "mrev_hk_1",
        entryId: "mem_hk_deploy",
        revision: 1,
        title: "API 容器部署目录与重载顺序",
        content: "API 通过 /opt/1panel/docker/compose/api 的 docker compose up -d --build 部署，改完配置先运行 nginx -t 再重载 OpenResty。",
        kind: "verified-fact",
        status: "active",
        assetIds: ["ast_hk_edge"],
        source: "agent",
        caller: { agent: "claude-code", provenance: "self-reported" },
        verificationEvidence: "已通过 docker ps 与 nginx -t 只读探测核实",
        verifiedAt: t0,
        snapshotPath: ".revisions/mem_hk_deploy/rev_0001.md",
        createdAt: t0,
      },
    ],
    mem_prj_release: [
      {
        id: "mrev_prj_1",
        entryId: "mem_prj_release",
        revision: 1,
        title: "安装包直链依赖 GitHub Release 命名",
        content: "/download/windows 读取 Furina-he/cloudlink 最新 Release 中以 x64-setup.exe 结尾的安装包资产。",
        kind: "experience",
        status: "possibly-stale",
        assetIds: ["ast_cloudflare", "ast_github"],
        source: "agent",
        caller: { agent: "codex", provenance: "self-reported" },
        verificationEvidence: "读取 worker/index.js 核实",
        verifiedAt: t0,
        snapshotPath: ".revisions/mem_prj_release/rev_0001.md",
        createdAt: t0,
      },
    ],
  }
  db.memoryLinks = [
    {
      id: "mlk_prj_release_prj",
      fromKind: "memory",
      fromId: "mem_prj_release",
      toKind: "project",
      toId: "prj_website",
      relation: "troubleshooting",
      meaning: "官网安装包下载排查",
      source: "agent",
      verification: "verified",
      caller: { agent: "codex", provenance: "self-reported" },
      evidence: "核实 /download/windows 跳转目标",
      revision: 1,
      createdAt: t0,
      updatedAt: t1,
    },
    {
      id: "mlk_prj_release_cf",
      fromKind: "memory",
      fromId: "mem_prj_release",
      toKind: "asset",
      toId: "ast_cloudflare",
      relation: "documents",
      meaning: "Worker 路由转发规则",
      source: "agent",
      verification: "verified",
      caller: { agent: "codex", provenance: "self-reported" },
      evidence: "cloudlink-web worker/index.js",
      revision: 1,
      createdAt: t0,
      updatedAt: t1,
    },
    {
      id: "mlk_prj_release_gh",
      fromKind: "memory",
      fromId: "mem_prj_release",
      toKind: "asset",
      toId: "ast_github",
      relation: "depends-on",
      meaning: "Release 资产命名约定",
      source: "agent",
      verification: "verified",
      caller: { agent: "codex", provenance: "self-reported" },
      evidence: "v0.9.0 Release 资产列表",
      revision: 1,
      createdAt: t0,
      updatedAt: t1,
    },
    {
      id: "mlk_hk_deploy_prj",
      fromKind: "memory",
      fromId: "mem_hk_deploy",
      toKind: "project",
      toId: "prj_api",
      relation: "documents",
      meaning: "主站 API 部署目录",
      source: "agent",
      verification: "verified",
      caller: { agent: "claude-code", provenance: "self-reported" },
      evidence: "docker ps 实测确认",
      revision: 1,
      createdAt: t0,
      updatedAt: t0,
    },
    {
      id: "mlk_hk_deploy_ast",
      fromKind: "memory",
      fromId: "mem_hk_deploy",
      toKind: "asset",
      toId: "ast_hk_edge",
      relation: "documents",
      meaning: "OpenResty 重载前执行 nginx -t",
      source: "agent",
      verification: "verified",
      caller: { agent: "claude-code", provenance: "self-reported" },
      evidence: "nginx -t 只读探测核实",
      revision: 1,
      createdAt: t0,
      updatedAt: t0,
    },
    {
      id: "mlk_global_rel",
      fromKind: "memory",
      fromId: "mem_global_conv",
      toKind: "memory",
      toId: "mem_prj_release",
      relation: "relates-to",
      meaning: "变更前先准备只读核验",
      source: "user",
      verification: "verified",
      evidence: "用户全局约定",
      revision: 1,
      createdAt: t0,
      updatedAt: t1,
    },
  ]
  if (scenario && P14_GRAPH_SCENARIOS.has(scenario)) {
    // 补充待核实推断与独立孤立知识节点，完整覆盖 P14c 图谱视觉与验收场景
    db.memoryEntries.push(
      {
        id: "mem_worker_cache",
        scope: "project",
        topic: "worker-cache",
        filePath: "projects/prj-website/worker-cache.md",
        projectId: "prj_website",
        assetIds: ["ast_cloudflare"],
        title: "Worker 边缘缓存 302 约 5 分钟",
        content: "初步推断 cloudlink-web 在 Cloudflare 边缘节点缓存 latest Release 元数据 300 秒，发版后短时可能返回旧版本。",
        kind: "inferred",
        status: "possibly-stale",
        conflictIds: [],
        source: "agent",
        caller: { agent: "claude-code", provenance: "self-reported" },
        verificationEvidence: "由 worker/index.js 常量推断，待核实线上响应头",
        writtenDate: d1,
        revision: 1,
        createdAt: t0,
        updatedAt: t0,
      },
      {
        id: "mem_orphan_note",
        scope: "global",
        topic: "orphan-runbook",
        filePath: "global/orphan-runbook.md",
        assetIds: [],
        title: "月度证书续签巡检清单",
        content: "每月首个周一抽查到期不足 14 天的 TLS 证书并确认自动续签任务状态。",
        kind: "experience",
        status: "active",
        conflictIds: [],
        source: "user",
        verificationEvidence: "人工例行巡检经验",
        verifiedAt: t0,
        writtenDate: d1,
        revision: 1,
        createdAt: t0,
        updatedAt: t0,
      }
    )
    db.memoryRevisions.mem_worker_cache = [
      {
        id: "mrev_wc_1",
        entryId: "mem_worker_cache",
        revision: 1,
        title: "Worker 边缘缓存 302 约 5 分钟",
        content: "初步推断 cloudlink-web 在 Cloudflare 边缘节点缓存 latest Release 元数据 300 秒，发版后短时可能返回旧版本。",
        kind: "inferred",
        status: "possibly-stale",
        assetIds: ["ast_cloudflare"],
        source: "agent",
        caller: { agent: "claude-code", provenance: "self-reported" },
        verificationEvidence: "由 worker/index.js 常量推断，待核实线上响应头",
        snapshotPath: ".revisions/mem_worker_cache/rev_0001.md",
        createdAt: t0,
      },
    ]
    db.memoryRevisions.mem_orphan_note = [
      {
        id: "mrev_orphan_1",
        entryId: "mem_orphan_note",
        revision: 1,
        title: "月度证书续签巡检清单",
        content: "每月首个周一抽查到期不足 14 天的 TLS 证书并确认自动续签任务状态。",
        kind: "experience",
        status: "active",
        assetIds: [],
        source: "user",
        verificationEvidence: "人工例行巡检经验",
        verifiedAt: t0,
        snapshotPath: ".revisions/mem_orphan_note/rev_0001.md",
        createdAt: t0,
      },
    ]
    db.memoryLinks.push(
      {
        id: "mlk_worker_cache_prj",
        fromKind: "memory",
        fromId: "mem_worker_cache",
        toKind: "project",
        toId: "prj_website",
        relation: "relates-to",
        meaning: "疑似 5 分钟边缘缓存",
        source: "agent",
        verification: "unverified",
        caller: { agent: "claude-code", provenance: "self-reported" },
        evidence: "代码常量推断，待线上核实",
        revision: 1,
        createdAt: t0,
        updatedAt: t0,
      },
      {
        id: "mlk_worker_cache_cf",
        fromKind: "memory",
        fromId: "mem_worker_cache",
        toKind: "asset",
        toId: "ast_cloudflare",
        relation: "relates-to",
        meaning: "Cloudflare Worker 缓存",
        source: "agent",
        verification: "unverified",
        caller: { agent: "claude-code", provenance: "self-reported" },
        evidence: "待复核响应头 Cache-Control",
        revision: 1,
        createdAt: t0,
        updatedAt: t0,
      }
    )
  }
  if (scenario === "memory-dense") {
    const extra: [string, string, string, string][] = [
      ["mem_d1", "prj_website", "ast_cloudflare", "自定义域名 TLS 模式为 Full Strict"],
      ["mem_d2", "prj_website", "ast_github", "NSIS 签名公钥随 latest.json 校验"],
      ["mem_d3", "prj_website", "ast_vercel", "预览分支曾使用 Vercel 静态构建"],
      ["mem_d4", "prj_api", "ast_hk_edge", "1Panel 反代日志位于 /opt/1panel/logs"],
      ["mem_d5", "prj_api", "ast_sg_db", "PostgreSQL 连接池上限 200"],
      ["mem_d6", "prj_api", "ast_hk_edge", "Redis 仅监听 Docker 内网桥接"],
      ["mem_d7", "prj_api", "ast_sg_db", "每日 03:00 定时 pg_dump 备份窗口"],
      ["mem_d8", "prj_website", "ast_cloudflare", "下载直链 302 仅缓存成功响应"],
    ]
    extra.forEach(([id, pid, aid, title], idx) => {
      db.memoryEntries.push({
        id,
        scope: "project",
        topic: `note-${idx + 1}`,
        filePath: `projects/${pid}/note-${idx + 1}.md`,
        projectId: pid,
        assetIds: [aid],
        title,
        content: `${title}（由 Agent 排障后沉淀的长期知识，保留修订历史）。`,
        kind: idx % 3 === 0 ? "inferred" : "experience",
        status: "active",
        conflictIds: [],
        source: "agent",
        caller: { agent: idx % 2 === 0 ? "claude-code" : "codex", provenance: "self-reported" },
        verificationEvidence: "Agent 排障核对",
        verifiedAt: t0,
        writtenDate: d1,
        revision: 1,
        createdAt: t0,
        updatedAt: t0,
      })
      db.memoryRevisions[id] = [
        {
          id: `mrev_${id}_1`,
          entryId: id,
          revision: 1,
          title,
          content: `${title}（由 Agent 排障后沉淀的长期知识，保留修订历史）。`,
          kind: idx % 3 === 0 ? "inferred" : "experience",
          status: "active",
          assetIds: [aid],
          source: "agent",
          snapshotPath: `.revisions/${id}/rev_0001.md`,
          createdAt: t0,
        },
      ]
      db.memoryLinks.push({
        id: `mlk_${id}_prj`,
        fromKind: "memory",
        fromId: id,
        toKind: "project",
        toId: pid,
        relation: "documents",
        meaning: "项目运维经验",
        source: "agent",
        verification: idx % 3 === 0 ? "unverified" : "verified",
        revision: 1,
        createdAt: t0,
        updatedAt: t0,
      })
    })
  }
  if (scenario === "memory-dup") {
    db.memoryEntries.push({
      id: "mem_dup_release",
      scope: "project",
      topic: "api-release",
      filePath: "projects/prj-api/api-release.md",
      projectId: "prj_api",
      assetIds: ["ast_hk_edge"],
      title: "安装包直链依赖 GitHub Release 命名",
      content: "同名知识条目（归属主站 API），用于测试搜索和反向引用同名消歧。",
      kind: "verified-fact",
      status: "active",
      conflictIds: [],
      source: "user",
      verificationEvidence: "人工记录用于同名消歧",
      verifiedAt: t0,
      writtenDate: d1,
      revision: 1,
      createdAt: t0,
      updatedAt: t0,
    })
    db.memoryRevisions.mem_dup_release = [
      {
        id: "mrev_dup_1",
        entryId: "mem_dup_release",
        revision: 1,
        title: "安装包直链依赖 GitHub Release 命名",
        content: "同名知识条目（归属主站 API），用于测试搜索和反向引用同名消歧。",
        kind: "verified-fact",
        status: "active",
        assetIds: ["ast_hk_edge"],
        source: "user",
        snapshotPath: ".revisions/mem_dup_release/rev_0001.md",
        createdAt: t0,
      },
    ]
  }
  db.memoryMigration = {
    completed: true,
    migratedAssetNotes: 2,
    migratedInboxNotes: 0,
    skippedFlaggedNotes: 0,
    lastRunAt: t0,
  }
  db.tasks = [
    {
      id: "tsk_download_fix",
      taskKey: "fix-website-download",
      title: "排查官网 Windows 安装包下载失败",
      goal: "修复 cloudlink.blessc.com/download/windows 跳转并完成线上验证",
      projectId: "prj_website",
      assetIds: ["ast_cloudflare", "ast_github"],
      status: "needs-verification",
      initiator: { agent: "claude-code", provenance: "self-reported" },
      currentExecutor: { agent: "codex", provenance: "self-reported" },
      readOnlyPhase: false,
      deviceLabel: "本机",
      envId: "windows",
      revision: 2,
      idempotencyKey: "mock-website-download",
      verifiedResults: ["已核实 cloudlink-web Worker 指向 Furina-he/cloudlink 最新 Release"],
      excludedItems: ["已排除 DNS 解析故障（cloudlink.blessc.com 响应正常）"],
      decisions: ["保持通过 Worker 转发 GitHub Release 资产直链，不引入额外存储"],
      changesSummary: ["更新 worker/index.js 资产后缀匹配规则以兼容 x64-setup.exe"],
      lastRealOutcome: "上次 Worker 重新部署请求超时，线上生效状态未知",
      resultUnknown: true,
      openQuestions: ["需先执行只读探测确认 /download/windows 当前 302 跳转目标"],
      userConventions: ["发布 Worker 前必须先完成 dry-run 且不覆盖生产环境变量"],
      nextSteps: ["执行只读探测核实 /download/windows 响应头", "确认跳转指向最新版本后标记任务完成"],
      operationIds: [],
      delivery: {
        codeChange: { status: "passed", summary: "已更新 worker/index.js 资产匹配规则", verifiedAt: t0 },
        testBuild: { status: "passed", summary: "本地 wrangler dry-run 通过", verifiedAt: t0 },
        commitPush: { status: "not-started", summary: "待线上核实后提交推送" },
        deploy: { status: "unknown", summary: "上次发布超时，结果待核实" },
        onlineVerify: { status: "not-started", summary: "等待先核实部署结果" },
        userGoal: { status: "not-started", summary: "等待线上验证通过后确认用户目标达成" },
      },
      workspaceDiffs:
        scenario === "p12" || scenario === "p13"
          ? [
              {
                id: "diff_worker_1",
                workspaceId: "ws_website",
                filePath: "worker/index.js",
                unifiedDiff:
                  "--- a/worker/index.js\n+++ b/worker/index.js\n@@ -42,3 +42,3 @@\n-const asset = assets.find((a) => a.name.endsWith('.exe'))\n+const asset = assets.find((a) => a.name.endsWith('x64-setup.exe'))\n",
                patchState: "workspace-applied",
                linesAdded: 1,
                linesRemoved: 1,
                verifiedHash: "sha256:9f3c2a1b",
                runId: "run_download_2",
                createdAt: t1,
              },
            ]
          : [],
      runs: [
        {
          id: "run_download_1",
          taskId: "tsk_download_fix",
          initiator: { agent: "claude-code", provenance: "self-reported" },
          executor: { agent: "claude-code", provenance: "self-reported" },
          deviceLabel: "本机",
          envId: "windows",
          channel: "local-cli",
          status: "in-progress",
          summary: "定位安装包资产匹配规则并完成本地构建验证",
          operationIds: [],
          startedAt: t0,
          finishedAt: t1,
        },
        {
          id: "run_download_2",
          taskId: "tsk_download_fix",
          initiator: { agent: "claude-code", provenance: "self-reported" },
          executor: { agent: "codex", provenance: "self-reported" },
          deviceLabel: "本机",
          envId: "windows",
          channel: "local-cli",
          status: "needs-verification",
          summary: "接手部署时超时，交接待核实线上状态",
          operationIds: [],
          startedAt: t1,
        },
      ],
      latestHandoffRevision: 2,
      handoffArchived: false,
      handoffPath: "handoffs/fix-website-download.md",
      createdAt: t0,
      updatedAt: t1,
    },
  ]
  db.handoffRevisions = {
    tsk_download_fix: [
      {
        id: "hrev_dl_2",
        taskId: "tsk_download_fix",
        revision: 2,
        status: "needs-verification",
        executor: { agent: "codex", provenance: "self-reported" },
        envId: "windows",
        assetIds: ["ast_cloudflare", "ast_github"],
        markdown:
          "---\ntaskId: tsk_download_fix\nrevision: 2\nstatus: needs-verification\nresultUnknown: true\n---\n\n# Handoff: 排查官网 Windows 安装包下载失败\n\n> **WARNING (Verification Required)**: Previous execution outcome is unknown. Verify actual state before replaying.\n\n## Next steps\n- 执行只读探测核实 /download/windows 响应头\n- 确认跳转指向最新版本后标记任务完成\n",
        byteCount: 382,
        snapshotPath: ".revisions/handoff_tsk_download_fix/rev_0002.md",
        createdAt: t1,
      },
      {
        id: "hrev_dl_1",
        taskId: "tsk_download_fix",
        revision: 1,
        status: "in-progress",
        executor: { agent: "claude-code", provenance: "self-reported" },
        envId: "windows",
        assetIds: ["ast_cloudflare", "ast_github"],
        markdown:
          "---\ntaskId: tsk_download_fix\nrevision: 1\nstatus: in-progress\nresultUnknown: false\n---\n\n# Handoff: 排查官网 Windows 安装包下载失败\n\n## Verified results\n- 已核实 cloudlink-web Worker 指向 Furina-he/cloudlink 最新 Release\n",
        byteCount: 256,
        snapshotPath: ".revisions/handoff_tsk_download_fix/rev_0001.md",
        createdAt: t0,
      },
    ],
  }
}
if (scenario === "p12" || scenario === "p13" || scenario === "p14d" || scenario === "p14d-changed") {
  const ts = fx.ago(5 * 60 * 1000)
  db.remoteConfig = {
    enabled: true,
    runningMode: scenario === "p13" ? "self-hosted-hub" : "local-tunnel",
    tunnelMode: "quick",
    namedTunnelTokenConfigured: false,
    publicPort: 0,
    allowUnauthenticatedInitialize: false,
    revision: 2,
  }
  db.remoteStatus = {
    running: true,
    listenAddr: "127.0.0.1:47921",
    publicUrl: "https://quiet-steel-demo.trycloudflare.com",
    publicUrlChanged: scenario === "p14d-changed",
    tunnelState: "running",
    reconnectAttempt: 0,
    cloudflared: {
      installed: true,
      path: "C:\\Users\\me\\.cloudlink\\bin\\cloudflared.exe",
      version: "cloudflared 2026.2.1",
      managed: true,
      downloading: false,
    },
    revision: 2,
    checkedAt: ts,
  }
  db.directUrlSecrets.set("rc_direct_default", "clm_7k2pMockDirectSecretForP14dDoNotLeak0001")
  db.remoteClients = [
    {
      id: "rc_direct_default",
      name: "默认专属地址",
      preset: "custom",
      authMethod: "direct-url",
      isDefault: true,
      tokenPrefix: "clm_7k2p",
      revoked: false,
      lastUsedAt: ts,
      capabilities: {
        verified: true,
        supportsElicitation: true,
        supportsCards: false,
        supportsStreaming: true,
        supportsNotifications: false,
        protocolVersion: "2025-03-26",
        clientName: "Claude",
        verifiedAt: ts,
      },
      assetGrants:
        scenario === "p14d" || scenario === "p14d-changed"
          ? [
              {
                assetId: "ast_hk_edge",
                allowRead: true,
                allowQuery: true,
                allowChange: true,
                allowDangerous: false,
                includeFutureScope: false,
                returnScope: "full",
              },
              {
                assetId: "ast_cloudflare",
                allowRead: true,
                allowQuery: true,
                allowChange: false,
                allowDangerous: false,
                includeFutureScope: false,
                returnScope: "full",
              },
            ]
          : [],
      projectGrants:
        scenario === "p14d" || scenario === "p14d-changed"
          ? [
              {
                projectId: "prj_website",
                allowMetadata: true,
                allowMemory: true,
                allowHandoff: true,
                allowWsRead: true,
                allowWsEdit: false,
                allowWsExec: false,
                allowDelegate: false,
                delegateOnly: false,
                returnScope: "full",
              },
            ]
          : [],
      revision: 2,
      createdAt: fx.ago(2 * fx.HOUR),
      updatedAt: ts,
    },
    {
      id: "rc_claude",
      name: "Claude 手机端",
      preset: "claude",
      authMethod: "oauth-pkce",
      isDefault: false,
      oauthClientId: "oauth_claude_1",
      revoked: false,
      lastUsedAt: ts,
      lastTestOk: true,
      lastTestAt: ts,
      capabilities: {
        verified: true,
        supportsElicitation: true,
        supportsCards: true,
        supportsStreaming: true,
        supportsNotifications: true,
        protocolVersion: "2025-03-26",
        clientName: "Claude",
        verifiedAt: ts,
      },
      assetGrants: [
        {
          assetId: "ast_hk_edge",
          allowRead: true,
          allowQuery: true,
          allowChange: true,
          allowDangerous: false,
          includeFutureScope: false,
          returnScope: "full",
        },
        {
          assetId: "ast_cloudflare",
          allowRead: true,
          allowQuery: true,
          allowChange: false,
          allowDangerous: false,
          includeFutureScope: false,
          returnScope: "full",
        },
      ],
      projectGrants: [
        {
          projectId: "prj_website",
          allowMetadata: true,
          allowMemory: true,
          allowHandoff: true,
          allowWsRead: true,
          allowWsEdit: false,
          allowWsExec: false,
          allowDelegate: true,
          delegateOnly: false,
          returnScope: "full",
        },
      ],
      revision: 2,
      createdAt: fx.ago(2 * fx.HOUR),
      updatedAt: ts,
    },
    {
      id: "rc_orca",
      name: "Orca 工作台",
      preset: "orca",
      authMethod: "bearer",
      isDefault: false,
      tokenPrefix: "clk_9a2f",
      revoked: false,
      lastUsedAt: ts,
      lastTestOk: true,
      lastTestAt: ts,
      capabilities: {
        verified: true,
        supportsElicitation: false,
        supportsCards: false,
        supportsStreaming: true,
        supportsNotifications: false,
        protocolVersion: "2025-03-26",
        clientName: "Orca",
        verifiedAt: ts,
      },
      assetGrants: [
        {
          assetId: "ast_hk_edge",
          allowRead: true,
          allowQuery: true,
          allowChange: false,
          allowDangerous: false,
          includeFutureScope: false,
          returnScope: "summary-only",
        },
      ],
      projectGrants: [],
      revision: 1,
      createdAt: fx.ago(fx.HOUR),
      updatedAt: ts,
    },
  ]
  db.executionConfig = {
    defaultPreference: "ask-as-needed",
    defaultDeviceId: "local",
    defaultExecutorId: "exec_win_codex",
    allowRemoteDelegation: true,
    revision: 2,
  }
  db.executors = defaultExecutors(ts).map((e) =>
    e.available ? { ...e, enabled: true } : e
  )
  const web = db.projects.find((p) => p.id === "prj_website")
  if (web) {
    web.remoteAccess = {
      enabled: true,
      allowMetadata: true,
      allowWsRead: true,
      allowWsEdit: true,
      allowWsExec: true,
      allowDelegate: true,
      delegateOnly: false,
      summaryOnly: false,
    }
    web.workspaces = web.workspaces.map((w) => ({
      ...w,
      remoteAccess: {
        enabled: true,
        readFiles: true,
        editFiles: true,
        runCommands: true,
        delegateOnly: false,
        summaryOnly: false,
      },
    }))
    web.executionPref = {
      mode: "prefer-delegate",
      defaultDeviceId: "local",
      defaultExecutorId: "exec_win_codex",
    }
  }
  const api = db.projects.find((p) => p.id === "prj_api")
  if (api) {
    api.remoteAccess = {
      enabled: true,
      allowMetadata: true,
      allowWsRead: false,
      allowWsEdit: false,
      allowWsExec: false,
      allowDelegate: true,
      delegateOnly: true,
      summaryOnly: false,
    }
  }
  const task = db.tasks.find((t) => t.id === "tsk_download_fix")
  if (task) {
    task.executionMode = "delegate"
    task.executorId = "exec_win_codex"
    task.clientId = "rc_claude"
    task.returnScope = "full"
  }
  db.operations.unshift({
    id: "op_p12_remote_1",
    assetId: "ast_hk_edge",
    envId: "windows",
    at: ts,
    sessionId: "mcp_claude_1",
    cwd: "D:\\desk\\Desktop\\cloudlink\\website",
    command: "ws_edit_file worker/index.js",
    decision: "allowed",
    source: "remote-mcp",
    caller: { agent: "claude-code", provenance: "remote-client" },
    checked: true,
    executionState: "succeeded",
    durationMs: 145,
    clientId: "rc_claude",
    clientName: "Claude 手机端",
    taskId: "tsk_download_fix",
    workspaceId: "ws_website",
    diff: "--- a/worker/index.js\n+++ b/worker/index.js\n@@ -42,3 +42,3 @@\n-const asset = assets.find((a) => a.name.endsWith('.exe'))\n+const asset = assets.find((a) => a.name.endsWith('x64-setup.exe'))\n",
    returnScope: "full",
  })
}
const healthScenario = new URLSearchParams(window.location.search).get("monitorScenario")
const showHealth = healthScenario === "health-showcase" || healthScenario === "os-notify-disabled"
if (scenario === "p13" || showHealth) {
  const ts = fx.ago(3 * 60 * 1000)
  db.assets.push({
    id: "ast_oracle",
    type: "cli",
    cliProvider: "oracle",
    handle: "oracle",
    account: "tenancy-demo",
    name: "Oracle Cloud",
    summary: "OCI compute instances in ap-singapore-1",
    cli: {
      binary: "oci",
      envStates: {
        windows: { installed: false, authenticated: false, expired: false, checkedAt: ts },
        [fx.WSL]: {
          installed: true,
          authenticated: true,
          expired: false,
          version: "3.50.0",
          path: "/home/me/bin/oci",
          account: "tenancy-demo",
          checkedAt: ts,
        },
      },
      scope: showHealth ? [
        { id: "ocid1.instance.oc1.ap-singapore-1.hkedge01", kind: "instance", name: "hk-edge-arm", selected: true,
          oci: { region: "ap-singapore-1", shape: "VM.Standard.A1.Flex", lifecycleState: "RUNNING", observedAt: ts } },
        { id: "ocid1.instance.oc1.ap-singapore-1.sgdb01", kind: "instance", name: "sg-db-primary", selected: true,
          oci: { region: "ap-singapore-1", shape: "VM.Standard.E4.Flex", lifecycleState: "RUNNING", observedAt: ts } },
        { id: "ocid1.instance.oc1.ap-singapore-1.offline", kind: "instance", name: "sg-backup", selected: true,
          address: "203.0.113.56", oci: { region: "ap-singapore-1", shape: "VM.Standard.E2.1.Micro", lifecycleState: "STOPPED", observedAt: ts } },
        { id: "ocid1.instance.oc1.ap-singapore-1.hidden", kind: "instance", name: "sg-private", selected: false },
      ] : [
        { id: "ocid1.instance.oc1.ap-singapore-1.demo1", kind: "instance", name: "instance-sg-edge", selected: true },
      ],
    },
    agent: { agents: ["claude-code"], mode: "confirm-changes" },
    guardrails: { rules: [] },
    notes: "",
    createdAt: fx.ago(fx.DAY),
    updatedAt: ts,
  })
}
if (scenario === "p13") {
  const ts = fx.ago(3 * 60 * 1000)
  db.hubPairingSecret = "hubsec_demo_p13_secret_0123456789"
  db.hubConfig = {
    enabled: true,
    hubId: "hub_demo_p13",
    hubUrl: "https://hub.example.test",
    deployedAssetId: "ast_hk_edge",
    deployMode: "systemd-binary",
    tlsMode: "acme",
    pairingConfigured: true,
    hubSshPublicKey: "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIDemoHubKeyP13 cloudlink-hub-hub_demo_p13",
    hubSshFingerprint: "SHA256:cloudlinkHubDemoP13Fingerprint",
    lastSyncedAt: ts,
    lastSyncSeq: 4,
    revision: 2,
  }
  db.hubStatus = {
    connectionState: "connected",
    syncState: "conflict",
    desktopOnlineOnHub: true,
    hubVersion: "0.9.0",
    hubReachable: true,
    pendingRevocations: 0,
    pendingSyncItems: 0,
    unresolvedConflicts: 1,
    reconnectAttempt: 0,
    lastSyncedAt: ts,
    checkedAt: ts,
  }
  db.offlineServers = [
    {
      assetId: "ast_hk_edge",
      enabled: true,
      keyInstalled: true,
      keyFingerprint: "SHA256:cloudlinkHubDemoP13Fingerprint",
      verifiedAt: ts,
      syncState: "synced",
      revision: 1,
    },
  ]
  db.hubCloudSecrets.set("ast_cloudflare", { apiToken: "cf_mock_verified_token" })
  db.offlineClouds = [
    {
      assetId: "ast_cloudflare",
      provider: "cloudflare",
      enabled: true,
      authKind: "bearer-token",
      credentialConfigured: true,
      verifiedIdentity: "blessc.com",
      verifiedOperations: ["zones:list", "dns:list", "workers:list"],
      status: "verified",
      verifiedAt: ts,
      syncState: "synced",
      revision: 1,
    },
  ]
  db.hubConflicts = [
    {
      id: "hconf_demo_1",
      entityKind: "memory",
      entityId: "mem_hk_deploy",
      title: "API 容器部署目录与重载顺序",
      localRevision: 2,
      remoteRevision: 2,
      localSummary: "本机更新：重载前先运行 nginx -t 并检查 1Panel 面板日志",
      remoteSummary: "Hub 离线更新：确认 compose 文件位于 /opt/1panel/docker/compose/api",
      localUpdatedAt: ts,
      remoteUpdatedAt: ts,
      detectedAt: ts,
      resolved: false,
    },
  ]
  db.executors.push({
    id: "exec_remote_hk_codex",
    deviceId: "dev_hk_build",
    deviceLabel: "香港边缘节点",
    envId: "linux",
    agent: "codex",
    label: "Codex · 香港边缘节点",
    binaryPath: "/usr/local/bin/codex",
    version: "codex-cli 0.34.0",
    enabled: false,
    online: true,
    available: false,
    remote: true,
    experimental: false,
    sshAssetId: "ast_hk_edge",
    capabilities: {
      canStart: false,
      canQuery: false,
      canCancel: false,
      canResume: false,
      enforcesScope: false,
      returnsDiff: false,
      supportsSummaryOnly: false,
    },
    verifiedAt: ts,
    unavailableReason: "experimental-unverified",
  })
}
export const LATENCY = scenario === "slow" ? 1500 : 120

let seq = 0
export const newId = (prefix: string) => `${prefix}_${Date.now().toString(36)}${(seq++).toString(36)}`
export const now = () => new Date().toISOString()
export const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms))
export const fail = (id: IpcError["id"], params?: IpcError["params"]): never => {
  throw { id, params } satisfies IpcError
}

export const assetById = (id: string) => db.assets.find((a) => a.id === id) ?? fail("not-found")
export const aliasOf = (id: string) => {
  const a = db.assets.find((x) => x.id === id)
  return a ? handleOf(a) : id
}
export const serverById = (id: string): ServerAsset => {
  const a = assetById(id)
  return a.type === "vps" ? a : fail("not-found")
}
export const cliById = (id: string): CliAsset => {
  const a = assetById(id)
  return a.type === "cli" ? a : fail("not-found")
}
export const availableEnvs = () =>
  db.environments.filter((e) => e.available && (db.settings.environments.find((x) => x.id === e.id)?.enabled ?? true))

export function logActivity(item: Omit<ActivityItem, "id" | "at">) {
  const full: ActivityItem = { ...item, id: newId("act"), at: now() }
  db.activity.unshift(full)
  void emit("activity://new", { item: full })
}

/** 同一个 Agent 在各运行环境的目录共用一个 AgentKey：内置取 AgentId，自定义目录取 `custom:<名称>` */
export const agentKeyOf = (agent: AgentId, label: string) => (agent === "custom" ? `custom:${label.trim()}` : agent)

const AGENT_ORDER: Record<AgentId, number> = { "claude-code": 0, universal: 1, antigravity: 2, trae: 3, "trae-cn": 4, kiro: 5, continue: 6, custom: 7 }

export const physicalUnit = (t: Target) => `${t.envId}|${t.envId === "windows" ? t.path.replaceAll("\\", "/").toLowerCase() : t.path}`
export const directoryMembers = (t: Target) => db.targets.filter((other) => physicalUnit(other) === physicalUnit(t) && !db.crossEnvironmentTargets.has(other.id))

function deliveryGroups(): Target[][] {
  const groups = new Map<string, Target[]>()
  const envs = new Set(availableEnvs().map((e) => e.id))
  for (const t of db.targets.filter((t) => t.enabled && envs.has(t.envId) && !db.crossEnvironmentTargets.has(t.id))) {
    const key = physicalUnit(t)
    groups.set(key, [...(groups.get(key) ?? []), t])
  }
  return [...groups.values()]
}

/** 编译单元：已启用目标里不同的「运行环境 × Agent」，每个编译一份总 Skill */
export function compileUnits(): { envId: EnvId; agentKey: string; targets: Target[] }[] {
  const envs = availableEnvs().map((e) => e.id)
  const units = new Map<string, { envId: EnvId; agentKey: string; targets: Target[] }>()
  db.targets
    .filter((t) => t.enabled && envs.includes(t.envId))
    .sort((a, b) => envs.indexOf(a.envId) - envs.indexOf(b.envId) || AGENT_ORDER[a.agent] - AGENT_ORDER[b.agent] || a.label.localeCompare(b.label))
    .forEach((t) => {
      const key = `${t.envId}|${t.agentKey}`
      const unit = units.get(key) ?? { envId: t.envId, agentKey: t.agentKey, targets: [] }
      unit.targets.push(t)
      units.set(key, unit)
    })
  return [...units.values()]
}

/** 列入（3.4）：这项资源点选了这个 Agent × 该环境中有这台服务器的连接配置，或该环境的 CLI 已就绪 */
export function inclusionFor(a: Asset, envId: EnvId, agentKey: string): Inclusion {
  const base = { assetId: a.id, envId, agentKey }
  const out = (id: NonNullable<Inclusion["reason"]>["id"]): Inclusion => ({ ...base, included: false, reason: { id, params: { env: envId, cli: a.type === "cli" ? a.cli.binary : "" } } })
  const targets = db.targets.filter((t) => t.enabled && t.envId === envId && t.agentKey === agentKey)
  if (targets.length && targets.every((t) => db.crossEnvironmentTargets.has(t.id) || db.deliveries.some((d) => d.targetId === t.id && d.status === "broken" && d.statusDetail?.id.startsWith("path-")))) return out("not-written")
  if (!a.agent.agents.includes(agentKey)) return out("agent-off")
  if (a.type === "cli") {
    const state = a.cli.envStates[envId]
    const status = state ? cliEnvStatus(state) : "not-installed"
    if (status === "not-installed") return out("cli-not-installed")
    if (status !== "ready") return out("cli-not-logged-in")
    if (a.cliProvider === "github") {
      const snapshot = a.github?.envStates[envId]
      const complete = Boolean(
        a.github?.owner &&
          !a.github.migrationPending &&
          snapshot?.status === "complete" &&
          snapshot.identity &&
          snapshot.owner?.id === a.github.owner.id
      )
      const hadDelivered = targets.some((t) => {
        const d = db.deliveries.find((item) => item.targetId === t.id)
        return d?.status === "ok" && (!d.assetIds || d.assetIds.includes(a.id))
      })
      const retained = Boolean(
        hadDelivered &&
          a.github?.owner &&
          !a.github.migrationPending &&
          snapshot?.status === "partial" &&
          snapshot.reasonId === "scope-timeout" &&
          snapshot.lastCompleteAt &&
          snapshot.identity &&
          snapshot.owner?.id === a.github.owner.id
      )
      if (!complete && !retained) return out("github-scope-unverified")
    }
    return { ...base, included: true }
  }
  const c = a.connection
  if (c.source === "imported") return c.definedIn.includes(envId) ? { ...base, included: true } : out("not-defined")
  if (c.auth?.method === "password") return out("password-only")
  if (!c.definedIn.includes(envId)) return out("not-written")
  if (c.auth?.method === "key" && !c.auth.identityFile[envId]) return out("no-key-in-env")
  if (!db.environments.find((e) => e.id === envId)?.managedSshConfig.included) return out("include-missing")
  return { ...base, included: true }
}


const collator = new Intl.Collator("zh-CN", { numeric: true, sensitivity: "base" })

/** 总览表的顺序：按名称自然排序，重名按标识稳定排序 */
export const includedIn = (envId: EnvId, agentKey: string) =>
  db.assets
    .filter((a) => inclusionFor(a, envId, agentKey).included)
    .sort((a, b) => collator.compare(a.name, b.name) || handleOf(a).localeCompare(handleOf(b)))

export function emitDeliveries() {
  void emit("deliveries://changed", { deliveries: db.deliveries, inclusions: db.inclusions })
}

/**
 * 重新编译并同步副本（F-203、F-304 AC3）：每个「运行环境 × Agent」一份，只含分发给这个 Agent 的服务器。
 * 受阻的那一份保留上一次的产物。待同步、已过期的照常写入。被改动的副本和冲突不自动覆盖，要用户点「修复」（F-305）。
 * 副本缺失也留给「修复」：夹具要稳定复现「副本缺失」这个状态（PRD 6.10）。
 * silent 用于启动时（前端还没订阅事件）和调用方自己发事件、记活动的场合
 */
export function recompile(opts: { silent?: boolean } = {}): CompileStatus[] {
  const groups = deliveryGroups()
  db.sharedMismatches.clear()
  for (const group of groups) {
    const keys = [...new Set(group.map((target) => target.agentKey))]
    if (keys.length > 1 && db.assets.some((asset) => {
      const chosen = keys.filter((key) => asset.agent.agents.includes(key)).length
      return chosen > 0 && chosen < keys.length
    })) db.sharedMismatches.add(physicalUnit(group[0]))
  }
  const units = compileUnits()
  db.inclusions = db.assets.flatMap((a) => units.map((u) => inclusionFor(a, u.envId, u.agentKey)))
  const previous = db.compile
  db.compile = {}
  const statuses = groups.flatMap((members) => {
    const u = { envId: members[0].envId, agentKey: members[0].agentKey, targets: members }
    const key = `${u.envId}|${u.agentKey}`
    const list = includedIn(u.envId, u.agentKey).filter((asset) => members.every((member) => inclusionFor(asset, member.envId, member.agentKey).included))
    const status = toStatus(compileSkill(u.envId, u.agentKey, list, db.skillConfig, db.settings, db.projects), previous[key])
    if (!status.blocked) {
      for (const t of u.targets) {
        const d = db.deliveries.find((x) => x.targetId === t.id)
        if (db.crossEnvironmentTargets.has(t.id)) continue
        if (list.length === 0) {
          // 空交集也保留明确的两条提示，不能因为没有 Skill 就丢掉选择不一致状态。
          const mismatch = db.sharedMismatches.has(physicalUnit(t))
          if (mismatch && (!d || ["ok", "missing", "pending", "outdated"].includes(d.status))) {
            if (d) d.status = "missing"
            else db.deliveries.push({ id: newId("dlv"), targetId: t.id, envId: t.envId, path: `${t.path}${t.envId === "windows" ? "\\" : "/"}cloudlink-servers`, status: "missing", checkedAt: now() })
          } else if (d && !["conflict", "modified", "broken", "shared"].includes(d.status)) db.deliveries = db.deliveries.filter((x) => x !== d)
        } else if (!d) {
          db.deliveries.push({ id: newId("dlv"), targetId: t.id, envId: u.envId, path: `${t.path}${u.envId === "windows" ? "\\" : "/"}cloudlink-servers`, status: "ok", checkedAt: now() })
        } else if (d.status === "ok" || d.status === "outdated" || d.status === "pending" || (d.status === "shared" && d.statusDetail?.id === "shared-agent") || (d.status === "missing" && d.statusDetail?.id === "shared-selection-mismatch")) {
          // 空交集的占位记录不是被用户删除的副本；有共同资源可写时走正常发布，随后更新共用说明。
          d.status = "ok"
          d.checkedAt = now()
        }
        const written = db.deliveries.find((d) => d.targetId === t.id)
        const group = directoryMembers(t)
        if (written) {
          written.assetIds = written.status === "ok" ? list.map((asset) => asset.id) : undefined
          written.unitId = physicalUnit(t)
          written.sharedAgentKeys = group.length > 1 ? [...new Set(group.map((member) => member.agentKey))] : undefined
          if ((written.status === "ok" || written.status === "missing") && db.sharedMismatches.has(physicalUnit(t))) written.statusDetail = { id: "shared-selection-mismatch" }
          else if (written.status === "ok") written.statusDetail = written.sharedAgentKeys ? { id: "shared-directory" } : undefined
        }
      }
    }
    if (!opts.silent) {
      logActivity({
        kind: "compile",
        messageId: status.blocked ? "compile-blocked" : "compile-ok",
        params: { target: u.targets[0].label, env: u.envId, count: status.blocked ? status.errors : list.length },
        durationMs: 40,
        ok: !status.blocked,
      })
    }
    return [...new Set(members.map((member) => member.agentKey))].map((agentKey) => {
      const memberStatus = { ...status, agentKey }
      db.compile[`${u.envId}|${agentKey}`] = memberStatus
      return memberStatus
    })
  })
  // A disabled reader can still physically see a copy kept by another reader; show that fact without enabling it.
  for (const target of db.targets.filter((target) => !target.enabled && !db.crossEnvironmentTargets.has(target.id))) {
    const members = directoryMembers(target)
    const keys = [...new Set(members.map((member) => member.agentKey))]
    if (keys.length < 2) continue
    const active = db.deliveries.find((delivery) => delivery.status === "ok" && members.some((member) => member.enabled && member.id === delivery.targetId))
    const existing = db.deliveries.find((delivery) => delivery.targetId === target.id)
    if (!active) {
      if (existing?.statusDetail?.id === "shared-agent" && !db.deliveries.some((delivery) => delivery.status !== "missing" && members.some((member) => member.enabled && member.id === delivery.targetId))) db.deliveries = db.deliveries.filter((delivery) => delivery !== existing)
      continue
    }
    const shared: Delivery = { ...active, id: existing?.id ?? newId("dlv"), targetId: target.id, path: `${target.path}${target.envId === "windows" ? "\\" : "/"}cloudlink-servers`, status: "shared", assetIds: undefined, unitId: physicalUnit(target), sharedAgentKeys: keys, statusDetail: { id: "shared-agent", params: { agents: keys.join(",") } } }
    if (existing) Object.assign(existing, shared)
    else db.deliveries.push(shared)
  }
  if (!opts.silent) {
    emitCompiled()
    emitDeliveries()
  }
  return statuses
}

export function saveSnapshot(asset: Asset, statuses = recompile()): SaveResult {
  return { asset, statuses, inclusions: db.inclusions, deliveries: db.deliveries }
}

/** 编译单元变了（启用、停用、添加或移除目标）也要通知前端，消失的单元随之移除 */
export function emitCompiled() {
  void emit("compile://finished", { statuses: Object.values(db.compile) })
}

/** 预览草稿（F-204）：用已保存的探测信息、档位补全表单之外的字段 */
export function draftToAsset(input: AssetInput): Asset {
  const saved = input.id ? db.assets.find((a) => a.id === input.id) : undefined
  const agent = saved?.agent ?? { agents: [], mode: "confirm-changes" }
  if (input.type === "cli") {
    const rest = { ...input }
    delete rest.scope
    delete rest.cloudScope
    delete rest.github
    const cli = saved?.type === "cli" ? saved.cli : { binary: "cf" as const, envStates: {}, scope: input.scope ?? [] }
    return {
      ...rest,
      cloudScope: saved?.type === "cli" ? saved.cloudScope : undefined,
      github: saved?.type === "cli" ? saved.github : undefined,
      id: input.id ?? "draft",
      handle: saved?.type === "cli" ? saved.handle : input.cliProvider,
      cli,
      agent,
      createdAt: saved?.createdAt ?? now(),
      updatedAt: now(),
    }
  }
  const server = saved?.type === "vps" ? saved : undefined
  const c = input.connection
  return {
    ...input,
    id: input.id ?? "draft",
    connection: {
      ...(server?.connection ?? { definedIn: [], resolved: null, verified: null }),
      ...(c.source === "managed"
        ? {
            source: "managed" as const,
            sshAlias: c.sshAlias,
            host: c.host,
            port: c.port,
            user: c.user,
            proxyJump: c.proxyJump,
            definedIn: c.definedIn,
            auth: { ...c.auth, generatedByCloudLink: false, passwordSaved: false },
          }
        : { source: "imported" as const, sshAlias: c.sshAlias }),
    },
    agent,
    probe: server?.probe ?? { lastRunId: null, lastSuccessAt: null, status: "never" },
    createdAt: saved?.createdAt ?? now(),
    updatedAt: now(),
  }
}
