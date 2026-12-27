import { describe, expect, it } from "vitest"

import type { ServerAsset } from "@/bindings"
import { assets, WSL } from "@/mocks/fixtures"
import { keyHostPath, sshDirectCommand } from "./paths"

const hkEdge = () => structuredClone(assets.find((a): a is ServerAsset => a.type === "vps" && a.id === "ast_hk_edge")!)
const sgDb = () => structuredClone(assets.find((a): a is ServerAsset => a.type === "vps" && a.id === "ast_sg_db")!)
const devBox = () => structuredClone(assets.find((a): a is ServerAsset => a.type === "vps" && a.id === "ast_dev_box")!)

describe("P18 私钥宿主机路径解析（keyHostPath）", () => {
  it("解析 Windows 绝对路径、UNC 与波浪线家目录", () => {
    expect(keyHostPath("C:\\Users\\me\\.ssh\\cloudlink_hk-edge", "windows")).toBe(
      "C:\\Users\\me\\.ssh\\cloudlink_hk-edge"
    )
    expect(keyHostPath("~/.ssh/cloudlink_hk-edge", "windows", "C:\\Users\\me")).toBe(
      "C:\\Users\\me\\.ssh\\cloudlink_hk-edge"
    )
    expect(keyHostPath("\\\\server\\share\\id_ed25519", "windows")).toBe("\\\\server\\share\\id_ed25519")
  })

  it("解析 WSL 原生路径与 /mnt/ 挂载路径为 Windows 可定位路径", () => {
    expect(keyHostPath("/home/me/.ssh/cloudlink_hk-edge", WSL)).toBe(
      "\\\\wsl.localhost\\Ubuntu-24.04\\home\\me\\.ssh\\cloudlink_hk-edge"
    )
    expect(keyHostPath("~/.ssh/cloudlink_hk-edge", WSL, "/home/me")).toBe(
      "\\\\wsl.localhost\\Ubuntu-24.04\\home\\me\\.ssh\\cloudlink_hk-edge"
    )
    expect(keyHostPath("/mnt/d/keys/id_ed25519", WSL)).toBe("D:\\keys\\id_ed25519")
  })

  it("拒绝相对路径、路径穿越、控制字符与非法发行版名", () => {
    expect(keyHostPath("", "windows")).toBeNull()
    expect(keyHostPath("relative/id_ed25519", "windows")).toBeNull()
    expect(keyHostPath("C:\\Users\\me\\..\\secret", "windows")).toBeNull()
    expect(keyHostPath("/home/me/../../etc/passwd", WSL)).toBeNull()
    expect(keyHostPath("/home/me/.ssh/key\n", WSL)).toBeNull()
    expect(keyHostPath("/home/me/.ssh/key", "wsl:../evil")).toBeNull()
    expect(keyHostPath("~/.ssh/key", WSL)).toBeNull()
  })
})

describe("P18 复制 SSH 命令（sshDirectCommand）", () => {
  it("托管私钥且存在 Windows 密钥时拼出独立 -i 直连命令", () => {
    const server = hkEdge()
    expect(sshDirectCommand(server)).toBe('ssh -i "C:\\Users\\me\\.ssh\\id_ed25519" root@203.0.113.10')

    server.connection.port = 2222
    expect(sshDirectCommand(server)).toBe('ssh -i "C:\\Users\\me\\.ssh\\id_ed25519" -p 2222 root@203.0.113.10')
  })

  it("非密钥、缺少 Windows 密钥或导入主机回退为 ssh <alias>", () => {
    expect(sshDirectCommand(sgDb())).toBe("ssh sg-db")
    expect(sshDirectCommand(devBox())).toBe("ssh dev-box")

    const wslOnly = hkEdge()
    wslOnly.connection.auth!.identityFile = { [WSL]: "/home/me/.ssh/id_ed25519" }
    expect(sshDirectCommand(wslOnly)).toBe("ssh hk-edge")
  })
})
