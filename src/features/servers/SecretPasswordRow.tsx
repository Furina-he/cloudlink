// P18（F-108 AC3）：详情「连接信息」内的脱敏密码行。
// 默认显示固定 8 点掩码，绝不预取明文进全局 Store；按需经桌面私有 IPC 读取，15 秒自动重遮，复制后 30 秒尽力清剪贴板。
import { CopyIcon, EyeIcon, EyeOffIcon } from "lucide-react"
import { useCallback, useEffect, useRef, useState } from "react"

import { PrefRow } from "@/components/app/SettingsList"
import { Button } from "@/components/ui/button"
import { toast } from "@/components/ui/toast"
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip"
import { copy } from "@/lib/copy"
import { ipc } from "@/lib/ipc"
import { cn } from "@/lib/utils"
import { useAssetStore } from "@/stores/assets"
import { toastError } from "./actions"

export const PASSWORD_MASK = "••••••••"
export const PASSWORD_REVEAL_MS = 15_000
export const PASSWORD_CLIPBOARD_CLEAR_MS = 30_000

let clipboardTimer: number | null = null

function scheduleClipboardClear(copied: string) {
  if (clipboardTimer !== null) window.clearTimeout(clipboardTimer)
  let expected: string | null = copied
  clipboardTimer = window.setTimeout(() => {
    clipboardTimer = null
    const target = expected
    expected = null
    if (!target || !navigator.clipboard?.readText || !navigator.clipboard?.writeText) return
    void navigator.clipboard
      .readText()
      .then((current) => (current === target ? navigator.clipboard.writeText("") : undefined))
      .catch(() => undefined)
  }, PASSWORD_CLIPBOARD_CLEAR_MS)
}

export function clearPasswordClipboardTimer() {
  if (clipboardTimer !== null) {
    window.clearTimeout(clipboardTimer)
    clipboardTimer = null
  }
}

export function SecretPasswordRow({ assetId }: { assetId: string }) {
  const [revealed, setRevealed] = useState<string | null>(null)
  const [loading, setLoading] = useState(false)
  const revealTimer = useRef<number | null>(null)
  const generation = useRef(0)

  const clearRevealed = useCallback(() => {
    generation.current += 1
    if (revealTimer.current !== null) {
      window.clearTimeout(revealTimer.current)
      revealTimer.current = null
    }
    setRevealed(null)
    setLoading(false)
  }, [])

  // 卸载或切换服务器时立即取消 15 秒计时器并丢弃在途读取结果
  useEffect(
    () => () => {
      generation.current += 1
      if (revealTimer.current !== null) {
        window.clearTimeout(revealTimer.current)
        revealTimer.current = null
      }
    },
    []
  )

  const fetchPassword = async (): Promise<{ value: string | null; stale: boolean } | null> => {
    const gen = ++generation.current
    setLoading(true)
    try {
      const value = await ipc.getSavedPassword(assetId)
      if (generation.current !== gen) return { value: null, stale: true }
      if (value === null) {
        toast.add({ title: copy.detail.passwordMissing, type: "warning" })
        void useAssetStore.getState().refresh().catch(() => undefined)
        return { value: null, stale: false }
      }
      return { value, stale: false }
    } catch (e) {
      if (generation.current === gen) toastError(e)
      return null
    } finally {
      if (generation.current === gen) setLoading(false)
    }
  }

  const toggleReveal = async () => {
    if (revealed !== null) {
      clearRevealed()
      return
    }
    if (loading) return
    const result = await fetchPassword()
    if (!result || result.stale || result.value === null) return
    setRevealed(result.value)
    if (revealTimer.current !== null) window.clearTimeout(revealTimer.current)
    revealTimer.current = window.setTimeout(() => {
      revealTimer.current = null
      setRevealed(null)
    }, PASSWORD_REVEAL_MS)
  }

  const copyPassword = async () => {
    if (loading) return
    let secret = revealed
    if (secret === null) {
      const result = await fetchPassword()
      if (!result || result.stale || result.value === null) return
      secret = result.value
    }
    try {
      await navigator.clipboard.writeText(secret)
      toast.add({ title: copy.detail.passwordCopied })
      scheduleClipboardClear(secret)
    } catch {
      toast.add({ title: copy.detail.passwordCopyFailed, type: "warning" })
    }
  }

  const showing = revealed !== null

  return (
    <PrefRow label={copy.serverForm.password} shrinkValue>
      <span className="inline-flex max-w-full min-w-0 items-center gap-1 font-mono text-xs" data-testid="secret-password-row">
        <span
          data-testid="secret-password-value"
          className={cn(
            "min-w-0 truncate",
            showing ? "text-foreground select-text" : "tracking-[0.06em] text-muted-foreground select-none"
          )}
        >
          {showing ? revealed : PASSWORD_MASK}
        </span>
        <Tooltip>
          <TooltipTrigger
            render={
              <Button
                type="button"
                variant="ghost"
                size="icon-xs"
                disabled={loading}
                className="text-ctl-fg hover:text-foreground"
                aria-label={showing ? copy.serverForm.hidePassword : copy.serverForm.showPassword}
                data-testid="secret-password-toggle"
                onClick={() => void toggleReveal()}
              />
            }
          >
            {showing ? <EyeOffIcon /> : <EyeIcon />}
          </TooltipTrigger>
          <TooltipContent>{showing ? copy.serverForm.hidePassword : copy.detail.showPasswordTip}</TooltipContent>
        </Tooltip>
        <Tooltip>
          <TooltipTrigger
            render={
              <Button
                type="button"
                variant="ghost"
                size="icon-xs"
                disabled={loading}
                className="text-ctl-fg hover:text-foreground"
                aria-label={copy.detail.copyPassword}
                data-testid="secret-password-copy"
                onClick={() => void copyPassword()}
              />
            }
          >
            <CopyIcon />
          </TooltipTrigger>
          <TooltipContent>{copy.detail.copyPassword}</TooltipContent>
        </Tooltip>
      </span>
    </PrefRow>
  )
}
