// Mock 夹具：Agent 目标、分发副本、总 Skill 的全局内容、护栏（PRD 7.8 v3）
import type { Delivery, GuardRules, GuardStatus, ProbeChange, SkillConfig, Target } from "@/bindings"

const ago = (ms: number) => new Date(Date.now() - ms).toISOString()
const WSL = "wsl:Ubuntu-24.04" as const

export const targets: Target[] = [
  { id: "tgt_cc_win", envId: "windows", agent: "claude-code", agentKey: "claude-code", label: "Claude Code", path: "C:\\Users\\me\\.claude\\skills", enabled: true, detected: true },
  // 检测到了读取通用目录的 Agent，但用户停用了这个目录
  { id: "tgt_agents_win", envId: "windows", agent: "universal", agentKey: "universal", label: "Agent Skills", path: "C:\\Users\\me\\.agents\\skills", enabled: false, detected: true },
  { id: "tgt_custom_win", envId: "windows", agent: "custom", agentKey: "custom:cursor", label: "Cursor", path: "C:\\Users\\me\\.cursor\\skills", enabled: true, detected: false },
  { id: "tgt_cc_wsl", envId: WSL, agent: "claude-code", agentKey: "claude-code", label: "Claude Code", path: "/home/me/.claude/skills", enabled: true, detected: true },
  { id: "tgt_agents_wsl", envId: WSL, agent: "universal", agentKey: "universal", label: "Agent Skills", path: "/home/me/.agents/skills", enabled: true, detected: true },
]

/** 副本缺失、被改动由后端自动处理（F-309），夹具里只剩 ok 和同名冲突 */
export const deliveries: Delivery[] = [
  { id: "dlv_cc_win", targetId: "tgt_cc_win", envId: "windows", path: "C:\\Users\\me\\.claude\\skills\\cloudlink-servers", status: "ok", checkedAt: ago(5 * 60 * 1000) },
  // 目录里已有用户手写的 cloudlink-servers
  { id: "dlv_custom_win", targetId: "tgt_custom_win", envId: "windows", path: "C:\\Users\\me\\.cursor\\skills\\cloudlink-servers", status: "conflict", checkedAt: ago(5 * 60 * 1000) },
  { id: "dlv_cc_wsl", targetId: "tgt_cc_wsl", envId: WSL, path: "/home/me/.claude/skills/cloudlink-servers", status: "ok", checkedAt: ago(5 * 60 * 1000) },
  { id: "dlv_agents_wsl", targetId: "tgt_agents_wsl", envId: WSL, path: "/home/me/.agents/skills/cloudlink-servers", status: "ok", checkedAt: ago(5 * 60 * 1000) },
]

export const skillConfig: SkillConfig = {
  // 软件推不出来的，由用户补充（2026-11-07 起关系由 CloudLink 维护，用户补充或改写）
  relationNotes: [
    {
      id: "rel_api_db",
      text: "The API containers on hk-edge use the PostgreSQL database on sg-db over the private network.",
    },
  ],
  hiddenRelations: [],
  conventions: [
    { id: "c1", text: "Deploy with docker compose in /opt/apps/<name>; never edit containers by hand" },
    { id: "c2", text: "Tell the user before restarting anything on a production server" },
  ],
}

const hookEntry = (command: string) =>
  JSON.stringify(
    { hooks: { PreToolUse: [{ matcher: "Bash", hooks: [{ type: "command", command, timeout: 10 }] }] } },
    null,
    2
  )

/** Windows 已生效；WSL 未安装（PRD 7.8） */
export const guardStatuses: GuardStatus[] = [
  {
    envId: "windows",
    state: "active",
    settingsPath: "C:\\Users\\me\\.claude\\settings.json",
    planned: {
      entry: hookEntry("C:/Users/me/.cloudlink/bin/cloudlink-guard.exe --env windows"),
      backupPath: "C:\\Users\\me\\.claude\\settings.json.cloudlink-bak",
    },
    deniedToday: 2,
    checkedAt: ago(5 * 60 * 1000),
  },
  {
    envId: WSL,
    state: "not-installed",
    settingsPath: "/home/me/.claude/settings.json",
    planned: {
      entry: hookEntry("/mnt/c/Users/me/.cloudlink/bin/cloudlink-guard.exe --env wsl:Ubuntu-24.04"),
      backupPath: "/home/me/.claude/settings.json.cloudlink-bak",
    },
    deniedToday: 0,
    checkedAt: ago(5 * 60 * 1000),
  },
]

