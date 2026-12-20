import { CircleCheckIcon, ClockIcon, ShieldXIcon } from "lucide-react"

import type { Operation } from "@/bindings"
import { InvocationAvatar, invocationChannel, invocationName } from "@/components/app/InvocationAvatar"
import { CodeBlock, CodeBlockContent } from "@/components/ui/code-block"
import {
  TraceCollapsible,
  TraceCollapsibleContent,
  TraceCollapsibleTrigger,
  TraceDescription,
  TraceIcon,
  TraceLine,
  TraceTitle,
} from "@/components/ui/trace"
import { copy } from "@/lib/copy"
import { formatDateTime, formatDuration, formatRelative } from "@/lib/format"
import { operationRiskReason, operationStatus } from "@/lib/operation-status"
import { cn } from "@/lib/utils"

/**
 * 一条护栏记录：结果图标、相对时间（和动态页一致）、命令（等宽、截断，可以展开）。
 * 工作目录只在展开后显示完整路径：放在行尾只有一个文件夹名，在资源详情里看不出是什么
 */
export function OperationLine({ op }: { op: Operation }) {
  const status = operationStatus(op)
  const riskReason = operationRiskReason(op)
  const Icon = status.tone === "ok" ? CircleCheckIcon : status.tone === "err" ? ShieldXIcon : ClockIcon
  const className = status.tone === "ok" ? "text-success" : status.tone === "err" ? "text-destructive" : riskReason ? "text-warning" : "text-muted-foreground"
  const reasonParts = [
    op.decision === "asked" ? copy.feed.askedHint : null,
    riskReason ? copy.guardReason[riskReason] : null,
    op.reasonId && op.reasonId !== riskReason ? copy.guardReason[op.reasonId] : null,
  ].filter(Boolean)
  const reason = reasonParts.length > 0 ? reasonParts.join(" · ") : null
  return (
    <TraceCollapsible role="listitem">
      <TraceCollapsibleTrigger aria-label={`${copy.operations.expand}：${op.command}`} className="max-w-full">
        <TraceLine status={status.tone === "err" ? "error" : undefined} className="max-w-full">
          <TraceIcon>
            <Icon className={className} />
          </TraceIcon>
          <TraceDescription className="shrink-0">{formatRelative(op.at)}</TraceDescription>
          <InvocationAvatar caller={op.caller} channel={op.source} />
          <TraceTitle className="font-mono text-xs text-foreground">{op.command}</TraceTitle>
          {riskReason && <span className="shrink-0 text-xs text-warning">{copy.feed.reasonShort(riskReason)}</span>}
          <span className="sr-only">{status.text}</span>
        </TraceLine>
      </TraceCollapsibleTrigger>
      <TraceCollapsibleContent className="flex flex-col gap-1 text-xs">
        <code className="font-mono break-all text-foreground">{op.command}</code>
        <span className={cn(status.tone === "err" ? "text-destructive" : riskReason && "text-warning")}>
          {/* 本机放行的高危/凭据操作或解析不了的命令：保留执行结果并标注原因（F-306 AC3、P16f） */}
          {reason ? `${status.text}：${reason}` : status.text}
        </span>
        <span>{invocationName(op.caller)}</span>
        <span>
          {invocationChannel(op.source)}
          {op.clientName ? ` · ${copy.execution.clientLabel(op.clientName)}` : ""}
          {op.returnScope === "summary-only" ? ` · ${copy.execution.summaryOnlyTag}` : ""}
        </span>
        {op.exitCode !== undefined && <span className="tabular-nums">{copy.execution.exitCode(op.exitCode)}</span>}
        {op.durationMs !== undefined && <span className="tabular-nums">{copy.execution.duration(formatDuration(op.durationMs))}</span>}
        <span className="font-mono">{op.cwd}</span>
        {op.diff && (
          <div className="mt-1 flex flex-col gap-1">
            <span className="text-muted-foreground">{copy.execution.diffTitle}</span>
            <CodeBlock size="sm">
              <CodeBlockContent wrap>{op.diff}</CodeBlockContent>
            </CodeBlock>
          </div>
        )}
        <span>{copy.operations.meta(formatDateTime(op.at), copy.env.long(op.envId), op.sessionId)}</span>
      </TraceCollapsibleContent>
    </TraceCollapsible>
  )
}
