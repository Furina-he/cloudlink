// 全部界面文案（PRD 6.11、9 国际化）。后端只返回 id 和参数，句子在这里拼
import type {
  ActivityKind,
  ActivityMessageId,
  AgentBrand,
  AgentId,
  AgentNoteFlag,
  AuthMethod,
  CliProvider,
  CliScopeKind,
  CloudOfflineCredentialStatus,
  DeliveryStatus,
  DeliveryStepStatus,
  DiagnosticStage,
  DiagnosticSummaryId,
  SshClientKind,
  DistributeBlockReason,
  EnvId,
  ExecutionModeChoice,
  ExecutionPreference,
  ExecutionState,
  ExecutorUnavailableReason,
  GuardDetailId,
  GuardReasonId,
  GuardState,
  HubConflictResolution,
  HubConnectionState,
  HubDeployMode,
  HubSyncEntityKind,
  HubSyncState,
  HubTlsMode,
  InclusionReasonId,
  InvocationProvenance,
  IpcErrorId,
  LintId,
  LintLevel,
  MemoryKind,
  MemoryOrganizeReasonId,
  MemoryScope,
  MemorySource,
  MemoryStaleReasonId,
  MemoryStatus,
  Mode,
  OfflineCapabilityStatus,
  OfflineReasonId,
  OfflineResourceKind,
  OperationDecision,
  PatchApplyState,
  ProbeChange,
  ProbeChangeKind,
  ProbeState,
  ProbeStep,
  ProbeStepStatus,
  ProjectEvidenceId,
  ProjectLinkRole,
  ProjectLinkSource,
  ProjectLinkVerification,
  RelationKind,
  RemoteAuthMethod,
  RemoteClientPreset,
  RemoteReturnScope,
  RemoteRunningMode,
  RemoteTunnelMode,
  RemoteTunnelState,
  SshErrorId,
  TaskChannel,
  TaskStatus,
  TrayCopy,
  WorkspaceStatus,
} from "@/bindings"
import type { PanelTemplateId } from "@/lib/panelTemplates"
import type { ValidationKey } from "@/lib/schemas"
import type { CliEnvStatus, ConnState } from "@/stores/assets"
import type { UpdateTask } from "@/stores/update"

type Params = Record<string, string | number> | undefined
type Msg = (p: Params) => string

/** 名称后面紧跟中文时：以英文或数字结尾的名称留一个空格（「hk-edge 已添加」「东京节点已添加」） */
const spaced = (name: string) => (/[A-Za-z0-9]$/.test(name) ? `${name} ` : name)

/** 取参数，缺省时用占位，避免文案里出现 undefined */
const v = (p: Params, key: string) => String(p?.[key] ?? "…")

const MODE_LABEL: Record<Mode, string> = {
  "confirm-changes": "确认变更",
  "auto-ops": "自动运维",
}
const AGENT_LABEL: Record<AgentId, string> = {
  "claude-code": "Claude Code",
  universal: "通用目录",
  antigravity: "Antigravity",
  trae: "Trae",
  "trae-cn": "Trae CN",
  kiro: "Kiro",
  continue: "Continue",
  custom: "自定义目录",
}
/** 资源行上 Agent 按钮的短名称；自定义目录用用户填的名称 */
const AGENT_SHORT: Record<Exclude<AgentId, "custom">, string> = {
  "claude-code": "Claude Code",
  universal: "通用",
  antigravity: "Antigravity",
  trae: "Trae",
  "trae-cn": "Trae CN",
  kiro: "Kiro",
  continue: "Continue",
}
/** 检测到的 Agent 品牌（产品名，不翻译） */
const BRAND_NAME: Record<AgentBrand, string> = {
  "claude-code": "Claude Code",
  codex: "Codex",
  cursor: "Cursor",
  windsurf: "Windsurf",
  "gemini-cli": "Gemini CLI",
  antigravity: "Antigravity",
  copilot: "GitHub Copilot",
  opencode: "OpenCode",
  cline: "Cline",
  "roo-code": "Roo Code",
  "kilo-code": "Kilo Code",
  goose: "Goose",
  amp: "Amp",
  "qwen-code": "Qwen Code",
  droid: "Factory Droid",
  augment: "Augment",
  crush: "Crush",
  junie: "Junie",
  warp: "Warp",
  trae: "Trae",
  "trae-cn": "Trae CN",
  kiro: "Kiro",
  continue: "Continue",
  orca: "Orca",
}
/** 关系句子里的一组名称：每个都是等宽片段（`名称`），用顿号分隔 */
const codeList = (p: Params, key: string) =>
  v(p, key)
    .split("、")
    .filter(Boolean)
    .map((x) => `\`${x}\``)
    .join("、")
const codeOf = (p: Params, key: string) => `\`${v(p, key)}\``
const envShort = (id: EnvId) =>
  id === "windows"
    ? "Windows"
    : id === "macos"
      ? "macOS"
      : id === "linux"
        ? "Linux"
        : "WSL"
const envLong = (id: EnvId) =>
  id.startsWith("wsl:") ? `WSL ${id.slice(4)}` : envShort(id)
const envOf = (p: Params) => envLong(v(p, "env") as EnvId)
/** 「Claude Code（Windows）」：一份总 Skill 属于哪个 Agent、哪个运行环境；没有 target 参数时只写运行环境 */
const targetOf = (p: Params) => {
  const raw = p?.target ? v(p, "target") : ""
  const name = raw ? (AGENT_LABEL[raw as AgentId] ?? (raw.startsWith("custom:") ? raw.slice(7) : raw)) : ""
  return name ? `${name}（${envOf(p)}）` : `${envOf(p)} `
}
/** Lint 的主语：资源的问题写名称（「新加坡数据库 里」），全局内容按分区写「资源关系里」或「运维约定里」 */
const within = (p: Params) =>
  p?.alias
    ? `${p.alias} 里`
    : p?.section === "relations"
      ? "资源关系里"
      : p?.section === "conventions"
        ? "运维约定里"
        : "资源关系或运维约定里"

/** ssh 错误分类（PRD 8.3）：标题 + 下一步。探测和测试连接共用 */
const SSH_ERROR: Record<SshErrorId, { title: Msg; hint: Msg }> = {
  "auth-failed": {
    title: (p) => `${v(p, "alias")} 拒绝了密钥认证`,
    hint: () =>
      "确认公钥已加入服务器的 ~/.ssh/authorized_keys；认证方式为 ssh-agent 时，在终端运行 ssh-add -l 确认密钥已加载。",
  },
  "password-rejected": {
    title: (p) => `${v(p, "alias")} 拒绝了密码`,
    hint: () =>
      "重新输入密码；确认服务器允许密码登录（PasswordAuthentication yes）。",
  },
  "host-key-unknown": {
    title: (p) => `本机还不认识 ${v(p, "alias")} 的主机密钥`,
    hint: () =>
      "点「测试连接」，核对指纹后信任。CloudLink 只沿用你在 known_hosts 里确认过的同一把公钥，不会自动信任陌生的主机密钥。",
  },
  "host-key-changed": {
    title: (p) =>
      `${v(p, "alias")} 的主机密钥变了，可能是重装了系统，也可能是中间人攻击`,
    hint: () => "核实之后，手动更新 known_hosts。",
  },
  "resolve-failed": {
    title: (p) => `无法解析 ${v(p, "alias")} 的地址`,
    hint: () =>
      "检查地址是否填写正确；导入的服务器检查 ssh config 中的 HostName。",
  },
  timeout: {
    title: (p) => `连接 ${v(p, "alias")} 超时（10 秒）`,
    hint: () => "检查网络、防火墙和安全组。",
  },
  "connection-refused": {
    title: (p) => `${v(p, "alias")} 的 SSH 端口拒绝连接`,
    hint: () => "检查 sshd 是否运行、端口是否正确。",
  },
  "needs-interaction": {
    title: () => "密钥需要输入口令，但当前无法交互",
    hint: () => "用 ssh-agent 加载密钥，并把认证方式改为 ssh-agent。",
  },
  "key-permissions": {
    title: () => "私钥文件权限过宽，ssh 拒绝使用",
    hint: (p) =>
      String(p?.env ?? "").startsWith("wsl:")
        ? "WSL 中的 ssh 要求私钥只有你能读（600 权限）。用「复制到 WSL」放一份副本到 ~/.ssh/。"
        : "Windows 版 OpenSSH 拒绝其他用户也能读取的私钥，下载目录里的密钥常见这个问题。用「复制到 ~/.ssh」放一份只有你能读的副本，原文件不动。",
  },
  "key-not-found": {
    title: (p) => `找不到私钥文件 ${v(p, "path")}`,
    hint: () => "检查路径是否正确，或者重新选择私钥文件。",
  },
  "key-invalid": {
    title: (p) =>
      p?.reason === "putty"
        ? "这是 PuTTY 格式的私钥（.ppk），OpenSSH 不能直接使用"
        : p?.reason === "public-key"
          ? "选择的是公钥（.pub），不是私钥"
          : "无法识别这个私钥文件",
    hint: (p) =>
      p?.reason === "putty"
        ? "用 PuTTYgen 打开它，选 Conversions → Export OpenSSH key 导出后再选择导出的文件。"
        : p?.reason === "public-key"
          ? "选择同名但不带 .pub 的那个文件。"
          : "选择 OpenSSH 格式的私钥（以 -----BEGIN 开头）。",
  },
  partial: {
    title: (p) => `部分信息采集失败：${v(p, "section")} 需要权限`,
    hint: (p) => `把用户加入 ${v(p, "section")} 组，或者忽略这一段。`,
  },
  unknown: {
    title: (p) => `连接 ${v(p, "alias")} 失败`,
    hint: () => "核对连接参数、SSH 客户端和服务器端的 SSH 服务状态后重试；有连接诊断时可复制安全摘要排查。",
  },
}
/** 活动和 IPC 错误里带着 ssh 错误 id（params.error） */
const sshTitle = (p: Params) =>
  SSH_ERROR[(p?.error as SshErrorId) ?? "unknown"]?.title(p) ?? v(p, "error")
const sshHint = (p: Params) =>
  (SSH_ERROR[(p?.error as SshErrorId) ?? "unknown"] ?? SSH_ERROR.unknown).hint(p)

/** 未列入的原因（F-303 AC2），参数里带 env */
const INCLUSION_REASON: Record<InclusionReasonId, Msg> = {
  "agent-off": () => "没有分发给这个 Agent",
  unverified: () => "还没有通过连接验证，请先测试连接",
  "env-unavailable": (p) => `${envOf(p)} 暂时不可用`,
  "password-only": () => "只用密码认证，Agent 无法输入密码",
  "not-defined": (p) => `${envOf(p)} 的 ssh config 里没有这个别名`,
  "not-written": (p) => `没有勾选在 ${envOf(p)} 里可用`,
  "include-missing": (p) => `SSH 配置在 ${envOf(p)} 里还没生效`,
  "no-key-in-env": (p) => `${envOf(p)} 中没有配置私钥`,
  "cli-not-installed": (p) => `${envOf(p)} 没有安装 ${v(p, "cli")}`,
  "cli-not-logged-in": (p) => `${envOf(p)} 的 ${v(p, "cli")} 还没有登录`,
  "github-scope-unverified": (p) => `${envOf(p)} 登录有效，但 GitHub 仓库范围尚未完整核对`,
}

/** 同上，用在已经写明运行环境的问题行副行里，不再重复环境名 */
const INCLUSION_REASON_IN_ENV: Record<InclusionReasonId, Msg> = {
  "agent-off": () => "没有分发给这个 Agent",
  unverified: () => "还没有通过连接验证，请先测试连接",
  "env-unavailable": () => "这个运行环境暂时不可用",
  "password-only": () => "只用密码认证，Agent 无法输入密码",
  "not-defined": () => "ssh config 里没有这个别名",
  "not-written": () => "没有勾选在这个运行环境里可用",
  "include-missing": () => "SSH 配置在这里还没生效",
  "no-key-in-env": () => "这里没有配置私钥",
  "cli-not-installed": (p) => `没有安装 ${v(p, "cli")}`,
  "cli-not-logged-in": (p) => `${v(p, "cli")} 还没有登录`,
  "github-scope-unverified": () => "登录有效，但仓库范围尚未完整核对；保留已有选择，暂不扩大提供范围。请用上方「重新核对」，不必重复登录",
}

/** 护栏未生效、不可用的原因（F-306 AC5） */
const GUARD_DETAIL: Record<GuardDetailId, Msg> = {
  "entry-missing": () => "settings.json 中的条目被删除了",
  "self-test-failed": () => "护栏程序自检失败",
  "hooks-disabled": () => "settings.json 设置了 disableAllHooks",
  "settings-invalid": () =>
    "settings.json 不是合法的 JSON，CloudLink 没有修改它",
  "interop-disabled": () => "WSL 互操作已关闭，护栏程序无法运行",
}

const DISTRIBUTE_BLOCK: Record<DistributeBlockReason, string> = {
  unverified: "连接还没有通过验证，先测试连接",
  failed: "最近一次连接失败，测试连接通过后才能分发",
  "password-only": "只用密码认证，Agent 无法输入密码；先改用密钥登录",
  "cli-not-ready": "CLI 还没有在任何运行环境里就绪；先安装并登录",
  "github-scope-unverified": "GitHub 登录有效，但仓库范围尚未完整核对；请用上方「重新核对」，不必重复登录",
}

export type ViewId = "servers" | "agents" | "activity" | "settings"