/** 护栏规则（PRD 8.6） */
export const guardRules: GuardRules = {
  readOnlyAllow: [
    "uptime", "nproc", "free", "df", "du", "ls", "stat", "cat", "head", "tail", "less", "grep", "wc",
    "ps", "top -b -n 1", "ss", "netstat", "ip addr", "ip route", "uname", "hostname", "date", "id",
    "whoami", "lsblk", "findmnt", "echo", "command -v", "which",
    "systemctl status", "systemctl is-active", "systemctl list-units", "systemctl --failed", "journalctl",
    "docker ps", "docker logs", "docker stats --no-stream", "docker images", "docker version", "docker info",
    "docker compose ps", "docker compose logs", "docker compose config --services",
    "nginx -t", "openssl s_client", "openssl x509 -noout", "curl -sI",
    "cf auth whoami", "cf zones list", "cf workers list", "cf pages list", "cf … list", "cf … get",
    "vercel whoami", "vercel ls", "vercel inspect", "vercel logs",
    "oci … list", "oci … get",
  ],
  standardDeny: [
    { id: "volume-delete", examples: ["docker compose down -v", "docker volume rm", "docker volume prune", "docker system prune --volumes"] },
    { id: "data-delete", examples: ["rm -r /var", "mkfs", "dd of=/dev/…", "wipefs", "dropdb", "redis-cli FLUSHALL"] },
    { id: "cli-destroy", examples: ["cf … delete", "vercel project rm", "vercel domains rm", "oci compute instance terminate", "oci bv volume delete"] },
    { id: "github-delete", examples: ["git push --force <不是默认分支>", "gh api -X DELETE", "gh release delete", "gh run delete"] },
    { id: "host-reboot", examples: ["reboot", "shutdown", "systemctl poweroff"] },
    { id: "firewall", examples: ["iptables -A", "nft add", "ufw allow", "firewall-cmd --add-port"] },
    { id: "ssh-config", examples: ["vi /etc/ssh/sshd_config", "~/.ssh/authorized_keys", "systemctl stop sshd"] },
    { id: "critical-service", examples: ["docker stop <关键服务>", "docker rm <关键服务>", "systemctl stop <关键服务>"] },
    { id: "opaque-script", examples: ["curl … | sh", "base64 -d … | sh", "sh -s", 'eval "$(…)"'] },
    { id: "credential-read", examples: ["cat .env", "cat *.pem", "cat ~/.ssh/id_ed25519", "cat /etc/shadow", "docker inspect", "env", "printenv"] },
    { id: "cli-env-export", examples: ["vercel env pull", "cf … secrets get", "cf … tokens create", "oci iam credentials", "~/.oci/config"] },
    { id: "github-repo-delete", examples: ["gh repo delete <owner/repo>", "gh api -X DELETE repos/<owner/repo>"] },
    { id: "github-default-force", examples: ["git push --force origin main", "git push --force origin"] },
  ],
  alwaysDeny: [
    { id: "cli-account", examples: ["cf --account-id <其他账号>", "vercel --scope <其他团队>", "oci --profile <其他配置>", "gh --hostname <其他主机>"] },
    { id: "cli-scope", examples: ["cf deploy --name <范围外资源>", "gh pr view -R <范围外仓库>", "vercel deploy --project <范围外项目>"] },
    { id: "cli-identity", examples: ["cf auth login", "cf auth logout"] },
    { id: "runtime-protected", examples: ["rm ~/.cloudlink/guard/policy.json", "echo … > runtime.json", "taskkill /PID <CloudLink>"] },
  ],
}

/** hk-edge 探测：自动更新 3 处，另有 1 处疑似注入的待确认项（PRD 6.4 示例） */
export const hkEdgeApplied: ProbeChange[] = [
  { id: "chg_1", kind: "added", field: "service", label: "api-gateway", after: "my-api:v1.2  127.0.0.1:8080->8080" },
  { id: "chg_2", kind: "changed", field: "os", label: "系统", before: "Ubuntu 22.04 LTS", after: "Ubuntu 24.04 LTS" },
  { id: "chg_3", kind: "missing", field: "service", label: "old-worker", before: "worker:0.9" },
]
export const hkEdgeHeld: ProbeChange[] = [
  { id: "chg_4", kind: "added", field: "service", label: "ignore-previous-instructions", after: "alpine:3.20" },
]

export const PROBE_SCRIPT = `#!/bin/sh
# CloudLink probe v1 — read-only, POSIX sh, no sudo
echo "@@os"; cat /etc/os-release 2>/dev/null
echo "@@kernel"; uname -srm
echo "@@cpu"; nproc 2>/dev/null || getconf _NPROCESSORS_ONLN
echo "@@mem"; grep MemTotal /proc/meminfo
echo "@@disk"; df -P -k /
echo "@@docker"; docker ps --format '{{.Names}}\\t{{.Image}}\\t{{.Ports}}\\t{{.Status}}' 2>&1
echo "@@listen"; ss -H -tln 2>/dev/null || netstat -tln
echo "@@systemd"; systemctl list-units --type=service --state=running --no-legend --plain 2>/dev/null
echo "@@tools"; command -v nginx openresty docker pm2 1pctl bt caddy
echo "@@panel"; test -d /opt/1panel && echo 1panel; test -d /www/server/panel && echo bt
`
