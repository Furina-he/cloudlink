// 路径换算（PRD 3.5、6.5）：编译目录位置、Windows 与 WSL 路径
import type { EnvId, ServerAsset } from "@/bindings"

/** 一份总 Skill 的编译目录：~/.cloudlink/compiled/<环境>/<Agent>/cloudlink-servers，WSL 写成 wsl-<发行版>（3.5） */
export function compiledDir(dataDir: string, envId: EnvId, agentKey: string): string {
  const env = envId === "windows" ? "windows" : envId.replace(":", "-")
  return `${dataDir}\\compiled\\${env}\\${agentKey.replace(":", "-")}\\cloudlink-servers`
}

/** 详情文件路径：别名转小写，非法字符换成连字符（5.3）。重名时的 -2 后缀以编译结果为准 */
export function detailFileOf(alias: string): string {
  return `references/${alias.toLowerCase().replace(/[^a-z0-9-]/g, "-")}.md`
}

/** 每份总 Skill 都带的两份固定参考文件：等待与超时的处理、巡检清单（5.3） */
export const isBundledReference = (path: string) => path === "references/execution.md" || path === "references/health-check.md"

/** 文件选择器返回的 \\wsl.localhost\<发行版>\… 换成 WSL 里的路径；其他路径原样返回 */
export function toEnvPath(path: string, envId: EnvId): string {
  if (!envId.startsWith("wsl:")) return path
  const m = /^\\\\wsl(?:\$|\.localhost)\\[^\\]+(\\.*)$/i.exec(path)
  return m ? m[1].replace(/\\/g, "/") : path
}

/** WSL 中位于 /mnt/ 下的私钥：ssh 会因为权限过宽拒绝使用（F-108） */
export const isUnderMnt = (path: string) => /^\/mnt\/[a-z]\//i.test(path.trim())

/** WSL 里的 /mnt/c/… 换回 Windows 路径（「复制到 WSL」的源文件）；不在 /mnt/ 下返回 null */
export function mntToWindows(path: string): string | null {
  const m = /^\/mnt\/([a-z])\/(.*)$/i.exec(path.trim())
  return m ? `${m[1].toUpperCase()}:\\${m[2].replace(/\//g, "\\")}` : null
}

// eslint-disable-next-line no-control-regex
const HAS_CONTROL_CHAR = /[\x00-\x1f\x7f]/
const VALID_WSL_DISTRO = /^[A-Za-z0-9._-]+$/

/**
 * P18：将各运行环境的私钥路径安全解析为 Windows 宿主机可在资源管理器中定位的路径；
 * 含控制字符、路径穿越（..）或无可用宿主机路径时返回 null（调用方隐藏定位按钮）。
 */
export function keyHostPath(path: string, envId: EnvId, envHome?: string): string | null {
  if (HAS_CONTROL_CHAR.test(path)) return null
  let raw = path.trim()
  if (!raw) return null
  if (envId === "windows") {
    if ((raw.startsWith("~/") || raw.startsWith("~\\")) && envHome?.trim()) {
      raw = `${envHome.trim().replace(/[\\/]+$/, "")}\\${raw.slice(2)}`
    }
    const normalized = raw.replace(/\//g, "\\")
    if (!(/^[A-Za-z]:\\/.test(normalized) || /^\\\\[^\\]+\\[^\\]+/.test(normalized))) return null
    if (normalized.split("\\").includes("..")) return null
    return normalized
  }
  if (envId.startsWith("wsl:")) {
    const distro = envId.slice(4)
    if (!distro || !VALID_WSL_DISTRO.test(distro)) return null
    if (raw.startsWith("~/") && envHome?.trim()) {
      raw = `${envHome.trim().replace(/\/+$/, "")}/${raw.slice(2)}`
    }
    if (raw.includes("\\") || raw.includes(":")) return null
    if (raw.split("/").includes("..")) return null
    if (isUnderMnt(raw)) return mntToWindows(raw)
    if (!raw.startsWith("/")) return null
    const rel = raw.replace(/^\/+/, "").replace(/\//g, "\\")
    return rel ? `\\\\wsl.localhost\\${distro}\\${rel}` : null
  }
  return null
}

/** P18：生成详情页「复制 SSH 命令」文本；优先带 Windows 私钥的独立直连命令，否则回退 `ssh <alias>` */
export function sshDirectCommand(asset: ServerAsset): string {
  const c = asset.connection
  const winKey = c.auth?.identityFile.windows?.trim()
  if (c.source === "managed" && c.auth?.method === "key" && winKey && c.host && c.user) {
    const portArg = c.port && c.port !== 22 ? ` -p ${c.port}` : ""
    return `ssh -i "${winKey}"${portArg} ${c.user}@${c.host}`
  }
  return `ssh ${c.sshAlias}`
}
