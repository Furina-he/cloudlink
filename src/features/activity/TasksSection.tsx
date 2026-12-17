import { ChevronRightIcon } from "lucide-react"
import { useMemo, useState } from "react"

import type { Task } from "@/bindings"
import { InvocationAvatar, invocationName } from "@/components/app/InvocationAvatar"
import { FoldRow, ListGroup } from "@/components/app/SettingsList"
import { StatusDot, type DotTone } from "@/components/app/StatusDot"
import { Button } from "@/components/ui/button"
import { copy } from "@/lib/copy"
import { formatRelative } from "@/lib/format"
import { cn } from "@/lib/utils"
import { useProjectStore } from "@/stores/projects"
import { isTaskAttention, isTaskEnded, useTaskStore } from "@/stores/tasks"
import { useUIStore } from "@/stores/ui"

export function taskStatusTone(task: Task): DotTone {
  if (task.status === "completed") return "ok"
  if (task.status === "failed") return "err"
  if (isTaskAttention(task)) return "warn"
  return "off"
}

export function TaskRow({ task }: { task: Task }) {
  const projectName = useProjectStore((s) => (task.projectId ? s.byId[task.projectId]?.name : undefined))
  const tone = taskStatusTone(task)
  const executor = task.currentExecutor ?? task.initiator
  const who = executor ? invocationName(executor) : copy.tasks.fieldExecutorUnassigned

  return (
    <button
      type="button"
      onClick={() => useUIStore.getState().openTask(task.id)}
      className="flex min-h-14 w-full items-center gap-3 px-3.5 py-2.5 text-left outline-none hover:bg-card-2 focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset"
    >
      <InvocationAvatar caller={executor} />
      <div className="flex min-w-0 flex-1 flex-col gap-0.5">
        <div className="flex items-center gap-1.5">
          <span className="truncate text-[13.5px] font-medium text-foreground">{task.title}</span>
          {task.handoffArchived && (
            <span className="shrink-0 rounded bg-pill px-1.5 py-0.5 text-[11px] text-muted-foreground">
              {copy.tasks.archivedTag}
            </span>
          )}
        </div>
        <div className="flex min-w-0 items-center gap-1.5 text-xs text-muted-foreground">
          <StatusDot tone={tone} />
          <span className={cn("shrink-0", tone === "warn" && "text-warning", tone === "err" && "text-destructive")}>
            {copy.tasks.status[task.status]}
          </span>
          <span aria-hidden className="text-faint">·</span>
          <span className="truncate">
            {projectName ?? copy.tasks.noProject} · {who} · {task.deviceLabel}
          </span>
        </div>
      </div>
      <time dateTime={task.updatedAt} className="shrink-0 text-xs text-muted-foreground tabular-nums">
        {formatRelative(task.updatedAt)}
      </time>
      <ChevronRightIcon aria-hidden className="size-4 shrink-0 text-faint" />
    </button>
  )
}

/** 动态页顶部的「进行中」分组（PRD §6.7：无进行中任务时不显示进行中卡片） */
export function TasksSection() {
  const items = useTaskStore((s) => s.items)
  const [showEnded, setShowEnded] = useState(false)

  const openTasks = useMemo(() => items.filter((t) => !isTaskEnded(t.status)), [items])
  const endedTasks = useMemo(() => items.filter((t) => isTaskEnded(t.status)), [items])

  if (openTasks.length === 0 && endedTasks.length === 0) return null

  return (
    <div className="flex flex-col gap-3">
      {openTasks.length > 0 && (
        <ListGroup
          id="feed-tasks"
          title={copy.tasks.sectionOpen}
          count={openTasks.length}
          action={
            endedTasks.length > 0 ? (
              <Button type="button" variant="ghost" size="sm" onClick={() => setShowEnded((v) => !v)}>
                {showEnded ? copy.tasks.hideEnded : copy.tasks.showEnded(endedTasks.length)}
              </Button>
            ) : undefined
          }
        >
          {openTasks.map((task) => (
            <TaskRow key={task.id} task={task} />
          ))}
        </ListGroup>
      )}

      {endedTasks.length > 0 && (openTasks.length === 0 || showEnded) && (
        <ListGroup id="feed-ended-tasks" title={copy.tasks.endedSection} count={endedTasks.length}>
          {openTasks.length === 0 ? (
            <FoldRow
              label={copy.tasks.endedSection}
              hint={copy.tasks.showEnded(endedTasks.length)}
            >
              {endedTasks.map((task) => (
                <TaskRow key={task.id} task={task} />
              ))}
            </FoldRow>
          ) : (
            endedTasks.map((task) => <TaskRow key={task.id} task={task} />)
          )}
        </ListGroup>
      )}
    </div>
  )
}