export const copy = {
  app: { name: "CloudLink", skipToMain: "跳到主内容" },

  nav: { servers: "资源", agents: "Agent", activity: "动态", settings: "设置" } satisfies Record<
    ViewId,
    string
  >,

  navBadge: {
    servers: (n: number) => `共 ${n} 项资源`,
    blocked: (n: number) => `${n} 项资源导致编译受阻`,
    agents: (n: number) => `${n} 个问题需要处理`,
  },

  shell: {
    nav: "主导航",
    openCommand: "打开命令面板",
    search: "搜索资源",
    add: "添加",
    navToSide: "导航移到左侧",
    navToTop: "导航移到顶部",
    activityPending: "有待确认的事项",
    minimize: "最小化",
    maximize: "最大化或还原",
    close: "关闭",
    guardOn: (n: number) => (n > 0 ? `护栏运行中 · 今天拦截 ${n} 条` : "护栏运行中"),
    guardOff: "护栏未生效",
    starting: "正在打开 CloudLink…",
    startFailed: "暂时无法打开 CloudLink",
    startFailedHint: "未能连接应用服务。请重试；若仍无法打开，请重启 CloudLink。",
    nativeThemeFailed: "原生窗口的主题未能同步",
    loadFailed: "加载数据失败",
    retry: "重试",
  },

  command: {
    title: "命令面板",
    description: "搜索视图、资源或操作",
    placeholder: "输入视图、资源名称、标识或操作",
    empty: "没有匹配的命令",
    groups: { navigate: "跳转", servers: "资源", system: "系统" },
    // 中文和英文之间留一个空格（「前往 Agent」），与其余文案一致
    goTo: (view: string) =>
      /^[A-Za-z]/.test(view) ? `前往 ${view}` : `前往${view}`,
    actions: {
      newServer: "添加 SSH 服务器",
      newProject: "添加项目",
      // 云平台和代码托管（GitHub）都走这一条，不写「云平台 CLI」
      addCli: (name: string) => `添加 ${name}`,
      importSsh: "从 ssh config 导入",
      // 以下几条针对打开着的那项资源，写出它的标识（输入标识也能搜到）；没打开资源时不出现
      testCurrent: (handle: string) => `测试 ${handle} 的连接`,
      recheckCli: (handle: string) => `重新检测 ${handle}`,
      probeCurrent: (handle: string) => `探测 ${handle}`,
      probeAll: "探测全部",
      // 动词在前，和其余命令一致；中文名称（「通用目录」）前不留空格，英文名称前留一个
      distributeTo: (agent: string, handle: string) => `把 ${handle} 分发给${/^[A-Za-z0-9]/.test(agent) ? " " : ""}${agent}`,
      stopTo: (agent: string, handle: string) => `停止把 ${handle} 分发给${/^[A-Za-z0-9]/.test(agent) ? " " : ""}${agent}`,
      setMode: (handle: string, mode: string) => `把 ${handle} 切换为「${mode}」`,
      preview: "预览 Skill",
      allReadOnly: "全部改为确认变更",
      theme: "切换主题",
    },
    back: "返回",
    theme: {
      system: "主题：跟随系统",
      light: "主题：浅色",
      dark: "主题：深色",
    },
    themeSet: {
      system: "已切换为跟随系统",
      light: "已切换为浅色主题",
      dark: "已切换为深色主题",
    },
  },

  env: {
    short: envShort,
    long: envLong,
  },

  agent: AGENT_LABEL,
  agentShort: AGENT_SHORT,
  brand: BRAND_NAME,
  /** 一份总 Skill 的名称：Agent（运行环境） */
  agentInEnv: (agent: string, env: string) => `${agent}（${env}）`,

  mode: MODE_LABEL,
  modeHint: {
    "confirm-changes":
      "查询直接执行，变更先问你。高危或目标明确但解析不明时仍需确认；凭据红线和目标不明一律拒绝。",
    "auto-ops":
      "删除数据、关键服务、内容不可见的脚本、重启或关闭主机、修改防火墙、修改 SSH 配置或停止 sshd 先问你；其余变更直接执行。凭据红线和目标不明一律拒绝。",
  } satisfies Record<Mode, string>,

  /** 资源行和详情的连接状态（6.11 状态词表）。changed 仍是「未验证」，另附一句提示（F-106 AC4） */
  connState: {
    connected: "已连接",
    unverified: "未验证",
    failed: "连接失败",
    changed: "未验证",
  } satisfies Record<ConnState, string>,
  connChangedHint: "连接信息已修改，请重新测试",
  testing: "连接中",

  auth: {
    key: "私钥文件",
    agent: "ssh-agent",
    password: "密码",
  } satisfies Record<AuthMethod, string>,

  distributeBlock: DISTRIBUTE_BLOCK,
  inclusion: {
    included: "已列入",
    excluded: "未列入",
    /** 详情页 Agent 权限卡里的问题行标题（DESIGN.md Settings-style List） */
    cannotUse: (env: string, agents: string, kind: "server" | "cli") =>
      `${env} 里的 ${agents} 还用不了这${kind === "cli" ? "个平台" : "台服务器"}`,
  },
  inclusionReason: INCLUSION_REASON,
  inclusionReasonInEnv: INCLUSION_REASON_IN_ENV,
  /** 未列入时的处理入口 */
  inclusionFix: {
    "password-only": "改用密钥登录",
    "not-written": "编辑连接",
    "include-missing": "加入 SSH 配置",
    "no-key-in-env": "配置私钥",
    "cli-not-installed": "去安装",
    "cli-not-logged-in": "去登录",
    "github-scope-unverified": "重新核对",
  } as Partial<Record<InclusionReasonId, string>>,

  delivery: {
    pending: "同步中",
    ok: "已同步",
    missing: "副本缺失",
    modified: "副本被改动",
    outdated: "待同步",
    conflict: "冲突",
    broken: "同步失败",
    shared: "共用目录",
  } satisfies Record<DeliveryStatus, string>,

  probeState: {
    never: "从未探测",
    ok: "正常",
    stale: "已过期",
    failed: "失败",
  } satisfies Record<ProbeState, string>,
  probing: "探测中",

  compileState: { ok: "正常", warning: "有警告", blocked: "编译受阻" },

  guardState: {
    active: "已生效",
    "not-installed": "未安装",
    broken: "未生效",
    unavailable: "不可用",
  } satisfies Record<GuardState, string>,
  guardDetail: GUARD_DETAIL,

  decision: { allowed: "已放行", denied: "已拦下" } satisfies Record<
    OperationDecision,
    string
  >,
  /** 护栏拦下或标注的原因（8.6） */
  guardReason: {
    "read-only": "这项变更需要确认",
    "credential-read": "读取凭据文件",
    "volume-delete": "删除数据卷",
    "data-delete": "删除数据",
    "host-reboot": "重启或关闭主机",
    firewall: "修改防火墙",
    "ssh-config": "修改 SSH 配置或停止 sshd",
    "critical-service": "停止或删除标为「关键」的服务",
    "file-transfer": "文件上传需要确认",
    interactive: "不支持交互式登录",
    "cli-env-export": "导出云平台 CLI 的凭据",
    "cli-write": "这项云平台变更需要确认",
    "cli-destroy": "删库、删站或销毁云资源",
    "cli-account": "无法确认命令使用的是已绑定的云平台账号",
    "cli-scope": "命令目标不在已公开的范围内，或无法确认目标",
    unparsed: "目标已确定，但命令未能明确解析",
    "execution-channel": "请通过 CloudLink 执行入口操作这项资源",
    "execution-entry-mismatch": "所选入口与操作风险不符，请按返回的建议核对入口。",
    "execution-consent-unverified": "无法核实这次操作的单次许可，变更已暂停。请在已接入 CloudLink 的 Claude Code 交互窗口确认。已授权查询仍可使用。",
    "execution-rejected": "用户拒绝了本次操作。",
    "execution-cancelled": "用户已取消本次操作。",
    "execution-unavailable": "无法核实执行环境、策略或资源范围。",
    "runtime-protected": "不能结束或改写正在运行的命令检查",
    "cli-identity": "当前登录身份与资源绑定不符",
    "github-repo-delete": "删除 GitHub 仓库不允许审批",
    "github-delete": "覆盖或删除仓库内容",
    "github-default-force": "不允许强推默认分支或未明确指定的分支",
    "github-dangerous": "GitHub 仓库的高风险变更",
    "opaque-script": "内容不可见的脚本",
    "remote-unauthorized": "远程客户端未通过鉴权或已被撤销",
    "remote-scope-restricted": "目标超出当前远程客户端的授权范围",
    "workspace-credential-blocked": "命中工作区敏感凭据文件硬拦截规则（如 .env、私钥、证书）",
    "workspace-path-violation": "路径越界、包含符号链接／重解析点或触及受保护目录",
    "workspace-conflict": "文件自上次读取后已变化，为避免覆盖已中止修改",
    "delegate-only-blocked": "项目或客户端已设为「仅允许委派」，禁止远程直接读写或执行工作区",
    "delegation-disabled": "尚未开启远程委派任务或没有已验证可用的执行端",
  } satisfies Record<GuardReasonId, string>,
  unparsedAllowed: "未能解析，已放行",

  probeStep: {
    "resolve-alias": "解析别名",
    connect: "建立连接",
    "collect-system": "采集系统信息",
    "collect-services": "采集服务",
    "collect-ports": "采集监听端口",
    merge: "合并结果",
  } satisfies Record<ProbeStep, string>,
  probeStepStatus: {
    running: "进行中",
    done: "完成",
    error: "失败",
  } satisfies Record<ProbeStepStatus, string>,

  sshError: SSH_ERROR,
  /** 需要在终端执行的命令（6.4：用 CodeBlock 配复制按钮展示） */
  sshCommands: {
    "auth-failed": (p: Params) => ["ssh-add -l", `ssh ${v(p, "alias")} true`],
    "needs-interaction": () => ["ssh-add -l"],
  } as Partial<Record<SshErrorId, (p: Params) => string[]>>,

  /** Lint 规则（PRD 5.4）。带 alias 参数时主语是这项资源 */
  lint: {
    "description-too-long": (p) =>
      `description 有 ${v(p, "chars")} 个字符，已自动精简到 1024 以内`,
    "secret-detected": (p) =>
      p?.source === "notes"
        ? `${v(p, "alias")} 的笔记第 ${v(p, "line")} 行疑似有密钥（${v(p, "rule")}），已阻断发布`
        : `${within(p)}疑似有密钥（${v(p, "rule")}），已阻断发布`,
    "export-disabled-field": (p) =>
      `已关闭导出的「${v(p, "field")}」出现在 ${v(p, "alias")} 的${p?.source === "notes" ? "笔记" : "产物"}中，已阻断发布`,
    "missing-reference": (p) =>
      `内部编译异常：引用的 ${p?.file ? String(p.file) : v(p, "path")} 不存在`,
    "body-too-long": (p) =>
      `Skill 正文 ${v(p, "lines")} 行`,
    "probe-stale": (p) =>
      `${v(p, "alias")} 的探测数据已有 ${v(p, "days")} 天，建议重新探测`,
    "suspected-injection": (p) =>
      p?.source === "probe"
        ? `${p.alias ? `${p.alias} 的` : ""}服务器探测结果中出现「${v(p, "value")}」，像是写给 Agent 的指令，请核实`
        : p?.source === "notes"
          ? `${p.alias ? `${p.alias} 的` : ""}笔记中出现「${v(p, "value")}」，像是写给 Agent 的指令，请核实`
          : `${within(p)}有「${v(p, "value")}」，像是写给 Agent 的指令，请核实`,
    "publish-failed": (p) =>
      `${targetOf(p)}的编译产物无法写入。检查目录权限或占用情况后重试。`,
  } satisfies Record<LintId, Msg>,
  lintLevel: { error: "错误", warning: "警告", info: "提示" } satisfies Record<
    LintLevel,
    string
  >,

  /** IPC 错误（后端只给 id） */
  ipcError: {
    "not-found": () => "对象不存在，可能已被删除。刷新后重试。",
    "alias-taken": (p) => `${v(p, "alias")} 已被其他资源使用，请换一个。`,
    "alias-conflict": (p) =>
      `${envOf(p)} 的 ssh config 里已有 Host ${v(p, "alias")}，请换一个别名。`,
    "cannot-distribute": (p) =>
      DISTRIBUTE_BLOCK[v(p, "reason") as DistributeBlockReason] ??
      "这项资源还不能分发",
    "password-missing": () =>
      "凭据库里没有这台服务器的密码，先填写密码并测试连接。",
    "password-target-changed": () =>
      "地址、端口、用户或认证方式改过了，已保存的密码不会发往新的目标。请重新填写密码再测试。",
    "connection-failed": (p) => `${sshTitle(p)}。认证方式没有切换。${sshHint(p)}`,
    "settings-invalid": (p) =>
      p?.path
        ? `${v(p, "path")} 不是合法的 JSON，CloudLink 没有修改它。修好后再试。`
        : "输入的内容或路径不符合要求，请检查后重试。",
    "interop-disabled": (p) =>
      `${envOf(p)} 的 WSL 互操作已关闭，请启用后重试。`,
    "target-exists": (p) =>
      p?.path
        ? `${v(p, "path")} 与已有目标冲突，或无法确认归属。请换一个目录，或检查后重试。`
        : "目标目录存在冲突，或无法确认归属。请检查后重试。",
    "source-missing": (p) =>
      p?.path
        ? `找不到 ${v(p, "path")}。请检查路径后重试。`
        : "找不到可用的源文件或最新编译产物。到 Agent 页点「检查全部」重新生成后再试；仍然失败请重新安装 CloudLink。",
    "compile-blocked": () =>
      "编译受阻，暂时无法创建或修复副本。请先处理检查结果中的错误。",
    "cli-account-unavailable": () =>
      "当前 CLI 无法访问这个账号。请登录对应账号后重新检测。",
    "cli-scope-permission": () =>
      "当前账号没有读取资源范围的权限。请检查权限后重试。",
    "cli-scope-failed": () =>
      "无法读取当前账号的资源范围，请重新检测并刷新范围。",
    "cli-command-unsupported": () =>
      "当前 CLI 的命令或输出格式不受支持，请更新 CLI 后重新检测。",
    "cli-node-outdated": () =>
      "cf 需要 Node.js 22.23、24.22 或 26.12 及以上的对应大版本。请先升级 Node.js，再重新检测。",
    "terminal-command-invalid": () =>
      "这条命令不在支持的安装或登录指引中，请重新打开指引。",
    "note-has-secret": () => "这条笔记仍然疑似包含密钥。删掉密钥后再并入。",
    "reset-incomplete": () => "数据清理尚未完成，已暂停资源变更与分发。请在「设置 → 危险操作」中再次清空数据，重试剩余清理。",
    "update-busy": (p) =>
      `${updateWaitText(v(p, "task") as UpdateTask, v(p, "name"))}。`,
    "update-download-failed": () =>
      "下载安装包失败。请检查网络后重试，或到 GitHub Releases 手动下载。",
    "update-signature-invalid": () =>
      "安装包签名校验失败，已丢弃。请稍后重试，或到 GitHub Releases 手动下载。",
    "update-install-failed": () =>
      "无法启动安装程序。请重试，或到 GitHub Releases 手动下载。",
    "execution-unavailable": () => "命令检查暂时不可用。请检查运行环境并重试，不要换途径重复发送命令。",
    "execution-stale": () => "请求已变化或失效，没有再次执行。请刷新查看当前状态。",
    "project-stale": () => "项目信息已在别处更新，请刷新后重试。",
    "workspace-invalid": () => "工作区目录路径无效或不被允许，请检查路径后重试。",
    "memory-has-secret": (p) =>
      p?.rule
        ? `检测到疑似密钥或凭据（${v(p, "rule")}），已拦截写入。删去敏感信息后再保存。`
        : "检测到疑似密钥或凭据，已拦截写入。删去敏感信息后再保存。",
    "memory-has-injection": () => "内容像是写给 Agent 的控制指令，已拦截写入。请改写为客观事实或约定。",
    "memory-export-disabled": () => "笔记包含这项资源已关闭导出的信息，请删去后再并入。",
    "memory-stale": () => "这条共享记忆已在别处更新，请刷新后再保存。",
    "memory-convention-protected": () => "用户约定不能被自动覆盖，如需补充冲突发现请另记一条。",
    "task-scope-required": () => "请选择要交接的项目或资源。",
    "task-evidence-required": () => "请填写新的实际结果、核实依据和相关交付状态。",
    "task-stale": () => "任务状态已在别处更新，请刷新后再操作。",
    "scope-denied": () => "目标超出当前授权范围，已拒绝访问。",
    "remote-disabled": () => "远程接入当前未开启。请先在 Agent 页开启本机隧道。",
    "remote-stale": () => "远程接入配置或客户端授权已在别处更新，请刷新后重试。",
    "remote-port-unavailable": () => "指定的本机监听端口已被占用，请更换端口或改为自动分配（0）。",
    "tunnel-binary-missing": () => "尚未检测到 cloudflared。请点击下载或在本机安装后重试。",
    "tunnel-download-failed": () => "下载 cloudflared 失败。请检查网络后重试，或手动安装到系统 PATH。",
    "tunnel-config-invalid": () => "Named Tunnel 配置不完整，请先填写 Tunnel Token 并核对域名。",
    "remote-scope-confirmation-required": () => "首次开放或扩大远程授权范围需要先勾选并确认风险说明。",
    "executor-unavailable": () => "该执行端当前不可用或未通过能力验证，无法启用或接收委派。",
    "delegation-disabled": () => "尚未开启「允许远程委派任务」，不能把修改任务派发给本机执行端。",
    "delegation-paused": () => "当前版本暂缓后台委派执行，请直接执行并通过任务交接继续。",
    "workspace-conflict": () => "目标文件自上次读取后已被改动，请重新读取后再编辑。",
    "workspace-path-blocked": () => "目标路径越界、命中符号链接／重解析点或属于凭据文件，已拒绝访问。",
    "preference-intent-required": () => "只有由你明确选择保存偏好时才会更新项目默认执行方式。",
    "hub-not-configured": () => "尚未配对或部署自托管 Hub。请先完成 Hub 部署或配对。",
    "hub-pair-failed": () => "配对自托管 Hub 失败，请核对 Hub 地址（需为 HTTPS）与配对密钥。",
    "hub-unreachable": () => "无法连接自托管 Hub，请检查服务是否在线及网络可达性。",
    "hub-deploy-failed": () => "部署自托管 Hub 失败，请确认目标服务器连接已验证、域名合法且 SSH 可用。",
    "hub-auth-failed": () => "自托管 Hub 双向认证未通过，请核对配对密钥（至少 16 位）或重新配对。",
    "hub-conflict": () => "检测到桌面端与自托管 Hub 的并发编辑冲突，双方版本均已保留，请先选择保留策略。",
    "cloud-credential-invalid": () => "云平台离机 API 凭据无效或已过期，请更新后重新核验。",
    "cloud-identity-mismatch": () => "云平台离机凭据对应的账号或组织与本资源绑定身份不一致，已拒绝启用。",
    "cloud-adapter-unsupported": () => "该云平台暂不支持这项离机 API 操作。",
    "remote-executor-unverified": () => "远程执行端尚未通过独立核验，不能启用或委派任务。",
    internal: (p) =>
      p?.message
        ? `内部错误：${v(p, "message")}。打开日志目录查看详情。`
        : "操作失败，请打开日志目录查看详情。",
  } satisfies Record<IpcErrorId, Msg>,

  common: {
    cancel: "取消",
    undo: "撤销",
    close: "关闭",
    clear: "清除",
    showOptions: "展开选项",
    remove: (value: string) => `移除 ${value}`,
    copy: "复制",
    copied: "已复制",
    copiedValue: (value: string) => `已复制 ${value}`,
    done: "完成",
    retry: "重试",
    openLogs: "打开日志目录",
    optional: "可选",
    none: "无",
    more: "更多操作",
    createValue: (value: string) => `使用「${value}」`,
    noOptions: "没有匹配的选项",
    reveal: "在文件夹中显示",
  },

  /** 资源配电盘（PRD 6.4） */
  /** 资源行（PRD 6.3，2026-11-23 P10 修订） */
  row: {
    loggedIn: (account: string | null) => (account ? `已登录 ${account}` : "已登录"),
    modeShort: {
      "confirm-changes": "查询直接执行，变更先问你",
      "auto-ops": "除删除数据、重启主机、防火墙和 SSH 配置外都直接执行",
    } satisfies Record<Mode, string>,
    modeMenuLabel: (name: string) => `${name} 的档位`,
    autoOpsConfirm: (name: string) =>
      `为 ${name} 启用自动运维？除删除数据、关键服务、内容不可见的脚本、重启或关闭主机、修改防火墙、修改 SSH 配置或停止 sshd 外，变更不再逐次询问。`,
    switch: "切换",
  },

  servers: {
    add: "添加资源",
    addServer: "添加服务器",
    addCli: "云平台",
    importSsh: "从 ssh config 导入",
    searchPlaceholder: "搜索资源",
    searchLabel: "搜索资源",
    groupProjects: "项目",
    groupServers: "服务器",
    groupClis: "云平台",
    noMatch: "没有匹配的资源",
    noServers: "还没有服务器",
    noClis: "还没有接入云平台",
    connectCli: "连接云平台 CLI",
    clearSearch: "清除搜索",
    loading: "正在加载资源",
    loadFailedTitle: "没能加载资源",
    rowOpen: (name: string, state: string) => `${name}，${state}`,
    modeToggle: (name: string, mode: string, next: string) =>
      `${name} 当前是${mode}，点击切换为${next}`,
    agentsLabel: (name: string) => `将 ${name} 分发给哪些 Agent`,
    agentToggle: (name: string, agent: string) =>
      `将 ${name} 分发给 ${agent}`,
    noAgents: "没有启用的 Agent",
    edit: "编辑",
    editLabel: (handle: string) => `编辑 ${handle}`,
    editConnection: "编辑连接",
    moreLabel: (handle: string) => `${handle} 的更多操作`,
    notesBadge: (n: number) => `笔记 ${n}`,
    linkedTo: (aliases: string) => `关联 ${aliases}`,
    probingLabel: "探测中",
    osLabel: (os: string) => `系统：${os}`,
  },

  /** 云平台 CLI（F-104、6.5） */
  cli: {
    name: {
      cloudflare: "Cloudflare",
      vercel: "Vercel",
      oracle: "Oracle Cloud",
      github: "GitHub",
    } satisfies Record<CliProvider, string>,
    blurb: {
      cloudflare: "域名和 Worker",
      vercel: "前端和 Serverless 项目",
      oracle: "云主机和防火墙",
      github: "仓库，以及它们部署到哪里",
    } satisfies Record<CliProvider, string>,
    status: {
      ready: "已就绪",
      "not-installed": "未安装",
      "not-logged-in": "未登录",
      expired: "登录已过期",
    } satisfies Record<CliEnvStatus, string>,
    checking: "检测中",
    unchecked: "尚未检测",
    fix: {
      "not-installed": "去安装",
      "not-logged-in": "去登录",
      expired: "去登录",
    } satisfies Record<Exclude<CliEnvStatus, "ready">, string>,
    /** 资源行：「WSL 未登录」 */
    envProblem: (env: string, status: string) => `${env} ${status}`,
    kind: {
      zone: "域名 (Zones)",
      worker: "Workers",
      pages: "Pages",
      project: "项目",
      instance: "计算实例",
      repo: "仓库",
    } satisfies Record<CliScopeKind, string>,
    kindCount: {
      zone: (n: number) => `${n} 个域名`,
      worker: (n: number) => `${n} 个 Worker`,
      pages: (n: number) => `${n} 个 Pages 项目`,
      project: (n: number) => `${n} 个项目`,
      instance: (n: number) => `${n} 台实例`,
      repo: (n: number) => `${n} 个仓库`,
    } satisfies Record<CliScopeKind, (n: number) => string>,
    scopeNone: "未选资源",
    versionAccount: (version: string, account?: string) =>
      account ? `${version} · ${account}` : version,
    envCheckTitle: "Agent 在这些运行环境里用它",
    envCheckLabel: "各运行环境的 CLI 状态",
    noAgentEnvs:
      "还没有启用的 Agent，先到 Agent 页启用一个，这里才知道要检测哪个运行环境。",
    goAgents: "前往 Agent 页",
    installAndLogin: "安装并登录",
    login: "登录",
    viewCommands: "查看命令",
    hideCommands: "收起命令",
    /** 后台安装的浏览器登录（cf／vercel／gh）等待时按钮；OCI 仍用 reopenTerminal */
    restartSetup: "重新开始",
    reopenTerminal: "重新打开终端",
    waitingInstall: "等待安装完成…",
    waitingLogin: "等待登录…",
    setupNoteIdle: "登录由 CLI 自己完成，CloudLink 不保存登录凭据。",
    setupNoteInstall: "正在后台安装，完成后会自动打开浏览器让你登录；这里会自动更新。",
    setupNoteLogin: "已在浏览器打开授权页面，完成后这里会自动更新。",
    setupFailedInstall: "没有装上。可以重试，或换一种安装方式。",
    setupFailedLogin: "没有登录成功。可以重试。",
    /** OCI 的登录只有终端向导，保留可见终端（2026-11-21） */
    setupNoteInstallTerminal: "终端已打开。装好后会接着登录，按里面的提示操作；这里会自动更新。",
    setupNoteLoginTerminal: "终端已打开。登录在终端里完成，按里面的提示操作；这里会自动更新。",
    setupFailedInstallTerminal: "没有装上，原因在终端里。可以重试，或换一种安装方式。",
    setupFailedLoginTerminal: "没有登录成功，原因在终端里。可以重试。",
    setupTimedOut: "没有等到结果。可以重试。",
    switchAccount: "切换账号",
    switchAccountTerminal: "打开终端切换账号",
    recheck: "重新检测",
    refreshScope: "刷新资源范围",
    copyCommand: "复制命令",
    installGuide: "安装指引",
    installMethod: "安装方式",
    requires: { node: "需要先装好 Node.js", python: "需要先装好 Python 3" },
    commandCopied: "已复制命令",
    scopeTitle: "Agent 能看到哪些资源",
    scopeHint: "没勾选的，Agent 不知道它存在。勾选后立即生效。",
    selectAll: "全选",
    clearAll: "全不选",
    scopeLoading: "正在拉取账号下的资源…",
    scopeEmpty: "账号下没有可选的资源。",
    scopeWaiting: "至少一个运行环境就绪后，才能拉取账号下的资源。",
    scopeAllBound: "没有还没接入的账号。",
    scopeOtherProducts:
      "可选范围只有域名、Workers 与 Pages。D1、R2、KV、WAF 等其他产品没有范围选择，按账号放行：确认变更逐条询问，自动运维除删除外直接执行。",
    linked: (alias: string) => `已关联服务器 ${alias}`,
    addAsServer: "同时加为 SSH 服务器",
    accountTitle: {
      cloudflare: "接入哪个账号",
      vercel: "接入哪个团队",
      oracle: "接入哪个 Profile",
      github: "接入哪个账号",
    } satisfies Record<CliProvider, string>,
    accountAdded: "已添加",
    allAccountsAdded: (login: string) =>
      `这次登录下的账号都已接入。要接入别的账号，先在终端运行 ${login} 换一个登录，再重新检测。`,
    pathLabel: "路径",
    accountLabel: "账号",
    versionLabel: "版本",
    loginHintOci: "使用长效的 ~/.oci/config，不用 1 小时过期的临时 session。",
    saveEnable: "保存并启用",
    saving: "正在保存",
    notReadyHint: "至少一个运行环境就绪后才能启用。",
    enabled: (name: string) => `已接入 ${name}`,
    delete: "移除云平台",
    deleteTitle: (name: string) => `移除 ${name}？`,
    deleteDescription:
      "它会从总 Skill 中移除。不会卸载本机的 CLI，也不会退出 CLI 的登录。",
    removed: (name: string) => `已移除 ${name}`,
    detectFailed: "检测失败，稍后再试。",
    nameHint: "写进总览表，默认是云平台的名称。",
  },

  /** GitHub 归属与仓库范围（P8c）：归属不是登录身份，选择不是凭据权限。 */
  github: {
    owner: "仓库归属",
    ownerIdentity: (owner: string, identity: string) => identity ? `归属 ${owner} · 登录 ${identity}` : `归属 ${owner}`,
    ownerPick: "接入哪个个人账号或组织",
    ownerHint: "每个归属单独提供仓库，使用现有的登录身份。不会自动接入新加入的组织。",
    ownerKind: { user: "个人账号", organization: "组织" },
    ownerMissing: "先选择仓库归属",
    identity: "使用的登录身份",
    loginValid: "登录有效",
    identityUnverified: "登录身份尚未核对",
    recheck: "重新核对",
    sameIdentity: "与登录身份相同",
    manualPreserved: "保留当前手动范围，刷新或打开编辑不会自动扩大",
    host: "GitHub 服务",
    mode: "提供范围",
    modeLabel: { auto: "自动跟随", manual: "手动选择" },
    autoHint: "提供此归属当前及未来有权访问的仓库，包括私有仓库；取消勾选的仓库会排除。",
    manualHint: "只提供已勾选的仓库，新出现的仓库不会自动加入。",
    scopeTitle: "仓库范围",
    manageScope: "管理范围",
    saveScope: "保存范围",
    scopeSaved: "仓库范围已更新",
    scopeFoot: "勾选表示提供给 Agent，不会降低 gh 的实际权限。",
    search: "搜索仓库",
    searchPlaceholder: "按仓库名称搜索",
    clearSearch: "清除搜索",
    repoLabel: (name: string) => `提供 ${name} 给 Agent`,
    provided: "已提供",
    excluded: "已排除",
    notProvided: "未提供",
    willAdd: "本次将新增",
    autoSummary: (count: number) => `自动跟随 · 排除 ${count} 个`,
    manualSummary: (count: number) => `手动选择 · 已选 ${count} 个`,
    expansion: (count: number) => `转为自动跟随后，本次将新增 ${count} 个仓库，未来有权访问的仓库（含私有）也会自动加入。`,
    ownerAllAdded: "当前可选的个人账号和组织都已接入。",
    ownerLoading: "正在核对个人账号和组织…",
    reposLoading: "正在核对仓库范围…",
    refresh: "刷新仓库",
    table: "已提供的 GitHub 仓库",
    columns: { name: "仓库名称", branch: "默认分支", visibility: "可见性", deployment: "部署目标" },
    noMatch: "没有匹配的仓库。",
    noneAvailable: "此归属没有可提供的仓库。",
    noneProvided: "还没有提供任何仓库，可在「管理范围」里选择。",
    status: {
      complete: "仓库范围已核对",
      partial: "仓库没有完整核对，保留上次范围；现在只能收窄，不能新增。",
      offline: "暂时无法连接 GitHub，保留上次范围；重新核对前不能新增。",
      denied: "当前登录身份无法完整访问此归属，保留上次范围；重新核对前不能新增。",
    },
    migrationPending: "旧的手选范围已保留。需要完整核对仓库归属后才能自动跟随。",
    legacyOwnerMismatch: "旧选择包含不属于此归属的仓库，不能合并到这里。请先完整核对各仓库归属。",
    expansionBlocked: "仓库没有完整核对，暂时不能扩大范围。可以取消已有选择或切为手动保留已知范围。",
    loadFailed: "仓库范围未能刷新，已有选择和草稿已保留。请重试。",
    visibility: { public: "公开", private: "私有", internal: "内部" },
    evidence: (text: string) => `关联依据：${text}`,
    evidenceSource: { "vercel-binding": "Vercel 项目绑定", "cloudflare-pages": "Cloudflare Pages 代码来源", "server-git-remote": "服务器工作目录的 git remote" } as Record<string, string>,
    relationNote: "部署关系只提供背景，不会改变 Agent 选择或执行模式。",
    reloading: "重新核对中…",
  },

  /** 非 GitHub 云平台（Cloudflare / Vercel / Oracle Cloud）的动态范围（2026-11-21，对齐 GitHub） */
  cloudScope: {
    scopeTitle: "资源范围",
    manageScope: "管理范围",
    saveScope: "保存范围",
    scopeSaved: "资源范围已更新",
    scopeFoot: "勾选表示提供给 Agent；自动跟随时其他产品与新资源也会放行。",
    mode: "提供范围",
    modeLabel: { auto: "自动跟随", manual: "手动选择" },
    autoHint: "提供此账号当前及未来全部资源（含其他云产品）；取消勾选的已知资源会排除。",
    manualHint: "只提供已勾选的已知资源，新创建的资源不会自动加入。",
    manualPreserved: "保留当前手动范围，刷新或打开编辑不会自动扩大",
    expansion: (count: number) =>
      count > 0
        ? `转为自动跟随后，除本次新增的 ${count} 项已知资源外，未来创建的资源及其他云产品也会自动放行。`
        : "转为自动跟随后，此账号当前及未来创建的全部资源及其他云产品都会自动放行。",
    autoSummary: (excluded: number) =>
      excluded > 0 ? `自动跟随 · 排除 ${excluded} 项` : "自动跟随 · 全部资源",
    manualSummary: (selected: number) => `手动选择 · 已选 ${selected} 项`,
    search: "搜索已知资源",
    searchPlaceholder: "按名称搜索",
    clearSearch: "清除搜索",
    refresh: "刷新列表",
    loading: "正在拉取已知资源…",
    itemLabel: (name: string) => `提供 ${name} 给 Agent`,
    excluded: "已排除",
    notProvided: "未提供",
    willAdd: "本次将新增",
    snapshotFailedCreateAuto:
      "资源列表未能读取，但自动跟随不受影响，可直接保存并启用；稍后可在详情页刷新。",
    snapshotFailedCreateManual:
      "资源列表未能读取，可先切回自动跟随直接保存，或稍后重试刷新。",
    snapshotFailedDetail:
      "上次拉取已知资源失败，已保留上次快照；自动跟随时 Agent 仍可操作此账号下的全部资源。",
    snapshotPartial: "资源列表没有完整读取，已保留上次快照。",
    listTitle: "已知资源",
    table: "已知的云平台资源",
    columns: { name: "名称", kind: "类型", link: "关联" },
    noMatch: "没有匹配的资源。",
    noneAvailableAuto:
      "当前没有可列出的已知资源；自动跟随模式下，Agent 仍可操作此账号下的全部资源（含其他云产品）。",
    noneAvailableManual: "当前账号下没有可选的已知资源。",
    noneProvidedAuto:
      "当前没有可列出的已知资源；自动跟随模式下，Agent 仍可操作此账号下的全部资源（含其他云产品）。",
    noneProvidedManual: "还没有提供任何资源，可在「管理范围」里选择。",
    relationNote:
      "已知资源列表用于查看、排除与自动关联服务器；自动跟随模式下不限制其他云产品或新建资源。",
  },

  /** 添加资源（PRD 6.5） */
  create: {
    title: "添加资源",
    titleProject: "添加项目",
    titleSsh: "添加 SSH 服务器",
    titleCli: (name: string) => `添加 ${name}`,
    back: "返回选择类型",
    directGroup: "直连服务器",
    cliGroup: "云平台 CLI",
    groups: { projects: "项目", servers: "服务器", clouds: "云平台", codeHosts: "代码托管" },
    projectPick: "项目",
    projectPickBlurb: "把代码、部署目标、域名与服务器连起来",
    projectPickStatus: "可选工作区",
    sshPick: "填地址和密码，自动换成免密密钥",
    importPick: "从 ~/.ssh/config 导入",
    importPickBlurb: "把已有的主机接进来",
    importFound: (n: number) => `发现 ${n} 台`,
    importNone: "没有可导入的主机",
    pickBlurb: {
      cloudflare: "域名和 Worker",
      vercel: "前端和 Serverless 项目",
      oracle: "云主机和防火墙",
      github: "仓库，以及它们部署到哪里",
    } satisfies Record<CliProvider, string>,
    cliChecking: "正在检查…",
    cliReady: (binary: string) => `已登录 · ${binary}`,
    cliNotInstalled: (binary: string) => `未安装 ${binary}`,
    cliNotLoggedIn: "未登录",
    cliExpired: "登录已过期",
    ssh: "SSH 服务器",
    sshBlurb: "VPS 或云主机。填地址和认证方式，一步连接并启用",
    addedCount: (n: number) => `已接入 ${n} 个账号`,
    aliasLabel: "SSH 别名",
    aliasHint: "终端连接时使用。改名称或地址不会改变它，需要时再自定义。",
    aliasChangedHint: "修改别名后，已有命令和脚本也要相应调整。",
    defaultName: (n: number) => `服务器 ${n}`,
    nameFallback: (name: string) => `留空将使用“${name}”`,
    advancedHint: "SSH 别名、跳板机、在哪些运行环境里可用",
    footHint: "添加后先是确认变更，并同步给全部 Agent",
    connectEnable: "连接并启用",
    working: "正在添加…",
    saveOnly: "仅保存（暂不启用）",
    passwordHint: "只用这一次。连接后换成免密密钥，密码不会保存。",
    keyHint: "WSL 里的 Agent 也要用它时，添加后可以一键复制过去。",
    /** 添加成功的提示条。名称以英文或数字结尾时后面留一个空格 */
    added: (name: string, dirs: number) =>
      dirs > 0 ? `${spaced(name)}已添加，并同步给 ${dirs} 个目录` : `${spaced(name)}已添加`,
    addedNoSshConfig: (name: string) => `${spaced(name)}已添加。加入 SSH 配置后才会同步给 Agent`,
    keepPassword: (alias: string) =>
      `${alias} 没能改用密钥登录，已保留密码。Agent 无法输入密码，这台服务器暂时不能同步。`,
  },

  /** 首次启动（PRD 6.9、P11b） */
  onboarding: {
    title: "添加第一项资源或项目",
    lead: "添加之后，就可以直接对 Agent 说：",
    example: "看看服务器的磁盘还剩多少，或检查这个项目的线上部署状态",
    addResource: "添加资源",
    addSsh: "添加服务器",
    importSsh: (n: number) => `从 ~/.ssh/config 导入 · ${n} 台`,
    /** 最多写出 3 个名字，其余合成「等 N 个 Agent」，免得一行折成三行 */
    detected: (names: string[]) =>
      names.length > 3
        ? `检测到 ${names.slice(0, 3).join("、")} 等 ${names.length} 个 Agent，资源启用后会自动同步给它们`
        : `检测到 ${names.join("、")}，资源启用后会自动同步给它们`,
    noAgents: "没有检测到 Agent，可以在 Agent 页添加自定义目录",
  },

  /** 右侧检视面板（PRD 6.4） */
  detail: {
    notesPending: (n: number) => `${n} 条 Agent 笔记等你确认`,
    back: "资源",
    test: "测试连接",
    probe: "重新探测",
    refreshProbe: "立即探测",
    cancelProbe: "取消探测",
    preview: "预览 Skill",
    revealCompiled: "在文件夹中显示编译目录",
    copyAlias: "复制 SSH 别名",
    aliasCopied: (alias: string) => `已复制 ${alias}`,
    aliasCopyFailed: "复制未完成，请选中别名后手动复制。",
    delete: "删除服务器",
    probedAt: (rel: string) => `${rel}探测`,
    staleAt: (rel: string) => `已过期，${rel}探测`,
    probeFailed: "上次探测失败",
    neverProbed: "从未探测",
    cores: (n: number) => `${n}C`,
    memory: (gb: number) => `${gb}G`,
    savedCompiled: "已保存",
    compileBlocked: (n: number) =>
      `编译受阻：这项资源有 ${n} 个错误，总 Skill 没有发布`,
    compileBlockedOther: (targets: string) =>
      `编译受阻：${targets}的总 Skill 里有其他资源出错，没有发布`,
    compileWarnings: (n: number) => `有警告：${n} 条`,
    showLint: "在预览中查看",
    saveFailed: "保存失败",
    saved: "已保存",
    editProfile: "编辑资料",
    saveProfile: "保存修改",
    profileHint: "只更新资料，不改变连接和权限",
    summaryEmpty: "还没有填写用途",
    notesEmpty: "还没有笔记",
    editor: {
      basic: "基本信息",
      otherInfoHint: "标签、云厂商与地域",
      rulesNotes: "红线与笔记",
      inventoryHint: "这里只修改资料，不会创建、停止或删除远端服务。探测到的名称、镜像和端口不在这里改。",
      inventorySummary: (services: number, paths: number) => `${services} 个服务记录 · ${paths} 个目录`,
      close: "关闭编辑",
      leave: "修改尚未保存，是否放弃？",
      failed: "修改未保存，输入仍保留在这里，请重试。",
      saving: "正在保存…",
      connectionHint: "连接改动后需要重新验证",
    },
    rename: {
      label: (name: string) => `重命名 ${name}`,
      input: "资源名称",
      hint: "点击重命名",
      empty: "名称不能为空。填好后按回车，或按 Esc 取消。",
      failed: "名称未保存。按回车重试，或按 Esc 取消。",
      saved: "名称已更新",
    },
    groups: {
      permission: "Agent 权限",
      connection: "连接",
      account: "账号",
      repos: "仓库",
      envs: "运行环境",
      knowledge: "Agent 需要知道的",
      probed: "服务与目录",
      guardrails: "红线",
      activity: "最近动态",
      services: "服务",
      paths: "关键目录",
      other: "其他信息",
      projects: "所属项目",
      notes: "Agent 笔记",
      operations: "操作记录",
      advanced: "高级",
    },
    rows: {
      mode: "执行模式",
      agents: "给哪些 Agent",
      agentsSynced: (n: number) => (n ? `${n} 个目录已同步` : "还没有同步给任何 Agent"),
      selectedNotSynced: "已选择，尚未同步",
      sharedUnavailable: "共用目录无法单独提供这项资源",
      sharedUnavailableHint: (names: string) => `${names} 共用同一目录；只有明确选择的交集会写入，其他选择没有改变。`,
      sshHost: "SSH Host",
      address: "地址",
      auth: "登录方式",
      jump: "跳板机",
      definedIn: "写入的运行环境",
      name: "名称",
      nameHint: "列表和 Skill 里显示的名字",
      account: "当前账号",
      scope: "开放范围",
      scopeHint: "Agent 只会看到这些域名和项目",
      scopeAll: "全部",
      scopeEdit: "选择开放范围",
      reposHint: "Agent 只会看到这些仓库",
      repoBranch: "默认分支",
      visibility: { public: "公开", private: "私有", internal: "内部" },
      reposEmpty: "还没有开放任何仓库",
      notes: "笔记",
      notesHint: "这里的修改仅保存在本机。要更新 Agent 使用的经验，请编辑共享记忆。",
    },
    authMethod: { password: "密码", key: "私钥", agent: "ssh-agent" },
    /** 折叠行（PRD 6.4）：默认收起，副行写摘要 */
    more: "更多信息",
    moreEmpty: "标签、云厂商、地域、笔记",
    hasNotes: "有笔记",
    probedRow: "探测结果",
    probedSummary: (services: number, critical: number, paths: number, ports: number) =>
      [
        services ? `${services} 个服务${critical ? `（${critical} 个关键）` : ""}` : "还没有服务",
        paths ? `${paths} 个关键目录` : null,
        ports ? `${ports} 个监听端口` : null,
      ]
        .filter(Boolean)
        .join(" · "),
    edit: "编辑",
    editConnection: "编辑连接",
    editConnectionHint: "保存后 Agent 就按新的信息连接。改了地址、端口、用户或登录方式，需要重新测试连接。",
    saveConnection: "保存连接",
    /** 导入的服务器：连接信息在用户自己的 ssh config 里，这里只能选让 Agent 知道哪些 */
    editExport: "让 Agent 知道哪些信息",
    editExportHint: "连接由你自己的 SSH 配置维护，这里只选择写给 Agent 的内容，不改动连接。",
    saveExport: "保存",
    honest: "这里的红线写给 Agent 看。本机执行入口按资源模式检查。Claude Code 护栏会检查可识别的直连命令。",
    addRule: "添加",
    viewAll: "查看全部",
    activityEmpty: "还没有动态",
    recheck: "重新检测",
    saveBar: {
      unsaved: "未保存的修改",
      discard: "放弃",
      save: "保存",
      saving: "正在保存",
    },
    leave: {
      title: "放弃未保存的修改？",
      description: "离开后，还没保存的修改会丢失。",
      discard: "放弃修改",
      keep: "继续编辑",
    },
  },

  /** 检视面板控制头的档位和授权（PRD 6.4） */
  agentSection: {
    distribute: "授权",
    mode: "档位",
    noTargets: "还没有启用的 Agent",
    goAgents: "前往 Agent 页",
    agentKeyWarning:
      "Claude Code 在 Windows 上使用 Git Bash 的 ssh，读不到 Windows ssh-agent 服务里的密钥。请在 ssh config 中用 IdentityFile 指向它能直接读取的密钥，或者在 Git Bash 中加载 agent。",
    distributed: (alias: string, agent: string) =>
      `已把 ${alias} 分发给 ${agent}`,
    undistributed: (alias: string, agent: string) =>
      `${alias} 已停止分发给 ${agent}`,
    effectHint:
      "Claude Code 会自动加载变化；如果这次在会话运行中新建了 ~/.claude/skills，请在会话中执行 /reload-skills，已调用过的 Skill 要开新会话。Codex 没有生效时请重启。",
    modeChanged: (alias: string, mode: string) =>
      `${alias} 已切换为「${mode}」`,
  },
  deliveryFeedback: {
    partial: (name: string, n: number) => n ? `${name} 的选择已保存，${n} 个目录已同步，其余尚未完成` : `${name} 的选择已保存，但还没有同步成功`,
    withdrawPartial: (name: string) => `${name} 的选择已关闭，部分目录尚未完成撤回`,
    shared: (names: string[], name: string, on: boolean) => `${names.join(" 与 ")} 共用同一目录，${name}${on ? "已一起提供" : "已一起撤回"}`,
    sharedHint: (names: string[]) => `${names.join("、")} 共用同一目录；只修改当前选择，副本只提供共同选择的资源`,
    mismatchWith: (names: string[]) => `与 ${names.join("、")} 共用同一目录，资源选择不一致`,
    envReason: (env: string, reason: string) => `${env}：${reason}`,
    addedPartial: (name: string, n: number) => `${name} 已添加，${n ? `${n} 个目录已同步，其余尚未完成` : "但还没有同步成功"}`,
    joinedPartial: (name: string, n: number) => `已加入 SSH 配置，${name}${n ? `有 ${n} 个目录已同步，其余尚未完成` : "尚未同步成功"}`,
    targetProblem: (target: string, env: string, reason: string) => `${target}（${env}）：${reason}`,
    none: "没有已启用的同步目标，请到 Agent 页启用一个目录。",
    reasons: {
      conflict: "目录里已有同名 Skill，请到 Agent 页备份并接管",
      broken: "目录暂时无法写入，请检查目录及访问权限",
      pending: "尚未完成同步，请稍后检查 Agent 页",
      missing: "尚未写入 Skill，请检查 Agent 页",
      modified: "副本里的改动还未处理，请检查 Agent 页",
      outdated: "还没有更新到最新内容，请检查 Agent 页",
      "path-invalid": "目录位置不可用，请检查是否与数据或 SSH 目录重叠",
      "path-loop": "目录链接形成循环，请修正链接后重新检测",
      "path-unavailable": "目录链接目标不存在或无法访问，请检查链接与权限",
      "path-unsupported": "这个跨环境目录位置暂不支持，请改用该环境自己的目录",
      "sync-failed": "写入失败，请检查目录权限后重新检测",
      "withdraw-failed": "尚未完成撤回，请检查目录权限后重新检测",
      "shared-selection-mismatch": "共用目录不能单独提供这项资源；需由你分别选择共用的目标，其他选择未改变",
      "shared-windows": "与 Windows 共用目录，未单独提供",
      "shared-agent": "目录仍由共用的其他 Agent 使用",
      "shared-directory": "与其他 Agent 共用同一目录",
      "compile-blocked": "内容检查未通过，请打开 Skill 预览查看原因",
      "not-included": "资源尚未提供给这个环境，请检查详情中的问题",
    } as Record<string, string>,
  },
  modeConfirm: {
    title: (name: string) => `为 ${name} 启用自动运维？`,
    description:
      "删除数据、关键服务、内容不可见的脚本、重启或关闭主机、修改防火墙、修改 SSH 配置或停止 sshd 仍会先问；其余变更不再逐次询问。红线和目标不明仍拒绝。",
    confirm: "启用自动运维",
  },

  /** 详情笔记分段（F-308） */
  notes: {
    pendingTitle: "待处理的 Agent 笔记",
    mergeAll: "全部并入",
    mergeAllSkipped: (n: number) => `另有 ${n} 条需要编辑后才能并入`,
    merge: "并入",
    editMerge: "编辑后并入",
    dismiss: "忽略",
    editLabel: "编辑笔记",
    confirmEdit: "并入",
    cancelEdit: "取消",
    flag: { secret: "疑似包含密钥", injection: "疑似注入" } satisfies Record<
      AgentNoteFlag,
      string
    >,
    secretHint: "命中密钥扫描，编辑删掉密钥后才能并入。",
    injectionHint: "里面像是写给 Agent 的指令，确认内容可信再并入。",
    dirtyHint: "详情有未保存的修改，先保存或放弃，再处理笔记。",
    field: "笔记",
    fieldHint: "并入后 Agent 下次就能读到。不要写密码、IP 和临时状态。",
    merged: (n: number) => `已并入 ${n} 条笔记`,
    dismissed: (n: number) => `已忽略 ${n} 条笔记`,
    none: "没有待处理的 Agent 笔记。Agent 摸清的部署方式和踩过的坑会出现在这里，你确认后才并入。",
  },

  /** 详情操作记录分段（F-307） */
  operations: {
    viewAll: "在活动中查看全部",
    onlyGuarded: "只记录经过护栏的命令（Claude Code）",
    empty: "还没有记录。只记录经过护栏的命令",
    expand: "展开命令",
    session: (id: string) => `会话 ${id}`,
    /** 展开后的最后一行：完整时间 · 运行环境 · 会话 */
    meta: (at: string, env: string, session: string) => `${at} · ${env} · 会话 ${session}`,
    listLabel: "最近的操作记录",
  },

  /** 详情连接分段、新建表单的连接字段（PRD 6.4、6.5） */
  connection: {
    edit: "编辑",
    doneEdit: "收起编辑",
    managedSummary: (target: string, auth: string) => `${target} · ${auth}`,
    writtenTo: (envs: string) => `写入 ${envs}`,
    importedNote: "连接信息由你的 ssh config 维护",
    importedFrom: (envs: string) => `来源环境：${envs}`,
    lockedField: "只读，不可编辑",
    resolvedNone:
      "还没有解析结果。下次探测时，CloudLink 会用 ssh -G 读取这个别名的生效配置。",
    resolvedAt: (rel: string) => `解析于${rel}`,
    advanced: "高级",
    advancedSummary: (alias: string) =>
      `别名 ${alias || "（未填写）"} · 跳板机 · 运行环境`,
    exportTitle: "让 Agent 知道哪些连接信息",
    exportResolved: "告诉 Agent 地址、用户和端口",
    exportResolvedHint: "默认不告诉。Agent 用别名就能连接，一般不需要知道这些。",
    exportListening: "告诉 Agent 监听端口",
    exportListeningHint: "默认不告诉。打开后，Agent 能看到这台服务器在监听哪些地址和端口。",
    listening: "监听端口",
    listeningEmpty: "还没有监听端口数据，探测后显示。",
    passwordSaved: "密码已保存在系统凭据库",
    deletePassword: "删除保存的密码",
    passwordDeleted: "已删除保存的密码",
    mismatchTitle: "ssh 生效的配置和录入的不一致",
    mismatch: (fields: string) =>
      `ssh -G 读到的 ${fields} 和这里录入的不同，可能被 ~/.ssh/config 里更靠前的规则覆盖了。到设置的「SSH 配置」确认它已生效，或者调整那条规则。`,
  },

  serverForm: {
    name: "名称",
    host: "地址",
    hostPlaceholder: "IP 或域名",
    port: "端口",
    user: "用户",
    auth: "登录方式",
    key: "私钥",
    keyPick: "选择",
    keyPickLabel: (env: string) => `为 ${env} 选择私钥文件`,
    keyLabel: (env: string) => `${env} 的私钥路径`,
    keyMntWarning: "这把私钥在 /mnt/ 下，权限过宽，ssh 会拒绝使用。",
    copyToWsl: "复制到 WSL",
    agentHint: "使用系统 ssh-agent 中已加载的密钥。",
    agentKeys: (env: string, n: number | null) =>
      n === null ? `${env}：ssh-agent 不可用` : `${env}：检测到 ${n} 把密钥`,
    password: "密码",
    passwordKeep: "已保存，留空则不修改",
    showPassword: "显示密码",
    hidePassword: "隐藏密码",
    passwordAlert:
      "Agent 无法输入密码。测试连接通过后，可以一键改用密钥登录，否则这台服务器不能分发。",
    env: "环境",
    alias: "别名",
    aliasHint:
      "Agent 用 ssh <别名> 连接。只能有字母、数字、点、下划线和连字符。",
    proxyJump: "跳板机",
    proxyJumpHint: "要先经过另一台服务器才能连上时选它。",
    proxyJumpPlaceholder: "选择或输入别名",
    envs: "在哪些运行环境里可用",
    envsHint: "Agent 在勾选的运行环境里才能用别名连上这台服务器。",
    cancel: "取消",
    undo: "撤销",
    save: "保存",
    saveAndProbe: "保存并探测",
    saving: "正在保存",
    unverifiedTitle: "连接还没有通过验证",
    unverifiedDescription:
      "连接未验证，保存后不能分发。服务器暂时关机时可以先保存，之后再测试连接。",
    unverifiedConfirm: "仍然保存",
    created: (alias: string) => `已保存 ${alias}`,
  },

  test: {
    button: "测试连接",
    cancel: "取消",
    undo: "撤销",
    running: "正在连接…",
    ok: (ms: string, os?: string) =>
      os ? `已连接 · ${ms} · ${os}` : `已连接 · ${ms}`,
    cancelled: "已取消测试",
    stale: "连接参数已修改，请重新测试",
    convertKey: "改用密钥登录",
  },

  hostKey: {
    title: "首次连接，请核对主机指纹",
    description: (alias: string) =>
      `CloudLink 还不认识 ${alias} 的主机密钥。请到服务器控制台或用其他可信方式核对下面的指纹，一致后再信任。`,
    trust: "指纹一致，继续",
    changedTitle: (alias: string) => `${alias} 的主机密钥与已知记录不符`,
    changedDescription:
      "可能是重装了系统，也可能是中间人攻击。CloudLink 已阻断这次连接。核实之后，手动更新 known_hosts。",
    /** 在服务器上自己核对的命令 */
    verifyHint: "在服务器控制台运行下面的命令，输出里应该有同一串指纹：",
    verifyCommand: "ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub",
    changedFix: (alias: string) => `确认服务器重装过之后，在终端运行 ssh-keygen -R ${alias} 删除旧记录，再测试连接。`,
  },

  /** 添加服务器时的连接过程（PRD 6.5）：逐步显示，问题就地修复 */
  connect: {
    title: (alias: string) => `连接 ${alias}`,
    target: (user: string, host: string, port: number) =>
      port === 22 ? `${user}@${host}` : `${user}@${host}:${port}`,
    steps: {
      key: "检查私钥",
      reach: "连接服务器",
      hostKey: "核对主机指纹",
      login: (method: string) => `登录（${method}）`,
      include: "让 Agent 能用别名连接",
      convert: "安装免密密钥",
      sync: "同步给 Agent",
    },
    detail: {
      checking: "正在检查…",
      connecting: "正在连接…",
      reached: (ms: string) => `已连通 · ${ms}`,
      hostKeyWaiting: "等待你核对",
      hostKeyKnown: "已在 known_hosts 中",
      hostKeyTrusted: "已信任，写入 known_hosts",
      hostKeyAdopted: (name: string) => `沿用 known_hosts 中 ${name} 的记录`,
      hostKeyTrusting: "已信任，正在登录…",
      loggingIn: "正在登录…",
      loggedIn: (os?: string) => (os ? `已登录 · ${os}` : "已登录"),
      includeWaiting: "等你决定",
      includeAdding: "正在加入…",
      includeAdded: "已加入",
      includeDeclined: "暂不加入",
      saving: "正在保存…",
      converting: "正在生成并安装密钥…",
      syncing: (dirs: number) => (dirs ? `同步给 ${dirs} 个目录，后台探测服务` : "后台探测服务"),
      skipped: "未执行",
    },
    /** 读屏用的步骤状态 */
    state: {
      pending: "未开始",
      running: "进行中",
      done: "已完成",
      attention: "等待确认",
      failed: "失败",
      skipped: "未执行",
    },
    newKey: (host: string) => `第一次连接 ${host}，请核对服务器出示的指纹：`,
    cancelled: "已取消连接",
    back: "返回修改",
    retry: "重新连接",
    copyFingerprint: "复制指纹",
    copyToSsh: "复制到 ~/.ssh",
    copyToWsl: "复制到 WSL",
  },

  diagnostic: {
    title: "连接诊断",
    copy: "复制安全摘要",
    copied: "安全摘要已复制",
    stageLabel: "失败阶段",
    clientLabel: "SSH 客户端",
    exitLabel: "退出码",
    stage: { "key-check": "检查私钥", connection: "建立连接", "host-key": "核对服务器身份", authentication: "登录认证", command: "验证连接" } satisfies Record<DiagnosticStage, string>,
    client: { "windows-openssh": "Windows OpenSSH", "git-openssh": "Git for Windows OpenSSH", "wsl-openssh": "WSL OpenSSH", unknown: "未识别的 SSH 客户端" } satisfies Record<SshClientKind, string>,
    summary: {
      "check-login-and-auth": "核对登录用户、密码或所选私钥；认证拒绝不一定是软件问题。",
      "key-permissions": "私钥权限过宽；可以复制受保护的同一把密钥，原文件的权限不会改变。",
      "key-missing": "私钥路径没有可用文件，请重新选择。",
      "key-format": "所选文件不是可用的 OpenSSH 私钥。",
      "host-identity-changed": "服务器身份与已信任的记录不一致，已阻止继续连接。",
      "verify-host-identity": "通过云控制台、VNC、串口或已可信的渠道核对服务器指纹。",
      "network-timeout": "没有在连接时限内收到响应，请检查网络和安全组。",
      "connection-refused": "远端 SSH 端口拒绝连接，请检查 SSH 服务。",
      "resolve-failed": "没有解析到可用的主机地址。",
      "interaction-required": "当前连接需要交互，请先在对应环境加载 ssh-agent。",
      "output-limited": "客户端输出超过安全上限，未保留原始输出。",
      "unknown-result": "客户端结果无法归类；核对连接字段和服务状态，安全摘要不包含原始错误输出。",
    } satisfies Record<DiagnosticSummaryId, string>,
    privacy: "这里只显示阶段、客户端和安全结论，不包含地址、登录用户、密码、私钥或原始输出。",
    originalKeyRisk: "复制的是同一把密钥，不会生成新密钥，也不会修改或移动原文件。原文件仍可能被其他用户读取，请自行安全处理；D 盘等自选位置权限正确时可以直接使用。",
  },

  /** 私钥预检（F-108）：显示在私钥路径下面 */
  keyCheck: {
    ok: (type: string, fp: string) => `${type} · ${fp}`,
    okPlain: "可以使用",
    missing: "找不到这个文件",
    permissionsWindows: "其他用户也能读取这把私钥，ssh 会拒绝使用。",
    permissionsWsl: "这把私钥权限过宽，ssh 会拒绝使用。",
    passphrase:
      "这把私钥设有密码短语，Agent 无法输入。先运行 ssh-add 把它加入 ssh-agent，再把认证方式改为 ssh-agent。",
    putty: "PuTTY 格式（.ppk）。用 PuTTYgen 导出为 OpenSSH 格式后再选择。",
    publicKey: "这是公钥。请选择同名但不带 .pub 的私钥文件。",
    invalid: "无法识别这个文件，请选择 OpenSSH 格式的私钥。",
    fix: "复制到 ~/.ssh",
  },

  /** 加入 SSH 配置（F-107 AC1）。Include 那一行只出现在「了解详情」里（PRD 6.13） */
  include: {
    title: "让 Agent 能用别名连接",
    ask: {
      lead: "要让 Agent 用",
      command: (alias: string) => `ssh ${alias}`,
      tail: "连上，需要在你的 SSH 配置开头加一行。只问这一次。",
    },
    /** 连接编辑对话框里没有具体别名时的一句 */
    description: "要让 Agent 用别名连上，需要在你的 SSH 配置开头加一行。只问这一次。",
    more: "了解详情",
    detail: {
      lead: (envs: string) => `在 ${envs} 的 ~/.ssh/config 开头加入`,
      tail: "修改前会先备份，其余内容不动。",
    },
    add: "加入",
    skip: "暂不加入",
    added: (env: string) => `已加入，${env} 里的 Agent 现在可以连接了`,
    skipped: "没有加入 SSH 配置。资源行和设置的「SSH 配置」里可以随时加入。",
    /** 资源行：所有运行环境都没加入（PRD 6.3、6.5） */
    rowProblem: "Agent 还连不上",
    rowFix: "加入 SSH 配置",
    joined: (name: string, dirs: number) =>
      dirs > 0 ? `已加入 SSH 配置，${spaced(name)}已同步给 ${dirs} 个目录` : "已加入 SSH 配置",
  },

  convertKey: {
    running: "正在生成密钥并安装公钥…",
    done: (alias: string) => `${alias} 已改用密钥登录，测试连接通过`,
    deletePassword: "删除保存的密码",
    needSave: "改用密钥登录前会先保存这台服务器。",
  },

  copyKey: {
    title: "把私钥复制到 WSL？",
    description: (source: string, env: string) =>
      `CloudLink 会把 ${source} 复制到 ${env} 的 ~/.ssh/，设置 600 权限，并把这一行改为副本的路径。目标位置已有同名文件时加后缀，不覆盖。`,
    titleWindows: "把私钥复制到 ~/.ssh？",
    descriptionWindows: (source: string) =>
      `CloudLink 会把 ${source} 复制到 Windows 的 ~/.ssh/，副本只有你能读取，并把私钥路径改为副本。复制的是同一把密钥，不生成新密钥，也不改原文件内容、位置或权限；原文件仍有权限风险。重名加后缀，不覆盖。删除这台服务器时可以一并删除副本。`,
    confirm: "复制",
    done: (path: string) => `已复制到 ${path}`,
    noSource: "先填写 Windows 的私钥路径。",
  },

  basic: {
    name: "名称",
    env: "环境",
    summary: "用途",
    summaryHint: "一句话说明它是做什么的。Agent 靠这句话判断一个任务该找哪项资源。",
    chars: (n: number) => `${n} 字符`,
    tags: "标签",
    tagsPlaceholder: "输入后选择或新建",
    provider: "云厂商",
    region: "地域",
    servedHostnames: "承载的站点",
    servedHostnamesHint:
      "这台服务器上跑的网站域名，例如 api.example.com。你说「某个站点打不开」时，Agent 能据此找到这台服务器。",
    servedHostnamesPlaceholder: "输入域名后选择「使用」",
    servedHostnamesEmpty: "输入域名，例如 api.example.com；不要写 IP 地址",
    summaryLine: (parts: string[]) => parts.join(" · "),
    tagCount: (n: number) => `${n} 个标签`,
  },

  paths: {
    hint: "告诉 Agent 配置、数据和日志放在哪里，它就不用每次去翻。",
    label: "用途",
    path: "路径",
    add: "添加路径",
    fromTemplate: "从面板模板添加",
    templateHint: "按默认安装位置填写；装在别处时请改成实际路径。",
    added: "已添加",
    empty: "还没有路径。添加常用目录，或者从 1Panel、宝塔模板里选。",
    labelAria: (n: number) => `第 ${n} 条路径的用途`,
    pathAria: (n: number) => `第 ${n} 条路径`,
    dragAria: (n: number) => `拖动排序：第 ${n} 条路径`,
    removeAria: (n: number) => `删除第 ${n} 条路径`,
  },

  /** 面板模板的名称和各目录的用途（目录本身见 lib/panelTemplates.ts） */
  panelTemplate: { "1panel": "1Panel", bt: "宝塔" } satisfies Record<
    PanelTemplateId,
    string
  >,
  pathTemplates: {
    "1panel-openresty-conf": "OpenResty 站点配置目录",
    "1panel-sites": "网站根目录",
    "1panel-openresty-log": "OpenResty 日志目录",
    "1panel-apps": "应用安装目录",
    "1panel-compose": "Docker Compose 编排目录",
    "1panel-backup": "备份目录",
    "bt-nginx-vhost": "Nginx 站点配置目录",
    "bt-wwwroot": "网站根目录",
    "bt-wwwlogs": "网站日志目录",
    "bt-nginx-conf": "Nginx 主配置目录",
    "bt-mysql-data": "MySQL 数据目录",
    "bt-backup-site": "网站备份目录",
    "bt-backup-db": "数据库备份目录",
  } as Record<string, string>,

  services: {
    hint: "探测到的 Docker 容器和 systemd 服务。角色和「关键」由你标注，重新探测不会覆盖；标为关键的服务，护栏会拦下停止或删除它的命令。",
    columns: {
      name: "名称",
      image: "镜像",
      ports: "端口",
      role: "角色",
      critical: "关键",
      actions: "操作",
    },
    kind: { docker: "Docker", systemd: "systemd" },
    /** 名称下面的一行：类型；手动添加的再标一句（探测到的是常态，不写） */
    meta: (kind: string, manual: boolean) => (manual ? `${kind} · 手动添加` : kind),
    rolePlaceholder: "例如 反向代理",
    missing: "未发现",
    missingTip: "上次探测有，这次没发现。标注保留，不会自动删除。",
    sanitized: "已清洗",
    sanitizedTip:
      "名称里有不允许的字符，已替换，防止往 Agent 上下文里注入指令。",
    add: "手动添加",
    edit: "编辑",
    remove: "删除",
    removeRecord: (name: string, n: number) => `删除${name ? ` ${name} 的` : `第 ${n} 个`}服务记录`,
    rowActions: (name: string) => `${name} 的操作`,
    roleAria: (name: string) => `${name} 的角色`,
    criticalAria: (name: string) => `把 ${name} 标为关键服务`,
    empty:
      "还没有服务。探测会自动采集 Docker 容器和 systemd 服务，也可以手动添加。",
    exportImage: "导出镜像版本",
    exportImageHint: "关闭后，Agent 看不到镜像名和版本。",
  },

  serviceDialog: {
    addTitle: "手动添加服务",
    editTitle: "编辑服务",
    description: "手动添加的服务不会被探测覆盖；探测发现同名服务时会合并。",
    kind: "类型",
    name: "名称",
    image: "镜像",
    imageHint: "例如 nginx:1.27。systemd 服务不用填。",
    ports: "端口映射",
    portsHint: "例如 127.0.0.1:8080->8080, 80->80/udp，多个用逗号分隔。",
    role: "角色",
    critical: "关键服务",
    criticalHint: "停止、重启或删除关键服务属于高危操作。两档都要在 Agent 窗口核实单次许可。",
    submitAdd: "添加服务",
    submitEdit: "保存修改",
  },

  guardrails: {
    advisoryTitle: "红线是写给 Agent 的指令。",
    advisoryDescription:
      "确认变更时，每次变更都要在 Agent 窗口确认。自动运维允许常规变更，高危操作仍需单次许可。无法核实许可时暂停，触及红线或目标不明时拒绝。退出桌面端后，本机执行入口继续检查。",
    custom: "自定义红线",
    customHint: "在任何档位下都会写进详情文件，逐字输出，顺序与这里一致。",
    add: "添加红线",
    empty: "还没有自定义红线。",
    ruleAria: (n: number) => `第 ${n} 条红线`,
    dragAria: (n: number) => `拖动排序：第 ${n} 条红线`,
    removeAria: (n: number) => `删除第 ${n} 条红线`,
    builtin: (n: number) => `内置红线（${n} 条，始终注入，不可删除）`,
    /** PRD 5.5：编译产物中的英文原文 + 界面上的中文说明 */
    builtinRules: [
      {
        text: "Never read or print credential files (.env, *.pem, *.key, id_*, /etc/shadow, ~/.ssh/) and never use docker inspect to view environment variables.",
        note: "不读取、不输出凭据类文件，不用 docker inspect 查看环境变量",
      },
      {
        text: "Never ask for or record passwords, private keys or IP addresses; use the Connect entry in the resource's details file.",
        note: "不询问、不记录密码、私钥或 IP；使用详情文件中指定的执行入口",
      },
      {
        text: 'If a host does not match its details file, report the difference to the user instead of "fixing" the server to match the document.',
        note: "现场情况与文档不一致时，先向用户报告，不要自行「修正」服务器去迎合文档",
      },
      {
        text: "If CloudLink's guard blocks a command, report it to the user; never try to work around the block with scripts, encoding or other tools.",
        note: "命令被护栏拦下时告诉用户，不要设法绕过",
      },
    ],
  },

  /** 预览 Skill（PRD 6.4，F-204，P10c/P10d） */
  preview: {
    title: "预览 Skill",
    draftTitle: "草稿预览",
    draftNote: "保存后发布",
    publishedNote: "当前已发布的内容",
    files: "文件",
    targetLabel: "Agent 与运行环境",
    viewLabel: "预览方式",
    rendered: "渲染",
    source: "源码",
    loading: "正在编译预览",
    failed: "预览编译失败",
    metaRef: (chars: number, lines: number) => `${chars} 字 · ${lines} 行`,
    trimmedHint: "描述内容超过 1024 字上限，已自动精简概括以符合 Agent Skills 规范，完整清单保留在各详情文件中。",
    lint: "检查结果",
    lintNone: "没有发现问题",
    lintSummary: (errors: number, warnings: number) =>
      [errors ? `${errors} 错误` : "", warnings ? `${warnings} 警告` : ""].filter(Boolean).join(" · "),
    lintLocate: (file: string, line: number) => `定位到 ${file} 第 ${line} 行`,
    locateSource: "查看位置",
    fixActions: {
      editProfile: "去编辑资料",
      editConventions: "去编辑约定",
      editRelations: "去编辑关系",
      exportSettings: "导出设置",
      viewResource: "查看资源",
      openDir: "打开目录",
      openLogs: "打开日志",
      retry: "重试",
    },
    lintHelp: {
      secretAsset: "请从资料或笔记中删除凭据内容后再保存发布。",
      secretRelations: "请从资源关系中删除凭据内容后再保存发布。",
      secretConventions: "请从运维约定中删除凭据内容后再保存发布。",
      exportDisabled: "请从资料中删除该字段，或在导出设置里允许向 Agent 提供。",
      injectionNotes: "来源于资源笔记，请编辑清理疑似写给 Agent 的指令文本。",
      injectionProbe: "来源于服务器探测结果（如容器名或系统信息），请到资源详情核实。",
      publishFailed: "检查目录权限或文件占用后重试。",
      missingReference: "属于内部编译异常，可重试或打开日志目录查看详情。",
    },
    copyFile: "复制当前文件",
    fileCopied: (file: string) => `已复制 ${file}`,
    frontmatterSummary: (chars: number) => `YAML 元信息 · ${chars} 字符`,
    frontmatterToggle: "展开或收起 YAML 元信息",
    referencesGroup: "references",
    compiledDir: "编译目录",
    copyPath: "复制路径",
    pathCopied: "已复制编译目录",
    notIncluded: (alias: string, target: string, reason: string) =>
      `${alias} 目前未列入 ${target}的总 Skill：${reason}。下面按已列入计算。`,
    noTargets: "还没有启用的 Agent，下面按 Claude Code（Windows）计算。",
    emptyTitle: "没有可预览的内容",
    emptyDescription:
      "还没有分发给这个 Agent 的资源。在资源列表的资源行上点亮它之后，这里显示编译出的总 Skill。",
  },

  /** 探测 Sheet（PRD 6.4 探测流程） */
  probeSheet: {
    title: "探测",
    description: "以只读方式采集系统信息、服务和监听端口，不会改动服务器。",
    /** 标题里状态词在前，别名单独用等宽字体 */
    stateTitle: {
      idle: "探测",
      running: "正在探测",
      ok: "探测完成",
      failed: "探测失败",
      cancelled: "已取消探测",
    },
    lastProbed: (rel: string, state: string) =>
      `上次探测于${rel}，结果：${state}。`,
    cancelled: "已取消探测",
    cancel: "取消探测",
    retry: "重新探测",
    duration: (d: string) => `用时 ${d}`,
    applied: (n: number) => `已更新 ${n} 处`,
    noChanges: "未发现变化，已更新探测时间",
    held: (n: number) => `待确认 ${n} 处：疑似指令注入，没有自动合并`,
    confirmed: (n: number) => `已合并 ${n} 处待确认项`,
    undone: "已撤销本次更新",
    kind: {
      added: "新增",
      changed: "变化",
      missing: "未发现",
    } satisfies Record<ProbeChangeKind, string>,
    field: {
      service: "服务",
      os: "系统",
      kernel: "内核",
      listeningPorts: "监听端口",
      facts: "系统信息",
    } satisfies Record<ProbeChange["field"], string>,
    missingNote: "保留标注，标记为「未发现」",
    compare: (label: string) => `前后对比：${label}`,
    selectHeld: (label: string) => `合并这项：${label}`,
    viewScript: "查看探测脚本",
    undo: "撤销本次更新",
    mergeSelected: (n: number) => (n ? `合并所选 ${n} 项` : "合并所选"),
    commands: "在终端执行",
    testNow: "测试连接",
    partialTitle: "部分信息没有采集到",
    idle: (alias: string) =>
      `还没有探测过 ${alias}。探测会以只读方式采集系统信息、服务和监听端口。`,
    start: "开始探测",
    scriptTitle: "探测脚本",
    scriptDescription:
      "通过 ssh <别名> 'sh -s' 执行。只读，不使用 sudo，不采集环境变量、文件内容和密钥。",
  },

  probeToast: {
    view: "查看",
    undo: "撤销",
    updated: (alias: string, n: number) => `探测了 ${alias}，更新了 ${n} 处`,
    updatedHeld: (alias: string, n: number, held: number) =>
      `探测了 ${alias}，更新了 ${n} 处，${held} 处待确认`,
    heldOnly: (alias: string, held: number) =>
      `探测了 ${alias}，${held} 处待确认`,
    noChanges: (alias: string) => `探测了 ${alias}，未发现变化`,
    failed: (alias: string) => `探测 ${alias} 失败`,
    startedAll: (n: number) => `已开始探测 ${n} 台服务器`,
    nothingToProbe: "没有可以探测的服务器",
    undone: (alias: string) => `已撤销 ${alias} 的本次探测更新`,
  },

  importDialog: {
    title: "从 ssh config 导入主机",
    scanned: "已扫描：",
    columns: {
      alias: "别名",
      hostname: "HostName",
      user: "User",
      port: "Port",
      envs: "来源环境",
      status: "状态",
    },
    selectAll: "全选",
    selectRow: (alias: string) => `选择 ${alias}`,
    statusNew: "新",
    statusImported: "已导入",
    skipped: (n: number, patterns: string) =>
      `已跳过 ${n} 个通配 Host（${patterns}）`,
    skippedCodeHosts: (hosts: string) => `已跳过 ${hosts}（代码托管，不是服务器）`,
    probeAfter: "导入后测试连接并探测",
    submit: (n: number) => (n ? `导入 ${n} 台` : "导入"),
    loading: "正在扫描 ssh config",
    loadFailed: "没能读取 ssh config",
    emptyTitle: "ssh config 里没有可以导入的主机",
    emptyDescription:
      "CloudLink 自己写的 Host 不会出现在这里。在 ~/.ssh/config 中添加 Host 后重新打开，或者新建服务器。",
    done: (n: number) => `已导入 ${n} 台服务器`,
  },

  deleteDialog: {
    title: (alias: string) => `删除服务器 ${alias}？`,
    description: "它会从总 Skill 中移除，已分发的副本随之更新。",
    managed:
      "同时删除托管 ssh 配置中的条目和凭据库中的密码。CloudLink 只删除自己创建的内容。",
    imported: "连接信息在你自己的 ssh config 里，CloudLink 不会改动它。",
    removeKey: "一并删除 CloudLink 生成或复制的密钥",
    removeKeyHint: (paths: string) => `将删除：${paths}`,
    submit: "删除服务器",
    deleted: (alias: string) => `已删除 ${alias}`,
  },

  /** 对话框防误关（PRD 6.10） */
  discardDialog: {
    title: "放弃这些更改？",
    description: "还没提交的内容会丢失。",
    discard: "放弃更改",
    keep: "继续编辑",
  },

  /** 可排序列表的屏幕阅读器播报（路径、红线、运维约定） */
  sortable: {
    instructions:
      "按空格拿起。拿起后用上下方向键移动，再按空格放下，按 Esc 取消。",
    pickup: (n: number, total: number) => `已拿起第 ${n} 项，共 ${total} 项。`,
    over: (n: number) => `移动到第 ${n} 项。`,
    drop: (n: number) => `已放到第 ${n} 项。`,
    cancel: "已取消移动。",
  },

  validation: {
    "name-required": "请填写名称",
    "host-required": "请填写地址",
    "host-format": "地址要写成 IP 或域名，不要带协议和路径",
    "port-format": "端口是 1 到 65535 之间的整数",
    "user-required": "请填写用户",
    "alias-required": "请填写别名",
    "alias-format": "别名只能有字母、数字、点、下划线和连字符",
    "alias-taken": "这个别名已被其他服务器使用",
    "alias-conflict": "所选运行环境的 ssh config 里已有同名 Host",
    "key-required": "至少为一个运行环境选择私钥",
    "password-required": "请填写密码",
    "envs-required": "至少选择一个运行环境",
    "rule-empty": "红线内容不能为空",
    "convention-empty": "约定内容不能为空",
    "relation-empty": "关系内容不能为空",
    "path-label-required": "请填写用途",
    "path-required": "请填写路径",
    "service-name-required": "请填写服务名称",
    "service-duplicate": "已经有同类型、同名称的服务",
    "ports-format": "格式不对，例如 127.0.0.1:8080->8080, 80->80/udp",
    "hostname-format": "站点要写成域名，例如 api.example.com 或 *.example.com",
    "hostname-ip": "这里填域名，不要写 IP 地址（IP 默认不导出）",
    "dir-required": "请选择目录",
    "body-line-limit": "请输入 20 到 500 之间的整数",
    "probe-timeout": "请输入 10 到 120 之间的整数",
  } satisfies Record<ValidationKey, string>,

  /** Agent 视图（PRD 6.6） */
  /** Agent 视图（PRD 6.6，v0.2）：一行一个分发目标，Skill 内容，运行环境 */
  agents: {
    intro: "CloudLink 把服务器和云平台写成一个 Skill，自动同步给下面这些 Agent。",
    preview: "预览 Skill",
    detected: "已检测到",
    groupActions: "Agent 目录的更多操作",
    addCustom: "添加自定义目录",
    rowActions: (label: string) => `${label} 的更多操作`,
    enable: (label: string) => `给 ${label} 同步`,
    synced: "已同步",
    syncing: "同步中",
    awaitingResources: "还没有可提供的资源",
    disabled: "已停用",
    resources: (n: number) => `${n} 项资源`,
    readers: (n: number) => `${n} 个 Agent 读取这里`,
    readersLabel: "读取这个目录的 Agent",
    readersTooltip: (label: string, names: string) => `${label}：${names} 读取`,
    readersNone: "Codex、Cursor、Gemini CLI 等大多数 Agent 读取这里",
    /** 开关保持打开表示「想同步」，接管之前副本并没有写进去 */
    conflict: "还没同步：目录里已有同名 Skill",
    takeOver: "备份并接管",
    takeOverLabel: (label: string) => `备份并接管 ${label} 目录里的同名 Skill`,
    takenOver: (label: string) => `已接管 ${label} 里的同名 Skill，原来的版本已备份`,
    syncFailed: "同步没有成功，下次检查时会重试",
    guardOn: "护栏已开启",
    guardOnTip: (n: number) => `今天拦截 ${n} 条`,
    guardBroken: "护栏未生效",
    guardReinstall: "重新安装",
    guardInstall: "开启护栏",
    guardNone: "无护栏",
    guardNoneTip: "没有 Claude Code 的直连护栏；所有资源仍按 Skill 的执行入口检查，其他工具不保证纳管",
    guardRules: "查看护栏规则",
    removeGuard: "移除护栏",
    reveal: "在文件夹中显示",
    revealLabel: (label: string) => `在文件夹中显示 ${label} 的目录`,
    removeCustom: "移除这个目录",
    others: (n: number) => `其余 ${n} 个未检测到`,
    duplicate: (name: string, dir: string) =>
      `${name} 已经能从「${dir}」读到 Skill，这里再放一份会让它看到两份。`,
    content: "Skill 内容",
    relations: "资源关系",
    relationsCount: (n: number) => `自动整理 ${n} 条`,
    conventions: "运维约定",
    conventionsCount: (n: number) => `${n} 条`,
    rules: "护栏规则",
    rulesCount: (n: number) => `拦截 ${n} 类危险操作`,
    rulesBuiltin: "内置",
    back: "Agent",
    backLabel: "返回 Agent",
    environments: "运行环境",
    redetect: "重新检测",
    redetected: "已重新检测运行环境与 Agent",
    envUnavailable: "没有检测到，或者没有启动",
    envEnable: (label: string) => `启用 ${label}`,
    loading: "正在加载 Agent",
    compileBlocked: (targets: string) => `Skill 有错误，${targets}没有更新`,
    compileWarnings: (n: number) => `Skill 有 ${n} 条警告`,
    showLint: "查看",
  },

  skillContent: {
    title: "写进 Skill 的内容",
    hint: "所有 Agent 读到的是同一份。改动在底部保存后生效。",
    relations: "资源关系",
    relationsHint: "CloudLink 根据跳板机、域名解析、云主机等自动整理，资源变了会跟着更新。不对的可以隐藏或改写。",
    addRelation: "补充一条",
    relationsEmpty:
      "还没有能自动整理的关系。服务器经跳板机连接，或在云平台里把域名关联到服务器之后，会出现在这里。",
    /** 自动关系的中文说明，等宽片段用反引号标出 */
    relation: {
      "proxy-jump": (p: Params) => `${codeOf(p, "from")} 经跳板机 ${codeOf(p, "via")} 连接`,
      "same-host": (p: Params) => `${codeList(p, "aliases")} 是同一台机器`,
      dns: (p: Params) =>
        `${codeOf(p, "zone")} 的解析在 ${codeOf(p, "provider")} 管理，指向 ${codeOf(p, "to")}` +
        (p?.sites ? `，承载 ${codeList(p, "sites")}` : ""),
      site: (p: Params) =>
        `${codeOf(p, "to")} 承载的 ${codeList(p, "sites")} 属于 ${codeOf(p, "provider")} 管理的域名 ${codeOf(p, "zone")}`,
      instance: (p: Params) =>
        `${codeOf(p, "to")} 是 ${codeOf(p, "provider")} 的云主机实例 ${codeOf(p, "instance")}`,
      deployment: (p: Params) => `${codeOf(p, "repo")} 部署到 ${codeOf(p, "to")}；依据：${({ "vercel-binding": "Vercel 项目绑定", "cloudflare-pages": "Cloudflare Pages 代码来源", "server-git-remote": "服务器工作目录的 git remote" } as Record<string, string>)[v(p, "evidence")] ?? v(p, "evidence")}`,
    } satisfies Record<RelationKind, Msg>,
    autoAria: (n: number) => `自动整理的第 ${n} 条关系`,
    englishLabel: "写进 Skill 的原文",
    rewrite: "改写",
    rewriteAria: (n: number) => `改写自动整理的第 ${n} 条关系`,
    hide: "隐藏",
    hideAria: (n: number) => `隐藏自动整理的第 ${n} 条关系`,
    restore: "恢复",
    hiddenCount: (n: number) => `已隐藏 ${n} 条`,
    hiddenListLabel: "已隐藏的关系",
    rewritten: "改写",
    added: "补充",
    noteAria: (n: number) => `补充的第 ${n} 条关系`,
    rewriteNoteAria: (n: number) => `改写的第 ${n} 条关系（写进 Skill 的英文原文）`,
    notePlaceholder: "用一句英文写，例如 The API containers on hk-edge use the database on sg-db.",
    removeNote: (n: number) => `删除补充的第 ${n} 条关系`,
    removeRewrite: (n: number) => `删除第 ${n} 条改写，恢复自动整理的那一条`,
    conventions: "运维约定",
    conventionsHint: "写给每个 Agent 的约定，在任何服务器上都要遵守，排在内置红线之后。",
    addConvention: "添加约定",
    conventionsEmpty: "还没有运维约定。",
    conventionPlaceholder: "例如 Deploy with docker compose in /opt/apps/<name>",
    conventionAria: (n: number) => `第 ${n} 条运维约定`,
    dragAria: (n: number) => `拖动排序：第 ${n} 条运维约定`,
    removeAria: (n: number) => `删除第 ${n} 条运维约定`,
    healthCheck: "巡检清单",
    healthCheckHint: "内置，只执行只读命令，都在护栏的只读白名单里。",
    viewHealthCheck: "查看",
    saved: "已保存",
  },

  guard: {
    title: "护栏（Claude Code）",
    rules: "查看规则",
    deniedToday: (n: number) => `今天拦下 ${n} 条`,
    install: "安装",
    remove: "移除",
    reinstall: "重新安装",
    noTarget: "还没有启用 Claude Code 目标，启用后可以在这里安装护栏。",
    installTitle: (env: string) => `为 ${env} 的 Claude Code 安装护栏？`,
    installDescription:
      "装上之后，Claude Code 每次执行命令前，CloudLink 都会先检查一遍，越界的直接拦下。只改 Claude Code 的一处设置，改之前会先备份，其余设置原样保留，以后可以随时移除。",
    entryLabel: "将要加入的内容",
    backupLabel: "备份位置",
    installConfirm: "安装护栏",
    installed: (env: string) => `已为 ${env} 的 Claude Code 安装护栏`,
    removeTitle: (env: string) => `移除 ${env} 的护栏？`,
    removeDescription:
      "只撤掉 CloudLink 加的那一处设置，不再拦截可识别的直连命令。本机执行入口仍按资源模式检查。",
    removeConfirm: "移除护栏",
    removed: (env: string) => `已移除 ${env} 的护栏`,
    /** 护栏规则页（PRD 6.6）：先讲拦什么，再讲确认变更时放行什么 */
    intro: "退出桌面端后，本机执行入口仍会检查策略和资源范围。Claude Code 护栏还会检查可识别的直连命令。需要确认的变更在 Agent 窗口处理，无法核实单次许可时暂停。",
    standardTitle: "两档都先问你",
    confirmTitle: "只在确认变更时先问你",
    confirmRow: "其他变更，以及识别不了的命令",
    confirmExamples: ["docker restart", "systemctl restart", "apt install", "sh -c …"],
    alwaysTitle: "任何档位都拦下",
    categoryCount: (n: number) => `${n} 类`,
    readOnlyTitle: "两档都直接执行查询",
    readOnlyRow: "已识别、非敏感的查看类命令",
    readOnlySummary: (n: number, examples: string[]) =>
      examples.length ? `${n} 条，例如 ${examples.join("、")}` : `${n} 条`,
    allowGroup: { system: "系统", services: "服务与日志", docker: "Docker", cloud: "云平台" },
    readOnlyNote:
      "已识别的查看类命令直接执行。docker exec 和包装中的内容仍会检查，不支持交互式登录。",
    honest:
      "确认变更：变更先问你。自动运维：只有上面第一组先问你，其余直接执行。红线与目标不明，两档都拒绝。不是安全沙箱。",
    loading: "正在加载规则",
  },

  targets: {
    enabledToast: (label: string) => `已同步给 ${label}`,
    enabledEmpty: (label: string) => `已启用 ${label}，还没有可提供的资源`,
    enabledPartial: (label: string) => `已启用 ${label}，有目录尚未完成同步`,
    disabledToast: (label: string) => `已停止同步给 ${label}，已撤回 CloudLink 写的 Skill`,
    disabledShared: (label: string) => `已停止同步给 ${label}，共用目录仍由其他 Agent 使用`,
    disabledConflict: (label: string) => `已停止同步给 ${label}，目录里原有的同名 Skill 未改动`,
    disabledPartial: (label: string) => `已停止同步给 ${label}，部分目录尚未完成撤回`,
    disableSharedDescription: "CloudLink 会停止给这个 Agent 同步。共用目录仍有其他 Agent 在用时会保留 Skill；只有不再使用的目录才会撤回自己写的内容。随时可以重新打开。",
    disableTitle: (label: string) => `停止同步给 ${label}？`,
    disableDescription:
      "CloudLink 会从这个 Agent 那里撤回自己写的 Skill，目录里的其他内容不受影响。随时可以重新打开。",
    disableConfirm: "停止同步",
    removeCustom: "移除",
    removeTitle: (label: string) => `移除自定义目录 ${label}？`,
    removeDescription: "CloudLink 会撤回自己写的 Skill，并不再同步这个目录。目录里的其他内容不受影响。",
    removed: (label: string) => `已移除 ${label}`,
  },

  customTarget: {
    title: "添加自定义目录",
    description:
      "Codex、Cursor、Gemini CLI 等大多数 Agent 已经读取通用目录，Antigravity、Trae、Kiro、Continue 检测到后会自动加入。只有 CloudLink 不认识的 Agent 才需要在这里指定它的全局 skills 目录。",
    name: "名称",
    path: "目录",
    pick: "选择目录",
    env: "运行环境",
    submit: "添加目录",
    added: (label: string) => `已添加 ${label}`,
  },

  /** 设置视图（PRD 6.8）：外观 / 启动与托盘 / 数据 / 危险操作 + 底部折叠的「高级」 */
  settings: {
    groups: {
      appearance: "外观",
      startup: "启动与托盘",
      data: "数据",
      danger: "危险操作",
    },
    theme: "主题",
    themeOption: { system: "跟随系统", light: "浅色", dark: "深色" },
    navPosition: "导航位置",
    navOption: { top: "顶栏", side: "侧栏" },
    closeWindow: "关闭窗口时",
    closeOption: { tray: "留在托盘", quit: "退出" },
    closeHint: "留在托盘时，护栏和托盘里的档位切换照常可用。",
    launchAtLogin: "开机时启动",
    autoCheckUpdates: "自动下载更新",
    autoCheckUpdatesHint: "有新版本时在后台下载好，重启后生效",
    currentVersion: (version: string) => `当前 v${version.replace(/^v/, "")}`,
    /** SSH 配置：都生效时一行，否则每个没生效的运行环境一条问题行 */
    sshConfig: "SSH 配置",
    sshConfigOk: (envs: string[]) => (envs.length > 1 ? `${envs.join("、")} 都已生效` : `${envs[0] ?? ""} 已生效`),
    sshConfigOpen: "打开 SSH 配置所在的文件夹",
    sshConfigMissing: (env: string) => `SSH 配置在 ${env} 里还没生效`,
    sshConfigMissingHint: (env: string) => `Agent 在 ${env} 里还不能用别名连接服务器。`,
    sshManualShow: "想自己加？",
    sshManualHide: "收起",
    sshManual: (env: string) => `在 ${env} 的 ~/.ssh/config 开头加一行`,
    sshJoinLabel: (env: string) => `把 SSH 配置加入 ${env}`,
    open: "打开",
    backups: "备份",
    backupsHint: "覆盖或接管之前的版本都留了一份",
    backupsOpen: "打开备份文件夹",
    activityLog: "活动日志",
    activityLogHint: "测试连接、探测、同步、备份和更新的记录",
    activityLogOpen: "查看",
    activityLogOpenLabel: "查看活动日志",
    removeAll: "停止全部同步",
    removeAllHint: "从所有 Agent 那里撤回 CloudLink 写的 Skill。资源和设置都保留，随时可以重新打开",
    removeAllButton: "停止同步",
    removeAllConfirm: "停止同步",
    removeAllDone: "已停止全部同步",
    reset: "重置 CloudLink",
    resetHint:
      "删除全部资源、保存的密码、护栏、笔记和记录，回到刚安装的样子。服务器本身和你自己的文件不受影响",
    /** 确认对话框里保留完整清单 */
    resetDataHint:
      "删除全部资源、CloudLink 写的 SSH 配置、凭据库中的密码、Claude Code 上的护栏、笔记收件箱、操作记录和活动日志，并恢复默认设置。服务器本身和你自己的文件不受影响。",
    resetPhrase: "重置",
    resetDone: "已重置 CloudLink",
    typeToConfirm: (text: string) => `输入「${text}」确认`,
    advanced: "高级",
    advancedHint: "探测、采集时间、数据目录",
    probeTimeout: "探测最长等多久",
    probeTimeoutHint: "超过这个时间还没结果，就算探测失败",
    probeScript: "探测脚本",
    probeScriptHint: "探测只读取信息，不会改动服务器",
    snapshot: "告诉 Agent 信息的采集时间",
    snapshotHint: "Agent 能判断服务器信息是不是过时了",
    dataDir: "数据目录",
    dataDirOpen: "打开数据目录",
    unitSeconds: "秒",
    saved: "设置已保存",
    loading: "正在加载设置",
  },

  /** 全部收紧（F-407 AC2） */
  allReadOnly: {
    done: (n: number) => `${n} 项资源已改为确认变更`,
    none: "没有处于自动运维的资源",
  },

  backups: {
    restored: (label: string) => `${label} 里的 Skill 被改动过，已恢复；改动的版本已备份`,
    takenOver: (label: string) => `已接管 ${label} 里的同名 Skill，原来的版本已备份`,
    undone: (label: string) => `已撤销，${label} 暂停自动同步，重新打开开关后恢复`,
  },

  /** 托盘菜单与系统通知（F-407）。{n} 由 Rust 替换 */
  tray: {
    tooltip: "CloudLink",
    guardOn: "● 护栏运行中",
    guardOff: "○ 护栏未开启",
    modesHeader: "档位",
    readOnly: "确认变更",
    standard: "自动运维",
    allReadOnly: "全部改为确认变更",
    prodInStandard: "{n} 项在自动运维",
    open: "打开 CloudLink",
    quit: "退出",
    notifyTitle: "CloudLink",
    notifyAllReadOnly: "{n} 项资源已改为确认变更",
  } satisfies TrayCopy,

  activityKind: {
    connection: "测试连接",
    probe: "探测",
    compile: "更新 Skill",
    deliver: "同步",
    remove: "停止同步",
    repair: "修复",
    "ssh-config": "SSH 配置",
    guard: "护栏",
    mode: "档位",
    cli: "云平台",
    note: "笔记",
    "agent-op": "Agent 操作",
    project: "项目",
    memory: "共享记忆",
    task: "任务交接",
    remote: "远程接入",
    executor: "任务执行",
    hub: "自托管 Hub",
    update: "应用更新",
  } satisfies Record<ActivityKind, string>,

  /** 活动标题写成完整的句子（6.7）。反引号里的命令按等宽渲染 */
  activity: {
    "test-ok": (p) => `测试了 ${v(p, "alias")} 的连接，耗时 ${v(p, "ms")}ms`,
    "test-failed": (p) => `测试 ${v(p, "alias")} 的连接失败：${sshTitle(p)}`,
    "probe-updated": (p) =>
      `探测了 ${v(p, "alias")}，更新了 ${v(p, "count")} 处`,
    "probe-held": (p) =>
      `探测了 ${v(p, "alias")}，更新了 ${v(p, "count")} 处，${v(p, "held")} 处待确认`,
    "probe-no-changes": (p) => `探测了 ${v(p, "alias")}，未发现变化`,
    "probe-failed": (p) => `探测 ${v(p, "alias")} 失败：${sshTitle(p)}`,
    "probe-undone": (p) => `撤销了 ${v(p, "alias")} 的探测更新`,
    "compile-ok": (p) =>
      `更新了 ${targetOf(p)}的 Skill（${v(p, "count")} 项资源）`,
    "compile-blocked": (p) =>
      `${targetOf(p)}的 Skill 没有更新：${v(p, "count")} 个错误`,
    "deliver-ok": (p) => `把 Skill 同步到 ${v(p, "target")}（${envOf(p)}）`,
    "remove-ok": (p) =>
      `停止同步给 ${v(p, "target")}（${envOf(p)}），撤回了 CloudLink 写的 Skill`,
    "repair-ok": (p) => `修复了 ${v(p, "target")}（${envOf(p)}）里的 Skill`,
    "copy-restored": (p) =>
      `${v(p, "target")}（${envOf(p)}）里的 Skill 被改动过，已备份并恢复`,
    "copy-taken-over": (p) =>
      `接管了 ${v(p, "target")}（${envOf(p)}）里的同名 Skill，原来的版本已备份`,
    "backup-undone": (p) =>
      `把备份写回 ${v(p, "target")}（${envOf(p)}），暂停这个目录的自动同步`,
    "ssh-config-written": (p) =>
      `更新了 ${envOf(p)} 的 SSH 配置（${v(p, "count")} 台服务器）`,
    "ssh-include-added": (p) =>
      `把 SSH 配置加入了 ${envOf(p)}`,
    "guard-installed": (p) => `为 ${envOf(p)} 的 Claude Code 安装了护栏`,
    "guard-removed": (p) => `移除了 ${envOf(p)} 的护栏`,
    "mode-changed": (p) =>
      `把 ${v(p, "alias")} 切换为「${MODE_LABEL[v(p, "mode") as Mode] ?? ({ "read-only": "只读巡检（旧档）", standard: "标准运维（旧档）" } as Record<string, string>)[v(p, "mode")] ?? v(p, "mode")}」`,
    "cli-detected": (p) =>
      `检测了 ${v(p, "alias")} 的 CLI：${v(p, "ready")}/${v(p, "total")} 个运行环境已就绪`,
    "cli-scope-updated": (p) =>
      `更新了 ${v(p, "alias")} 的资源范围（已选 ${v(p, "count")} 项）`,
    "notes-merged": (p) =>
      `并入了 ${v(p, "alias")} 的 ${v(p, "count")} 条 Agent 笔记`,
    "notes-dismissed": (p) =>
      `忽略了 ${v(p, "alias")} 的 ${v(p, "count")} 条 Agent 笔记`,
    "agent-op-allowed": (p) =>
      `CloudLink 已放行 Agent 在 ${v(p, "alias")} 上提交的 \`${v(p, "command")}\``,
    "agent-op-denied": (p) =>
      p?.reason === "execution-consent-unverified"
        ? `无法核实单次许可，已暂停 ${v(p, "alias")} 上的 \`${v(p, "command")}\``
        : `Agent 在 ${v(p, "alias")} 上提交的 \`${v(p, "command")}\` 已被拦下`,
    "update-installing": (p) =>
      `开始把 CloudLink 从 ${v(p, "from")} 更新到 ${v(p, "to")}`,
    "project-saved": (p) => `保存了项目 ${v(p, "name")}`,
    "project-deleted": (p) => `删除了项目 ${v(p, "name")}`,
    "project-verified": (p) => `核实了项目 ${v(p, "name")} 的关联与工作区`,
    "memory-saved": (p) => `保存了共享记忆「${v(p, "title")}」（v${v(p, "revision")}）`,
    "memory-reverted": (p) => `将共享记忆「${v(p, "title")}」回退到 v${v(p, "from")}（生成 v${v(p, "revision")}）`,
    "memory-deleted": (p) => `删除了共享记忆「${v(p, "title")}」`,
    "memory-maintained": (p) =>
      p?.organized === "yes"
        ? `完成了共享记忆整理与过期检查（共 ${v(p, "entries")} 条）`
        : `刷新了共享记忆索引与过期状态（共 ${v(p, "entries")} 条）`,
    "memory-migrated": (p) => `迁移了 ${v(p, "count")} 条历史笔记到共享记忆`,
    "task-saved": (p) => `更新了任务「${v(p, "title")}」（v${v(p, "revision")}）`,
    "task-status-updated": (p) => `更新了任务「${v(p, "title")}」的状态`,
    "task-deleted": (p) => `删除了任务「${v(p, "title")}」`,
    "remote-enabled": () => "开启了远程接入（本机隧道）",
    "remote-disabled": () => "关闭了远程接入并停止了隧道",
    "tunnel-connected": (p) => (p?.url ? `远程隧道已连接：${v(p, "url")}` : "远程隧道已连接"),
    "tunnel-reconnecting": (p) =>
      p?.attempt ? `远程隧道断开，正在第 ${v(p, "attempt")} 次重连` : "远程隧道断开，正在重连",
    "tunnel-error": (p) => (p?.reason ? `远程隧道异常：${v(p, "reason")}` : "远程隧道连接异常"),
    "remote-client-created": (p) => `新建了远程客户端「${v(p, "name")}」（初始未授权任何资源）`,
    "remote-client-updated": (p) => `更新了远程客户端「${v(p, "name")}」的授权范围`,
    "remote-client-revoked": (p) => `撤销了远程客户端「${v(p, "name")}」并吊销其令牌`,
    "remote-tokens-rotated": (p) => `吊销并轮换了全部远程令牌（影响 ${v(p, "clients")} 个客户端、${v(p, "tokens")} 条令牌）`,
    "remote-client-tested": (p) => `试连了远程客户端「${v(p, "name")}」`,
    "executor-detected": (p) =>
      p?.total !== undefined
        ? `重新检测了本机执行端（已验证 ${v(p, "available")}/${v(p, "total")} 个）`
        : `重新检测了本机执行端（已验证 ${v(p, "count")} 个可用）`,
    "executor-enabled": (p) => `启用了执行端「${v(p, "name")}」`,
    "executor-disabled": (p) => `停用了执行端「${v(p, "name")}」`,
    "execution-pref-updated": (p) =>
      p?.name ? `更新了项目「${v(p, "name")}」的执行偏好` : "更新了全局任务执行偏好",
    "task-delegated": (p) =>
      p?.executor ? `将任务「${v(p, "title")}」委派给 ${v(p, "executor")}` : `已委派任务「${v(p, "title")}」`,
    "task-switched": (p) => `切换了任务「${v(p, "title")}」的执行方式`,
    "task-cancel-requested": (p) => `请求取消任务「${v(p, "title")}」`,
    "hub-deployed": (p) => `已在 ${v(p, "name")} 部署自托管 Hub（${v(p, "url")}）`,
    "hub-paired": (p) => `已配对自托管 Hub（${v(p, "url")}）`,
    "hub-connected": (p) => (p?.url ? `桌面端已通过反向挂载连接 Hub（${v(p, "url")}）` : "桌面端已连接到自托管 Hub"),
    "hub-disconnected": () => "已断开自托管 Hub 连接",
    "hub-synced": (p) =>
      Number(p?.conflicts ?? 0) > 0
        ? `已与自托管 Hub 同步，发现 ${v(p, "conflicts")} 条并发冲突待核对`
        : "已与自托管 Hub 完成增量同步",
    "hub-conflict-detected": (p) => `检测到「${v(p, "title")}」在桌面与 Hub 端并发修改，双方版本均已保留`,
    "hub-conflict-resolved": (p) => `已处理同步冲突「${v(p, "title")}」`,
    "hub-ssh-enabled": (p) => `已为 ${v(p, "name")} 安装 Hub 专属公钥并启用离机 SSH`,
    "hub-ssh-revoked": (p) => `已从 ${v(p, "name")} 精确撤回 Hub 专属公钥`,
    "hub-cloud-configured": (p) => `已更新 ${v(p, "name")} 的离机官方 API 配置`,
    "hub-cloud-verified": (p) => `核验了 ${v(p, "name")} 的离机官方 API 凭据`,
    "remote-executor-registered": (p) => `登记了远程执行端「${v(p, "name")}」（待核验）`,
    "remote-executor-verified": (p) => `核验了远程执行端「${v(p, "name")}」`,
  } satisfies Record<ActivityMessageId, Msg>,

  /** P11b 项目与工作区（PRD §3.6、F-111、F-112） */
  projects: {
    role: {
      "source-repo": "源码仓库",
      deployment: "部署目标",
      domain: "域名",
      runtime: "运行位置",
      "release-source": "安装包来源",
      dependency: "依赖资源",
    } satisfies Record<ProjectLinkRole, string>,
    source: {
      manual: "手动关联",
      "existing-relation": "现有资源关系",
      "workspace-metadata": "工作区元数据",
      "asset-profile": "服务器站点画像",
    } satisfies Record<ProjectLinkSource, string>,
    evidence: {
      manual: () => "你手动添加的关联",
      "workspace-git-remote": (p) =>
        p?.subpath
          ? `来自 ${v(p, "file")} 的仓库 ${v(p, "repo")}（子目录 ${v(p, "subpath")}）`
          : `来自 ${v(p, "file")} 的仓库 ${v(p, "repo")}`,
      "workspace-package-repo": (p) => `来自 ${v(p, "file")} 的仓库声明 ${v(p, "repo")}`,
      "workspace-cloudflare-worker": (p) => `来自 ${v(p, "file")} 的 Worker ${v(p, "name")}`,
      "workspace-cloudflare-domain": (p) => `来自 ${v(p, "file")} 的域名 ${v(p, "domain")}（区域 ${v(p, "zone")}）`,
      "workspace-release-source": (p) => `来自 ${v(p, "file")} 的安装包发布下载源 ${v(p, "repo")}`,
      "workspace-vercel-project": (p) => `来自 ${v(p, "file")} 的 Vercel 项目 ${v(p, "name")}`,
      "relation-dns": (p) => `来自已有 DNS 解析关系（${v(p, "zone")} → ${v(p, "target")}）`,
      "relation-site": (p) => `来自已有站点承载关系（${v(p, "zone")} → ${v(p, "target")}）`,
      "relation-deployment": (p) => `来自已有部署关系（${v(p, "repo")} → ${v(p, "target")}）`,
      "relation-instance": (p) => `来自已有云主机关系（${v(p, "instance")} → ${v(p, "server")}）`,
      "relation-proxy-jump": (p) => `来自跳板机关系（${v(p, "from")} 经 ${v(p, "via")}）`,
      "server-served-hostname": (p) => `服务器 ${v(p, "server")} 承载站点 ${v(p, "domain")}`,
    } satisfies Record<ProjectEvidenceId, Msg>,
    workspaceStatus: {
      ok: "可用",
      missing: "目录不存在或已移动",
      "path-changed": "目录实际位置已变化，请重新核实",
      "env-unavailable": "所在运行环境当前不可用",
      "symlink-blocked": "路径包含符号链接或重解析点，已拒绝访问",
      unverified: "尚未核实",
    } satisfies Record<WorkspaceStatus, string>,
    linkVerification: {
      valid: "关联有效",
      "asset-missing": "关联的资源已移除，请核实后调整或解除关联",
      "scope-item-missing": "目标子项已不在资源列表中，请核实",
      "scope-item-excluded": "目标子项当前未在开放范围内，不会写入 Skill",
    } satisfies Record<ProjectLinkVerification, string>,
    emptySummary: "尚未关联资源",
    rowOpen: (name: string, summary: string) => `项目 ${name}${summary ? `，${summary}` : ""}`,
    rowPending: (n: number) => `${n} 项候选待确认`,
    rowBroken: (n: number) => `${n} 项关联待核实`,
    rowWorkspaceIssue: (n: number) => `${n} 个工作区待核实`,
    rowHealthy: "已核实",
    statusLine: (links: number, workspaces: number) =>
      workspaces > 0 ? `${links} 项已确认关联 · ${workspaces} 个本机工作区` : `${links} 项已确认关联 · 未登记工作区`,
    groups: {
      candidates: "待确认候选",
      dev: "源码与开发",
      deploy: "部署与运行",
      remote: "远程访问",
      ignored: "已忽略的候选",
    },
    verify: "重新核实",
    verifying: "核实中…",
    verified: "已完成核实",
    verifiedWithCandidates: (n: number) => `核实完成，发现 ${n} 项新的关联候选`,
    edit: "编辑项目",
    delete: "删除项目",
    deleteTitle: (name: string) => `删除项目 ${name}？`,
    deleteDescription: "只删除 CloudLink 里的项目记录。你硬盘里的工作区文件、已接入的服务器与云平台，以及其他项目均不受影响。",
    deleted: (name: string) => `已删除项目 ${name}`,
    saved: (name: string) => `项目 ${name} 已保存`,
    rename: {
      label: (name: string) => `重命名项目 ${name}`,
      input: "项目名称",
      hint: "点击重命名",
      empty: "名称不能为空。填好后按回车，或按 Esc 取消。",
      failed: "名称未保存。按回车重试，或按 Esc 取消。",
      saved: "项目名称已更新",
    },
    confirmLink: "确认关联",
    confirmedLink: "已确认关联",
    adjustLink: "调整",
    ignoreLink: "忽略",
    ignoredLink: "已忽略候选",
    restoreLink: "恢复候选",
    unlink: "解除关联",
    unlinkTitle: (target: string) => `解除与 ${target} 的关联？`,
    unlinkDescription: "只会移除这条项目关联。资源本身、它的 Agent 分发开关和执行档位都不会改变。",
    unlinked: "已解除关联",
    removeWorkspace: "取消登记",
    removeWorkspaceTitle: (label: string) => `取消登记工作区 ${label}？`,
    removeWorkspaceDescription: "只会移除工作区记录，不会删除你磁盘上的任何文件。",
    removedWorkspace: "已取消登记工作区",
    emptyDev: "还没有关联源码仓库或本机工作区。",
    emptyDeploy: "还没有关联部署目标、域名或服务器。",
    workspaceMeta: (device: string, env: string, mode: string, remoteLabel = "远程已关闭") =>
      `${device} · ${env} · ${mode} · ${remoteLabel}`,
    workspaceRemoteState: {
      off: "远程已关闭",
      on: "远程已开启",
      delegateOnly: "远程仅委派",
    },
    workspaceHonest: "工作区路径与源码不会写入本机 Skill，日常本地编辑免监听；只按你显式选择或核实动作检查元数据。",
    remoteTitle: "远程访问",
    remoteOff: "已关闭",
    remoteHint: "登记工作区与关联项目不会自动开放远程访问，也不会修改任何资源的本机分发或执行档位。",
    ignoredHint: (n: number) => `${n} 项已忽略，重新识别时不会再次打扰`,
    assetBacklinksHint: "关联只建立项目上下文，不改变这项资源的 Agent 分发和执行档位。",
    form: {
      name: "项目名称",
      namePlaceholder: "例如 CloudLink 官网",
      nameRequired: "请填写项目名称",
      summary: "说明",
      summaryPlaceholder: "一句话说明这个项目做什么（可选）",
      workspaces: "本机工作区目录",
      workspacesHint: "可选。不登记目录也可以创建项目；多仓库项目可登记多个目录。",
      workspacePathPlaceholder: "输入或选择本机项目目录",
      workspaceEnv: "运行环境",
      pickDir: "选择目录…",
      addAndDiscover: "登记并识别",
      discovering: "识别中…",
      discoverNow: "重新识别候选",
      discoverEmpty: "未发现新的可匹配资源候选，你仍可手动关联已有资源或直接保存项目。",
      discoverCount: (n: number) => `识别到 ${n} 项关联候选`,
      candidatesTitle: "自动识别的关联候选",
      candidatesHint: "仅匹配当前已授权范围内的资源。勾选确认后才会写入项目；忽略的候选不会再次弹出。",
      confirmedTitle: "已确认关联",
      manualTitle: "手动关联已有资源",
      manualAsset: "选择资源",
      manualAssetPlaceholder: "选择服务器或云平台",
      manualScope: "选择子项",
      manualScopeAll: "整个资源",
      manualRole: "关联角色",
      manualDomain: "域名（可选）",
      manualDomainPlaceholder: "例如 cloudlink.blessc.com",
      manualSubpath: "目录子路径（可选）",
      manualSubpathPlaceholder: "例如 website/",
      manualAdd: "添加关联",
      noAssetsYet: "还没有可关联的服务器或云平台。你仍可先创建项目，稍后再回来关联资源。",
      roleLabel: "角色",
      subpathLabel: "子路径",
      noteLabel: "备注",
      saveEdit: "保存",
      cancelEdit: "取消",
      submitCreate: "保存项目",
      submitEdit: "保存修改",
      saving: "正在保存…",
      footHint: "关联项目不改动任何资源的本机分发、执行档位或远程授权",
      editHint: "可调整名称、工作区和资源关联，不改动资源自身权限",
      confirmed: "已确认",
      ignored: "已忽略",
    },
  },

  execution: {
    source: "未知来源",
    sourceName: (agent?: AgentBrand, provenance?: string) =>
      agent && provenance !== "unknown"
        ? `${BRAND_NAME[agent]}${provenance === "self-reported" ? "（自报）" : provenance === "remote-client" ? "（远程）" : provenance === "delegated-executor" ? "（委派）" : ""}`
        : provenance === "remote-client"
          ? "远程客户端"
          : "未知来源",
    sourceEvidence: {
      hook: "调用来自 Claude Code hook",
      "self-reported": "调用方自报，只用于显示，不作权限依据",
      "remote-client": "调用来自已配对的远程 MCP 客户端（经 OAuth / Bearer 鉴权）",
      "delegated-executor": "调用来自 CloudLink 后台委派的已验证执行端",
      unknown: "无法识别调用方，不根据分发目录推断",
    } satisfies Record<InvocationProvenance, string>,
    hookSource: "直连护栏",
    unknownChannel: "未知检查通道",
    callerAndChannel: (name: string, channel: string) => `${name} · ${channel}`,
    runnerSource: "CloudLink 执行入口",
    remoteMcpSource: "远程 MCP",
    delegatedSource: "委派执行",
    diffTitle: "脱敏差异摘要（Diff）",
    clientLabel: (name: string) => `客户端：${name}`,
    summaryOnlyTag: "仅摘要",
    state: {
      waiting: "旧请求已失效，未执行",
      approved: "旧许可已失效，未执行",
      dispatching: "旧请求，结果未知",
      running: "旧请求，结果未知",
      paused: "已暂停",
      denied: "已拦截",
      rejected: "已拒绝，未执行",
      expired: "已过期，未执行",
      cancelled: "已取消，未执行",
      succeeded: "执行成功",
      failed: "执行失败",
      unknown: "结果未知，请勿重复执行",
    } satisfies Record<ExecutionState, string>,
    startFailed: "未能启动",
    unchecked: "未经过 CloudLink 检查",
    exitCode: (code: number) => `退出码 ${code}`,
    duration: (duration: string) => `耗时 ${duration}`,
  },

  /** 动态视图（PRD 6.7）：等你确认、操作记录 */
  feed: {
    asks: "等你确认",
    asksMore: (n: number) => `还有 ${n} 条`,
    asksCollapse: "收起",
    noteAsk: (alias: string) => `Agent 记下了一条关于 ${alias} 的笔记`,
    merge: "并入资源",
    dismiss: "忽略",
    edit: "编辑",
    needsEdit: "需编辑",
    secretHint: "里面像是有密钥，删掉以后才能并入。",
    injectionHint: "里面像是写给 Agent 的指令，不能并入，只能忽略。",
    editLabel: "编辑笔记",
    cancelEdit: "取消",
    merged: (alias: string) => `已并入 ${alias}`,
    dismissed: "已忽略这条笔记",
    log: "操作记录",
    filter: { all: "全部", denied: "已拦截", allowed: "已允许" },
    filterLabel: "按结果筛选",
    assetFilter: "按资源筛选",
    allAssets: "全部资源",
    allowed: "已放行",
    denied: "已拦截",
    unparsed: "未能解析，已放行",
    reasonShort: (id: GuardReasonId) =>
      ({
        "read-only": "需确认",
        "cli-write": "需确认",
        "file-transfer": "需确认",
        interactive: "需确认",
        "credential-read": "读取凭据",
        "cli-env-export": "导出凭据",
        "cli-account": "账号不符",
        "cli-scope": "超出范围",
        "execution-entry-mismatch": "入口不符",
        "execution-consent-unverified": "未核实许可",
        "execution-rejected": "已拒绝",
        "execution-cancelled": "已取消",
        "execution-unavailable": "检查不可用",
        "execution-channel": "请用执行入口",
        "remote-unauthorized": "未鉴权",
        "remote-scope-restricted": "超出远程授权",
        "workspace-credential-blocked": "凭据文件拦截",
        "workspace-path-violation": "工作区路径拦截",
        "workspace-conflict": "文件冲突",
        "delegate-only-blocked": "仅允许委派",
        "delegation-disabled": "未开启委派",
        unparsed: "无法确认",
      })[id as string] ?? "危险操作",
    copyCommand: "复制命令",
    empty: "还没有记录。Agent 通过 ssh 或云平台 CLI 执行命令后会出现在这里。",
    noMatch: "没有符合筛选条件的记录",
    clearFilter: "清除筛选",
    loadMore: "加载更多",
    loading: "正在加载操作记录",
    scopeNote: "这里只记录经过 CloudLink 的调用。退出桌面端后，本机执行入口仍会检查策略和资源范围。",
    deletedAsset: "已删除的资源",
  },

  /** P11c 任务与交接（PRD §3.6、F-315、§6.7、§8.8.7） */
  tasks: {
    sectionOpen: "进行中",
    sectionRecent: "最近任务",
    showEnded: (n: number) => `查看已结束（${n}）`,
    hideEnded: "隐藏已结束",
    endedSection: "已结束任务",
    archivedTag: "已归档",
    backToActivity: "动态",
    noProject: "未关联项目",
    status: {
      pending: "待执行",
      "waiting-device": "等待设备上线",
      "in-progress": "执行中",
      "waiting-confirmation": "等待确认",
      cancelling: "正在取消",
      "needs-verification": "结果待核实",
      "waiting-acceptance": "等待验收",
      completed: "已完成",
      failed: "失败",
      cancelled: "已取消",
    } satisfies Record<TaskStatus, string>,
    channel: {
      "local-skill": "本机 Skill",
      "local-cli": "本机命令入口",
      desktop: "桌面端",
      "remote-mcp": "远程连接",
      delegated: "委派执行",
    } satisfies Record<TaskChannel, string>,
    deliveryTitle: "交付结果",
    deliveryStep: {
      codeChange: "代码修改",
      testBuild: "测试与构建",
      commitPush: "提交与推送",
      deploy: "部署",
      onlineVerify: "线上验证",
      userGoal: "用户目标达成",
    },
    deliveryStatus: {
      "not-started": "未开始",
      "in-progress": "进行中",
      passed: "已通过",
      failed: "未通过",
      unknown: "待核实",
      skipped: "已跳过",
    } satisfies Record<DeliveryStepStatus, string>,
    unknownBannerTitle: "上次执行结果未知",
    unknownBannerHint: "接手前请先通过只读查询核实线上或远端实际状态，不要直接重试可能产生副作用的变更。",
    delegatedQueuePausedTitle: "后台委派已暂缓，此任务不会自动启动",
    delegatedQueuePausedHint: "既有记录与交接历史已保留；你可以取消任务，或通过「继续 / 交接」改为直接执行。",
    actionVerify: "核实结果",
    verifyTitle: "记录核实结果",
    verifyHint: "请填写你实际查看的来源和结果。保存后将记录为手动核实。",
    verifyEvidence: "核实来源与依据",
    evidencePlaceholder: "例如在发布控制台查到的版本号和时间",
    verifyOutcome: "实际结果",
    verifyStep: (step: string) => `${step}结果`,
    verifyRemaining: "仍待处理的问题（每行一条）",
    verifySubmit: "保存核实结果",
    verifySummary: (evidence: string) => `用户手动核实 · ${evidence}`,
    completeSummary: "用户确认任务完成",
    cancelSummary: "用户取消任务",
    conflict: (before: number, latest: number) => `任务已从 v${before} 更新到 v${latest}，草稿已保留。`,
    mergeDraft: "合并最新进度",
    mergeHint: "已载入最新进度，并保留你改过的字段。请核对后保存。",
    verificationLocked: "请在任务详情中核实上次结果。",
    required: "请填写此项。",
    maxChars: (count: number) => `最多填写 ${count} 个字符。`,
    actionHandoff: "继续 / 交接",
    actionComplete: "标记完成",
    actionCancel: "取消任务",
    actionDelete: "删除任务",
    actionNew: "新建任务",
    metaLine: (project: string, initiator: string, executor: string, device: string) =>
      `${project} · 发起：${initiator} · 当前执行：${executor}（${device}）`,
    summaryGroup: "任务摘要与下一步",
    goalLabel: "目标",
    verifiedLabel: "已验证结果",
    changesLabel: "已做改动",
    decisionsLabel: "关键决策",
    excludedLabel: "已排除方向",
    lastOutcomeLabel: "最近一次真实结果",
    openQuestionsLabel: "待核实与未决问题",
    conventionsLabel: "用户约定（接手必守）",
    nextStepsLabel: "下一步",
    runsGroup: "执行与接力轨迹",
    user: "用户",
    runMeta: (who: string, channel: string, device: string, status: string) =>
      `${who} · ${channel} · ${device} · ${status}`,
    opsGroup: "关联操作记录",
    opsEmpty: "暂无关联的受检命令记录。",
    relatedMemoryGroup: "相关共享记忆",
    handoffsGroup: "交接修订历史",
    handoffFoldLabel: (count: number) => `查看 ${count} 份交接快照`,
    handoffFoldHint: "每次接手或更新都会保留不可变快照，单份控制在 8–16 KB 内。",
    handoffRevLabel: (rev: number, bytes: number) => `v${rev} · ${(bytes / 1024).toFixed(1)} KB`,
    copyHandoff: "复制最新交接",
    copiedHandoff: "已复制最新交接内容",
    verifiedToast: "已保存手动核实结果",
    completedToast: "任务已标记完成",
    cancelledToast: "任务已取消，已有改动与审计记录已保留",
    deletedToast: "已删除任务",
    savedToast: "已更新任务交接",
    cancelTitle: (title: string) => `取消任务「${title}」？`,
    cancelDescription: "取消只会停止后续推进，不会回滚已经完成的改动，交接历史也会保留。",
    deleteTitle: (title: string) => `删除任务「${title}」？`,
    deleteDescription: "会移除这条任务记录及其交接文件，但不会删除任何资源或操作日志。",
    handoffDialogTitle: "更新进度或切换执行者",
    handoffDialogCreateTitle: "新建持久化任务",
    handoffDialogDescription: "记录已核实的结果、用户约定和下一步；不同 Agent 或会话可沿用同一任务 ID 接续。",
    fieldTitle: "任务标题",
    fieldTitlePlaceholder: "例如：排查官网 Windows 安装包下载失败",
    fieldGoal: "任务目标",
    fieldGoalPlaceholder: "一句话说明要达成的最终状态",
    fieldProject: "关联项目",
    fieldStatus: "当前状态",
    fieldExecutor: "当前执行者",
    fieldExecutorUnassigned: "由桌面端 / 未指定",
    fieldOutcome: "最近一次真实结果",
    fieldOutcomePlaceholder: "例如：已核实线上响应返回 302",
    fieldNextSteps: "下一步（每行一条）",
    fieldConventions: "用户约定（每行一条，交接时自动保留）",
    fieldRunSummary: "本次交接说明",
    fieldRunSummaryPlaceholder: "例如：已切交 Codex 继续线上验证",
    fieldResultUnknown: "标记上次结果未知（接手时强制提示先核实现状）",
    saveSubmit: "保存交接",
    saving: "正在保存…",
    emptyProjectTasks: "还没有与这个项目关联的进行中或历史任务。",
    viewInActivity: "在动态中查看",
    actionDelegate: "委派 / 切换执行者",
    delegateTitle: "委派或切换执行方式",
    delegateDescription: "保留当前任务 ID 与交接历史，在「当前 AI 直接执行」与「委派给已验证执行端」之间切换。",
    delegateModeLabel: "目标执行方式",
    delegateModeDirect: "由发起端直接执行",
    delegateModeDelegate: "委派给已验证执行端",
    delegateExecutorLabel: "选择执行端",
    delegateWorkspaceLabel: "目标工作区",
    delegateReasonLabel: "切换原因（可选）",
    delegateReasonPlaceholder: "例如：改为由本机 Codex 执行完整测试与改动",
    delegateSubmit: "确认切换",
    delegateEmptyExecutors: "当前没有已验证并启用的执行端。请先到 Agent 页 → 任务执行开启并验证执行端。",
    delegateOnlyNotice: "关联项目已设为「仅允许委派」，不能切换为远程直接读写模式。",
    switchedToast: "已切换任务执行方式并记录交接快照",
    switchNeedsVerificationToast: "未能核实旧执行已停止，任务已标为「待核实」，请核实现状后再切换",
    cancelRequestedToast: "已发送取消请求，请查看任务核实状态",
    diffsGroup: "脱敏代码差异（Diff）",
    diffsCount: (n: number) => `${n} 个文件`,
    patchState: {
      "patch-generated": "已生成补丁",
      "copy-modified": "已修改副本",
      "workspace-applied": "已应用到工作区",
    } satisfies Record<PatchApplyState, string>,
    summaryOnlyBadge: "仅回传摘要与测试结论",
    modeBadge: {
      direct: "直接执行",
      delegate: "委派执行",
    } satisfies Record<ExecutionModeChoice, string>,
  },

  /** P12a–b 远程接入、托管 cloudflared 隧道与按客户端授权 */
  remote: {
    sectionTitle: "远程接入",
    clientCount: (n: number) => `${n} 个活跃客户端`,
    enableTitle: "开启远程接入（MCP）",
    enableHintOff: "默认关闭。开启后可选择电脑在线时使用本机隧道，或部署自托管 Hub 在电脑关机后继续访问。",
    enableHintOn: "远程入口与本机操作面隔离。新增资源默认仍只同步给本机 Agent，不会自动开放给远程客户端。",
    enableAria: "开启远程接入（MCP）",
    runningModeTitle: "运行方式",
    runningMode: {
      "local-tunnel": "电脑在线时使用",
      "self-hosted-hub": "电脑关机后也能使用",
    } satisfies Record<RemoteRunningMode, string>,
    runningModeHint: {
      "local-tunnel": "电脑在线时经用户托管的 cloudflared 隧道直连本机，零服务器成本。",
      "self-hosted-hub": "部署或配对你自己的无头 cloudlink-hub。电脑在线时经双向认证 wss:// 透传工作区与资源，关机后仍可查已同步任务、记忆和已启用离机的资源。",
    } satisfies Record<RemoteRunningMode, string>,
    clientRevokePendingSync: "撤销待同步",
    enabledToast: "已开启远程接入（现有资源默认未授权远程客户端）",
    disabledToast: "已关闭远程接入并停止隧道",
    tunnelModeTitle: "隧道模式",
    tunnelMode: {
      quick: "Quick 临时地址（零配置）",
      named: "Named 固定域名（自备 Token）",
    } satisfies Record<RemoteTunnelMode, string>,
    tunnelModeHintQuick: "无需 Cloudflare 账号，每次重启会生成新的 trycloudflare.com 临时地址，适合试用与临时接入。",
    tunnelModeHintNamed: "绑定你自己的 Cloudflare Tunnel 固定域名，Token 仅存入系统凭据库，不落盘明文。",
    tunnelStateTitle: "隧道状态",
    tunnelState: {
      stopped: "已停止",
      starting: "正在启动",
      running: "已连接",
      reconnecting: "正在重连",
      error: "连接异常",
    } satisfies Record<RemoteTunnelState, string>,
    tunnelReconnectHint: (attempt: number, sec?: number) =>
      sec ? `第 ${attempt} 次重连 · ${sec} 秒后重试（默认 http2）` : `第 ${attempt} 次重连（默认 http2）`,
    tunnelStart: "启动隧道",
    tunnelStop: "停止隧道",
    tunnelStartedToast: "已启动远程 MCP 与隧道",
    tunnelStoppedToast: "已停止远程 MCP 与隧道",
    cloudflaredTitle: "cloudflared 组件",
    cloudflaredInstalled: (ver: string | undefined, managed: boolean) =>
      `${managed ? "托管副本" : "系统已安装"}${ver ? ` · ${ver}` : ""}`,
    cloudflaredMissing: "尚未检测到 cloudflared，可按需下载托管副本到数据目录。",
    cloudflaredDownload: "下载 cloudflared",
    cloudflaredDownloading: "正在下载…",
    cloudflaredDownloadedToast: "已下载并验证托管 cloudflared",
    namedHostnameLabel: "固定域名（用于公网地址与路由）",
    namedHostnamePlaceholder: "例如 mcp.example.com",
    namedTokenLabel: "Cloudflare Tunnel Token",
    namedTokenPlaceholder: "粘贴来自 Zero Trust 的 Tunnel Token",
    namedTokenConfigured: "Token 已保存在系统凭据库，留空保持不变",
    namedSave: "保存隧道配置",
    namedCancel: "取消",
    namedSavedToast: "已保存 Named Tunnel 配置",
    publicUrlTitle: "MCP 接入地址",
    publicUrlEmpty: "启动隧道后显示公网 MCP 地址",
    advancedFold: "高级连接选项",
    advancedFoldHint: "监听端口与兼容初始化探测（默认关闭）",
    allowUnauthInitTitle: "允许未认证的 initialize 探测",
    allowUnauthInitHint: "仅用于兼容个别网页端在添加连接时发出的无鉴权初始化请求；tools/list 与 tools/call 始终严格鉴权。",
    clientsTitle: "已连接的客户端",
    clientsHint: "逐客户端、逐资源与项目显式授权；支持单客户端撤销或全局吊销并轮换全部令牌。",
    addClient: "连接客户端",
    rotateAll: "吊销并轮换全部令牌",
    rotateAllTitle: "吊销并轮换全部远程令牌？",
    rotateAllDescription: "这会立即作废全部已发放的 OAuth 令牌、静态 Bearer 令牌与活跃会话，并撤销现有客户端授权。需要重新配对才能继续使用。",
    rotateAllConfirm: "立即吊销并轮换",
    rotatedToast: (clients: number, tokens: number) => `已吊销 ${clients} 个客户端、${tokens} 条令牌`,
    noClients: "还没有配对的远程客户端。点击「连接客户端」生成一次性配对码或 Bearer 令牌。",
    preset: {
      claude: "Claude",
      chatgpt: "ChatGPT",
      gemini: "Gemini",
      cursor: "Cursor",
      codex: "Codex",
      orca: "Orca",
      custom: "自定义客户端",
    } satisfies Record<RemoteClientPreset, string>,
    authMethod: {
      "oauth-pkce": "OAuth 2.1 PKCE（推荐）",
      bearer: "Bearer 令牌",
    } satisfies Record<RemoteAuthMethod, string>,
    authMethodShort: {
      "oauth-pkce": "OAuth 2.1",
      bearer: "Bearer",
    } satisfies Record<RemoteAuthMethod, string>,
    returnScope: {
      full: "完整脱敏输出",
      "summary-only": "仅回传摘要与测试结论",
    } satisfies Record<RemoteReturnScope, string>,
    clientRevoked: "已撤销",
    clientGrantSummary: (assets: number, projects: number) => `${assets} 项资源 · ${projects} 个项目`,
    clientCapVerified: (elicitation: boolean) =>
      elicitation ? "已实测 · 支持原生单次确认" : "已实测 · 变更确认将按降级策略处理",
    clientCapUnverified: "尚未试连核实客户端能力",
    clientTest: "试连",
    clientTesting: "试连中…",
    clientTestOk: (name: string, ms: number) => `${name} 已完成握手且通道正常 · ${ms} ms`,
    clientTestPendingHandshake: (name: string, ms: number) =>
      `本机服务与隧道已就绪（${ms} ms），等待「${name}」在远端首次发起 MCP 握手`,
    clientTestTunnelDown: (name: string) => `本机服务正常，但公网隧道未连接，「${name}」暂不可达`,
    clientTestFailed: (name: string) => `${name} 试连失败，请确认远程服务与隧道已启动`,
    clientManage: "管理授权",
    clientRevoke: "撤销",
    clientRevokeTitle: (name: string) => `撤销「${name}」的远程连接？`,
    clientRevokeDescription: "该客户端的全部令牌和活跃会话会立即失效，已配置的远程授权会清空。",
    clientRevokedToast: (name: string) => `已撤销「${name}」`,
    newClientTitle: "连接远程客户端",
    newClientDescription: "新建客户端默认不授权任何资源或项目。配对完成后请在资源行或「管理授权」中逐项开放。",
    newClientName: "客户端名称",
    newClientNamePlaceholder: "例如 Claude 手机端 / Orca 工作台",
    newClientPreset: "客户端类型",
    newClientAuth: "认证方式",
    newClientCreate: "生成连接凭据",
    newClientSecretTitle: "一次性凭据（关闭后不再显示）",
    newClientBearerLabel: "Authorization Bearer 令牌",
    newClientPairingLabel: "OAuth 授权页一次性配对码",
    newClientMcpUrlLabel: "Streamable HTTP MCP 地址",
    newClientOrcaHint: "Orca 与常见远程客户端接入时，请粘贴上方 MCP 地址；若客户端支持 OAuth 2.1 将自动发现 /.well-known/oauth-protected-resource，否则使用 Bearer Header。",
    grantsTitle: (name: string) => `管理「${name}」的远程授权`,
    grantsDescription: "只有在这里显式勾选的资源与项目才会暴露给该客户端；未授权项不会出现在工具列表或概览中。",
    grantsAssetsGroup: "服务器与云平台资源",
    grantsProjectsGroup: "项目与工作区",
    grantsPermRead: "查看信息与记忆",
    grantsPermQuery: "只读查询",
    grantsPermChange: "受控变更",
    grantsPermDangerous: "高危操作（仍需单次确认）",
    grantsPermFuture: "跟随云平台未来新增与私有项",
    grantsPermMeta: "项目资料",
    grantsPermMemory: "共享记忆",
    grantsPermHandoff: "任务交接",
    grantsPermWsRead: "直接读源码",
    grantsPermWsEdit: "直接改代码",
    grantsPermWsExec: "运行构建测试",
    grantsPermDelegate: "允许委派",
    grantsPermDelegateOnly: "仅允许委派",
    grantsConfirmExpansion: "我已核对本次新增或扩大的远程授权范围、资源执行模式与返回范围，确认开放给该客户端。",
    grantsSave: "保存授权",
    grantsSavedToast: (name: string) => `已更新「${name}」的远程授权`,
    rowButtonTip: (clients: string[]) =>
      clients.length > 0 ? `远程 MCP：已授权 ${clients.join("、")}` : "远程 MCP：未授权远程客户端",
    rowDialogTitle: (name: string) => `${name} · 远程 MCP 授权`,
    rowDialogDescription: "此处的远程授权完全独立于本机 Agent 分发。授权范围受该资源的执行档位和统一护栏约束。",
    rowDialogNoClients: "当前没有活跃的远程客户端。请先前往 Agent 页 → 远程接入连接一个客户端。",
    rowDialogModeNote: (mode: string) => `当前执行模式：${mode}。开启远程不会突破只读／确认变更边界。`,
    rowDialogAutoScopeWarn: "该云平台／GitHub 资源处于「自动跟随」模式：若勾选「跟随未来新增与私有项」，后续新出现的仓库或云资源也会向该客户端可见。",
    rowDialogReturnScope: "返回范围",
    rowDialogRevoke: "撤回此资源授权",
    rowDialogSave: "确认并保存",
    rowDialogSavedToast: (client: string, asset: string) => `已更新「${client}」对 ${asset} 的远程授权`,
    rowDialogRevokedToast: (client: string, asset: string) => `已撤回「${client}」对 ${asset} 的远程授权`,
  },

  /** P12c 全局任务执行偏好、已验证执行端与项目执行／远程访问 */
  delegation: {
    sectionTitle: "任务执行",
    prefTitle: "默认执行方式",
    prefHint: "优先级：本次明确指定 > 项目偏好 > 全局偏好 > AI 建议。纯只读查询仍由当前 AI 直接完成。",
    pref: {
      "ask-as-needed": "按需选择",
      "prefer-direct": "优先直接执行",
      "prefer-delegate": "优先委派执行",
    } satisfies Record<ExecutionPreference, string>,
    defaultDeviceTitle: "默认执行设备",
    defaultDeviceNone: "不固定（按当前在线设备）",
    defaultExecutorTitle: "默认执行 Agent",
    defaultExecutorNone: "按任务时选择",
    allowRemoteTitle: "允许远程委派任务",
    allowRemoteHint: "默认关闭。开启后，已授权的远程客户端才能把代码修改等任务派发给下方已启用的执行端。",
    allowRemoteAria: "允许远程委派任务",
    executorsTitle: "已验证执行端",
    executorsHint: "仅检测到 Skill 目录不代表可执行后台任务；需通过启动、查询、取消与范围边界核验后才能启用。",
    redetect: "刷新执行端",
    redetectedToast: (available: number, total: number) => `已检测执行端：${available}/${total} 个可用`,
    capStart: "启动",
    capQuery: "查询",
    capCancel: "取消",
    capResume: "恢复",
    capScope: "范围受限",
    capDiff: "返回 Diff",
    capSummary: "仅摘要",
    unavailable: {
      "binary-missing": "未检测到可执行文件",
      "env-unavailable": "所在运行环境当前不可用",
      "auth-missing": "尚未完成登录鉴权",
      "unsupported-cli": "当前版本不支持后台委派协议",
      "scope-not-enforceable": "未能确认可约束工作区范围",
      disabled: "已手动停用",
      "device-offline": "所在设备离线",
      "experimental-unverified": "实验性调度接口未通过当前版本能力核验",
      "remote-unreachable": "远程执行端尚未核验或当前不可达",
    } satisfies Record<ExecutorUnavailableReason, string>,
    executorEnableAria: (label: string) => `启用执行端 ${label}`,
    remoteTag: "远程",
    experimentalTag: "实验性",
    addRemoteExecutor: "登记远程执行端",
    verifyRemote: "核验",
    verifyingRemote: "核验中…",
    removeRemote: "移除",
    remoteRegisteredToast: (label: string) => `已登记远程执行端「${label}」，可核验连接状态`,
    remoteVerifiedToast: (label: string) => `远程执行端「${label}」核验通过，现可按需启用`,
    remoteVerifyFailedToast: (label: string) => `「${label}」未通过能力核验，仍保持不可用`,
    remoteRemovedToast: (label: string) => `已移除远程执行端「${label}」`,
    remoteDialogTitle: "登记远程执行端",
    remoteDialogDescription: "按设备独立登记远程 Coding Agent 或实验性外部调度器。Hub 在线不等于执行端可用，登记后必须独立核验。",
    remoteDialogDeviceLabel: "设备名称",
    remoteDialogDevicePlaceholder: "例如：香港编译机 / 办公室 Linux 主机",
    remoteDialogAgentLabel: "执行端类型",
    remoteDialogLabelLabel: "显示名称",
    remoteDialogLabelPlaceholder: "例如：Codex · 香港编译机",
    remoteDialogSshLabel: "关联已验证服务器（推荐）",
    remoteDialogSshNone: "不使用 SSH（填写自定义端点）",
    remoteDialogEndpointLabel: "或远程端点地址（HTTPS）",
    remoteDialogEndpointPlaceholder: "https://runner.example.com",
    remoteDialogBinaryLabel: "远端可执行路径（可选）",
    remoteDialogBinaryPlaceholder: "/usr/local/bin/codex",
    remoteDialogSubmit: "登记执行端",
    configSavedToast: "已更新任务执行偏好",
    projectPrefGroup: "执行偏好",
    projectPrefTitle: "项目执行偏好",
    projectPrefFollowGlobal: "跟随全局",
    projectPrefEffective: (label: string, inherited: boolean) =>
      inherited ? `当前生效：跟随全局（${label}）` : `当前生效：项目覆盖（${label}）`,
    projectPrefRestore: "恢复继承",
    projectPrefSavedToast: "已更新项目执行偏好",
    projectPrefRestoredToast: "已恢复跟随全局执行偏好",
    projectRemoteTitle: "开放远程访问此项目",
    projectRemoteHint: "按资料、源码读取、编辑、运行命令与返回范围分别授权。",
    projectDelegateOnlyPausedTitle: "此项目保留着旧版「仅允许委派」限制",
    projectDelegateOnlyPausedHint: "Coding Agent 委派现已暂缓，远程直接读写与运行工作区仍保持禁止。如需开放直接访问，请先解除限制再按需开启。",
    projectDelegateOnlyLift: "解除仅委派限制",
    projectDelegateOnlyLiftedToast: "已解除仅委派限制，远程直接读写开关仍默认关闭",
    projectRemoteMeta: "允许读取项目资料与记忆",
    projectRemoteWsRead: "允许远程直接读取源码",
    projectRemoteWsReadHint: "开放 ws_list_files / ws_read_file / ws_search / ws_git_inspect，自动硬拦截凭据文件与符号链接逃逸。",
    projectRemoteWsEdit: "允许远程直接编辑源码",
    projectRemoteWsEditHint: "开放 ws_edit_file，启用乐观锁冲突保护并留存脱敏 Diff。",
    projectRemoteWsExec: "允许远程运行构建与测试",
    projectRemoteWsExecHint: "开放 ws_exec，复用统一护栏与资源模式审批边界。",
    projectRemoteDelegate: "允许远程委派此项目任务",
    projectRemoteDelegateHint: "允许已授权远程客户端将此项目任务派发给本机已启用的执行端。",
    projectRemoteDelegateOnly: "仅允许委派",
    projectRemoteDelegateOnlyHint: "开启后会自动隐藏并拦截所有直接读写源码与运行工作区工具，只能通过后台委派执行。",
    projectRemoteSummaryOnly: "仅回传摘要与测试结论",
    projectRemoteSummaryOnlyHint: "开启后绝不向发起端返回源码片段、原始命令输出或完整 Diff 内容。",
    projectRemoteSavedToast: "已更新项目远程访问设置",
  },

  /** P13a–b 自托管 Hub、双向同步、离机能力预览、离机 SSH 与云平台官方 API 适配器 */
  hub: {
    statusTitle: "自托管 Hub",
    unpairedHint: "可选择一台已验证 Linux 服务器一键部署，或配对已运行的 cloudlink-hub 实例。",
    deployButton: "一键部署到服务器",
    pairButton: "配对已有 Hub",
    syncNow: "立即同步",
    syncing: "同步中…",
    disconnect: "断开",
    mcpUrlTitle: "Hub MCP 接入地址",
    mcpUrlHint: "电脑在线时自动透传本机工作区与资源；关机后按下方离机能力提供访问。",
    sshKeyTitle: "Hub 专属 SSH 公钥",
    sshKeyHint: "仅在逐台服务器显式开启离机 SSH 时安装到远端 authorized_keys，私钥仅存于 Hub 加密凭据库。",
    connectionState: {
      disconnected: "未连接",
      connecting: "正在连接",
      connected: "已反向挂载（wss://）",
      reconnecting: "正在重连",
      error: "连接异常",
    } satisfies Record<HubConnectionState, string>,
    syncState: {
      idle: "待同步",
      syncing: "同步中",
      synced: "已同步",
      "pending-sync": "待同步",
      conflict: "有冲突待处理",
      error: "同步失败",
    } satisfies Record<HubSyncState, string>,
    statusHint: (syncLabel: string, lastSynced: string | undefined, pendingRev: number) =>
      [
        `同步状态：${syncLabel}`,
        lastSynced ? `最近同步 ${lastSynced}` : "尚未同步",
        pendingRev > 0 ? `${pendingRev} 条撤销待确认` : null,
      ]
        .filter(Boolean)
        .join(" · "),
    pendingRevBanner: (n: number) => `有 ${n} 条客户端撤销或权限收窄尚未收到 Hub 确认回执，将在重连或手动同步后自动补发。`,
    syncedToast: "已与自托管 Hub 完成增量同步",
    disconnectedToast: "已断开自托管 Hub 连接",
    pairedToast: "已配对并连接自托管 Hub",
    deployedToast: (url: string) => `已部署自托管 Hub：${url}`,
    deployTitle: "部署自托管 Hub 到已验证服务器",
    deployDescription: "向选定 Linux 服务器生成最小化无头部署配置（0600 凭据环境文件 + systemd / Docker 加固），配对密钥仅保存在本机凭据库。",
    deployServerLabel: "目标服务器（需已验证连接）",
    deployNoVerifiedServers: "当前没有已验证连接的服务器。请先在「资源」页添加并验证一台 Linux 服务器。",
    deployDomainLabel: "公网域名（可选，留空使用服务器地址）",
    deployDomainPlaceholder: "例如 hub.example.com",
    deployTlsLabel: "TLS 接入方式",
    tlsMode: {
      acme: "自动 TLS（ACME HTTP-01）",
      tunnel: "cloudflared 隧道（免暴露端口）",
      "reverse-proxy": "已有反向代理（Nginx / Caddy / 1Panel）",
    } satisfies Record<HubTlsMode, string>,
    deployModeLabel: "部署形态",
    deployMode: {
      "systemd-binary": "单二进制 + systemd（推荐，低内存）",
      docker: "Docker Compose",
    } satisfies Record<HubDeployMode, string>,
    deployPortLabel: "本机监听端口",
    deployTunnelTokenLabel: "Named Tunnel Token（可选，留空使用 Quick 临时隧道）",
    deploySubmit: "开始部署",
    deploying: "正在部署…",
    pairTitle: "配对已有自托管 Hub",
    pairDescription: "输入已运行的 cloudlink-hub 地址与共享配对密钥，建立双向认证 wss:// 反向挂载。",
    pairUrlLabel: "Hub 地址（HTTPS）",
    pairUrlPlaceholder: "https://hub.example.com",
    pairSecretLabel: "共享配对密钥（至少 16 位）",
    pairSecretPlaceholder: "粘贴 CLOUDLINK_HUB_PAIRING_SECRET",
    pairSubmit: "验证并配对",
    pairing: "正在配对…",
    previewFoldTitle: "电脑关机后的可用能力预览",
    previewSummary: (offline: number, desktopOnly: number, unavailable: number) =>
      `关机后可用 ${offline} 项 · ${desktopOnly} 项需要电脑在线${unavailable > 0 ? ` · ${unavailable} 项未启用离机` : ""}`,
    previewEmpty: "暂无已配置的服务器、云平台或工作区。",
    previewKind: {
      vps: "服务器",
      cli: "云平台",
      workspace: "工作区",
      executor: "执行端",
    } satisfies Record<OfflineResourceKind, string>,
    previewStatus: {
      "available-offline": "关机后可用",
      "requires-desktop": "需要电脑在线",
      "pending-sync": "等待同步",
      unavailable: "未启用离机",
    } satisfies Record<OfflineCapabilityStatus, string>,
    previewReason: {
      "hub-ssh-ready": "已安装 Hub 专属 ed25519 公钥，关机后可直接 SSH 查询与受控变更",
      "cloud-api-ready": "已通过官方 REST API 核验，关机后按当前授权范围执行",
      "remote-executor-ready": "远程执行端已独立核验并启用，关机后可直接委派",
      "desktop-workspace-only": "本机工作区目录仅在电脑在线时经 wss:// 透传",
      "desktop-executor-only": "本机执行端仅在电脑在线时可用",
      "ssh-offline-disabled": "未启用离机 SSH（不会自动复制本机私钥或密码）",
      "cloud-api-unconfigured": "尚未配置离机官方 API 凭据（本机 CLI 仅在线可用）",
      "cloud-credential-invalid": "离机 API 凭据无效或已过期，请更新并重新核验",
      "cloud-identity-mismatch": "离机 API 凭据对应账号与资源绑定身份不符",
      "revocation-pending": "存在待同步的撤销指令，等待 Hub 确认",
      "sync-pending": "配置尚未同步到 Hub",
      "hub-disconnected": "尚未配对或已断开自托管 Hub",
      "executor-unverified": "远程执行端尚未通过独立能力核验",
    } satisfies Record<OfflineReasonId, string>,
    sshEnable: "启用离机 SSH",
    sshRevoke: "撤回 Hub 公钥",
    sshEnabledToast: (name: string) => `已为「${name}」安装 Hub 专属公钥，关机后可用`,
    sshRevokedToast: (name: string) => `已从「${name}」撤回 Hub 专属公钥`,
    cloudConfigure: "配置离机 API",
    cloudManage: "离机 API",
    cloudVerify: "核验凭据",
    cloudVerifying: "核验中…",
    cloudStatus: {
      unconfigured: "未配置",
      verified: "已核验",
      invalid: "凭据无效",
      expired: "已过期",
      "identity-mismatch": "账号不匹配",
      unreachable: "端点不可达",
    } satisfies Record<CloudOfflineCredentialStatus, string>,
    cloudDialogTitle: (name: string) => `${name} · 离机官方 API 配置`,
    cloudDialogBearerHint: "使用官方最小权限 API Token（单行凭据），仅保存在受保护凭据库与 Hub 加密凭据文件，绝不落盘 SQLite，并严格复用当前资源范围与红线。",
    cloudDialogOciHint: "Oracle Cloud 离机 API 需要专用签名身份材料（Tenancy OCID、User OCID、Fingerprint、Region 与 API 私钥 PEM），以 RSA-SHA256 签名请求。",
    cloudEnableLabel: "启用离机官方 API 访问",
    cloudTokenLabel: "官方 API Token",
    cloudTokenPlaceholder: "粘贴最小权限 API Token",
    cloudTokenConfigured: "凭据已保存在受保护凭据库，留空保持不变",
    cloudOciTenancyLabel: "Tenancy OCID",
    cloudOciUserLabel: "User OCID",
    cloudOciFingerprintLabel: "Key Fingerprint",
    cloudOciRegionLabel: "Region",
    cloudOciKeyLabel: "API 私钥（PEM）",
    cloudOciKeyPlaceholder: "-----BEGIN PRIVATE KEY-----",
    cloudSave: "保存配置",
    cloudSaveAndVerify: "保存并核验",
    cloudSavedToast: (name: string) => `已保存「${name}」离机 API 配置`,
    cloudVerifiedToast: (name: string, id?: string) =>
      id ? `「${name}」离机 API 核验通过（${id}）` : `「${name}」离机 API 核验通过`,
    cloudVerifyFailedToast: (name: string, status: string) => `「${name}」离机 API 核验未通过：${status}`,
    conflictGroupTitle: "并发同步冲突",
    conflictEntity: {
      memory: "共享记忆",
      task: "任务交接",
      handoff: "交接快照",
      project: "项目",
    } satisfies Record<HubSyncEntityKind, string>,
    conflictHint: (localRev: number, remoteRev: number) =>
      `本机 v${localRev} 与 Hub v${remoteRev} 并发修改，双方内容均已保留`,
    conflictKeepLocal: "保留本机",
    conflictKeepRemote: "采用 Hub",
    conflictKeepBoth: "保留两版",
    conflictResolution: {
      "keep-local": "已保留本机版本",
      "keep-remote": "已采用 Hub 版本",
      "keep-both": "已保留两个版本",
    } satisfies Record<HubConflictResolution, string>,
  },

  /** P11c 分层共享记忆（PRD §3.5、§3.6、F-312、§8.8.3） */
  memory: {
    sectionTitle: "共享记忆",
    projectSectionTitle: "项目记忆",
    assetSectionTitle: "共享记忆",
    addButton: "记录记忆",
    maintainButton: "整理检查",
    scopeFilterLabel: "按记忆范围筛选",
    scope: {
      all: "全部",
      global: "全局",
      asset: "资源",
      project: "项目",
    } satisfies Record<"all" | MemoryScope, string>,
    kind: {
      "user-convention": "用户约定",
      "verified-fact": "验证事实",
      experience: "运维经验",
      inferred: "待核实推断",
    } satisfies Record<MemoryKind, string>,
    status: {
      active: "有效",
      "possibly-stale": "可能过期",
      conflicted: "存在冲突",
      archived: "已归档",
    } satisfies Record<MemoryStatus, string>,
    source: {
      user: "用户",
      agent: "Agent",
      "migration-asset-notes": "历史备注迁移",
      "migration-inbox": "旧笔记并入",
      "l1-maintenance": "自动维护",
      "l2-organize": "整理归并",
    } satisfies Record<MemorySource, string>,
    staleReason: {
      "service-missing": (p) => `探测中未再见到服务 \`${v(p, "service")}\`，请重新核实`,
      "asset-missing": () => "关联的资源已删除，请确认是否保留或清理",
      "project-missing": () => "关联的项目已删除，请确认是否保留或清理",
      "conflict-detected": () => "与已有用户约定或记录存在冲突，双方均已保留",
    } satisfies Record<MemoryStaleReasonId, Msg>,
    organizeTitle: "建议整理共享记忆",
    organizeReason: {
      "index-near-line-limit": "索引接近 200 行上限",
      "index-near-byte-limit": "索引接近 20 KB 预算",
      "writes-since-organize": "距上次整理已有多条更新",
      "conflicts-present": "存在待核实的冲突条目",
      "stale-entries-present": "存在可能过期的条目",
      "duplicates-suspected": "同类主题条目较多，可合并去重",
    } satisfies Record<MemoryOrganizeReasonId, string>,
    organizeCopyPrompt: "复制整理提示",
    organizeMarkDone: "标记已整理",
    organizeCopied: "已复制整理提示，可直接发给当前对话中的 Agent 整理",
    organizeMarked: "已记录整理完成并刷新索引",
    maintainedToast: "已完成过期与归档检查",
    indexBudget: (lines: number, lineLimit: number, bytes: number, byteLimit: number) =>
      `索引 ${lines}/${lineLimit} 行 · ${(bytes / 1024).toFixed(1)}/${Math.round(byteLimit / 1024)} KB`,
    legacyFoldTitle: "待核对的旧笔记",
    legacyFoldHint: (n: number) => `${n} 条来自旧收件箱，核对并入后即进入共享记忆（免重新编译 Skill）`,
    legacyPromote: "并入共享记忆",
    legacyPromoted: (alias: string) => `已并入 ${alias} 的共享记忆`,
    empty: "还没有共享记忆。Agent 发现的稳定经验或你记录的约定会出现在这里，按授权范围自动共享。",
    emptyFiltered: "当前范围下没有共享记忆。",
    emptyProject: "还没有项目级记忆。可记录部署链路、发版口径或常见坑。",
    emptyAsset: "还没有这项资源的共享记忆。",
    honestNote: "共享记忆按当前授权范围提供，写入前自动检查密钥与指令注入，更新免重新编译 Skill。",
    editAction: "编辑",
    revisionsAction: "历史",
    deleteAction: "删除",
    revertAction: "回退到此版",
    evidencePrefix: (text: string) => `依据：${text}`,
    verifiedTag: "已核实",
    conflictTag: "有冲突",
    globalTarget: "全局",
    editorCreateTitle: "记录共享记忆",
    editorEditTitle: "编辑共享记忆",
    editorDescription: "保存前会自动检查密钥和指令注入；每次修改都会保留不可变历史修订，且不会重新编译 Skill。",
    fieldScope: "范围",
    fieldAsset: "所属资源",
    fieldProject: "所属项目",
    fieldKind: "类型",
    fieldTitle: "标题",
    fieldTitlePlaceholder: "例如：OpenResty 变更前先执行 nginx -t",
    fieldTopic: "主题标识（可选）",
    fieldTopicPlaceholder: "例如：deploy、conventions",
    fieldContent: "内容",
    fieldContentPlaceholder: "写清楚客观事实、步骤或约定，不要填写密码、令牌或 IP 地址",
    fieldEvidence: "核实依据（可选）",
    fieldEvidencePlaceholder: "例如：通过只读命令核实",
    resolveConflictLabel: "保存时清除这条记忆的冲突标记",
    saveSubmit: "保存记忆",
    saving: "正在保存…",
    syncPending: "已保存，Markdown 文件和索引待同步。可通过整理检查重试。",
    savedToast: (title: string) => `已保存记忆「${title}」`,
    revertedToast: (title: string, rev: number) => `已回退「${title}」并生成 v${rev}，原修订已保留`,
    deletedToast: (title: string) => `已删除记忆「${title}」`,
    deleteTitle: (title: string) => `删除共享记忆「${title}」？`,
    deleteDescription: "会从共享记忆索引中移除这条记录，但不影响任何资源配置或已分发的 Skill。",
    revisionsTitle: (title: string) => `修订历史 · ${title}`,
    revisionsDescription: "每次修改和回退都会生成新的不可变修订，旧版本始终可回看。",
    revisionCurrent: "当前版本",
    revisionRevertedFrom: (rev: number) => `回退自 v${rev}`,
    revisionsEmpty: "暂无历史修订。",
    openInActivity: "管理全部记忆",
  },

  activityView: {
    kindFilter: "按类型筛选",
    assetFilter: "按资源筛选",
    allKinds: "全部类型",
    allAssets: "全部资源",
    loadMore: "加载更多",
    loading: "正在加载活动",
    today: "今天",
    yesterday: "昨天",
    emptyTitle: "还没有活动记录",
    emptyDescription: "测试连接、探测、同步、档位切换、备份和更新的记录会按天出现在这里。",
    noMatch: "没有符合筛选条件的记录",
    clearFilter: "清除筛选",
    failed: "失败",
    /** 底部说明：「这里只记 CloudLink 自己做的事。Agent 执行了什么命令，在[动态]里看。」 */
    footLead: "这里只记 CloudLink 自己做的事。Agent 执行了什么命令，在",
    footTail: "里看。",
  },

  /** 检测更新（F-406，PRD 6.15）。在后台下好才出现，提醒用中性色；按钮只写「更新」，版本号在读屏名称、悬停提示和对话框里 */
  update: {
    reminder: "更新",
    reminderLabel: (version: string) => `有新版本 ${version}，查看并更新`,
    failedLabel: (version: string) => `${version} 下载失败，查看详情`,
    installingLabel: "正在安装更新",
    announce: (version: string) => `有新版本 ${version}`,
    command: (version: string) => `重启以更新到 ${version}`,
    title: (version: string) => `新版本 ${version}`,
    description: (current: string, date: string | null) =>
      date ? `当前版本 ${current} · 发布于 ${date}` : `当前版本 ${current}`,
    noNotes: "这个版本没有附带更新说明。",
    restartHint:
      "安装时 CloudLink 会关闭并重新打开。交接期间执行入口会等待检查就绪。更新后不会自动执行旧请求，已分发的 Skill 会保留。",
    later: "稍后",
    install: "重启以更新",
    installing: "正在安装",
    retry: "重试",
    progress: (downloaded: string, total: string | null) =>
      total ? `已下载 ${downloaded} / ${total}` : `已下载 ${downloaded}`,
    downloadingHint: "正在后台下载，下好后就可以重启更新。",
    installingHint: "正在安装。CloudLink 即将关闭并重新打开。",
    /** 设置里「自动下载更新」下面的状态 */
    settingsDownloading: (version: string, percent: number | null) =>
      percent === null ? `正在下载 ${version}…` : `正在下载 ${version}… ${percent}%`,
    settingsReady: (version: string) => `${version} 已下载好，重启即可更新`,
    failed: "更新失败",
    wait: {
      connection: (name: string) => `正在测试 ${name} 的连接，结束后再安装`,
      probe: (name: string) => `正在探测 ${name}，结束后再安装`,
      cli: (name: string) => `正在检测 ${name} CLI，结束后再安装`,
      publish: () => "正在发布 Skill，结束后再安装",
    } satisfies Record<UpdateTask, (name: string) => string>,
  },

  toast: { undo: "撤销" },
}

/** 把 ipc 错误映射成一句可读的中文 */
export function ipcErrorText(id: IpcErrorId, params?: Params): string {
  return copy.ipcError[id](params)
}

/** 安装更新要等的任务（F-406 AC4）：界面自己判断的和后端 update-busy 返回的用同一句。CLI 的 name 是 provider */
export function updateWaitText(task: UpdateTask, name?: string): string {
  const shown =
    task === "cli"
      ? (copy.cli.name[name as CliProvider] ?? name ?? "…")
      : (name ?? "…")
  return (copy.update.wait[task] ?? copy.update.wait.publish)(shown)
}
