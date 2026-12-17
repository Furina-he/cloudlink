import { CircleXIcon } from "lucide-react"
import { useMemo, useState } from "react"

import type { IpcError, MemoryEntry, MemoryKind, MemoryScope } from "@/bindings"
import { Alert, AlertDescription } from "@/components/ui/alert"
import { Button } from "@/components/ui/button"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"
import { Input } from "@/components/ui/input"
import { ScrollArea } from "@/components/ui/scroll-area"
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select"
import { Spinner } from "@/components/ui/spinner"
import { Switch } from "@/components/ui/switch"
import { Textarea } from "@/components/ui/textarea"
import { toast } from "@/components/ui/toast"
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group"
import { copy, ipcErrorText } from "@/lib/copy"
import { toIpcError } from "@/lib/ipc"
import { useAssetStore } from "@/stores/assets"
import { useMemoryStore } from "@/stores/memory"
import { useProjectStore } from "@/stores/projects"

const SCOPES: MemoryScope[] = ["global", "asset", "project"]
const KINDS: MemoryKind[] = ["user-convention", "verified-fact", "experience", "inferred"]

export function MemoryEditorDialog({
  entry,
  defaultScope,
  defaultAssetId,
  defaultProjectId,
  onClose,
}: {
  entry?: MemoryEntry
  defaultScope?: MemoryScope
  defaultAssetId?: string
  defaultProjectId?: string
  onClose: () => void
}) {
  const assetIds = useAssetStore((s) => s.ids)
  const assetsById = useAssetStore((s) => s.byId)
  const projectIds = useProjectStore((s) => s.ids)
  const projectsById = useProjectStore((s) => s.byId)

  const assets = useMemo(() => assetIds.map((id) => assetsById[id]).filter(Boolean), [assetIds, assetsById])
  const projects = useMemo(() => projectIds.map((id) => projectsById[id]).filter(Boolean), [projectIds, projectsById])

  const [scope, setScope] = useState<MemoryScope>(entry?.scope ?? defaultScope ?? (defaultProjectId ? "project" : defaultAssetId ? "asset" : "global"))
  const [assetId, setAssetId] = useState<string>(entry?.assetId ?? defaultAssetId ?? assets[0]?.id ?? "")
  const [projectId, setProjectId] = useState<string>(entry?.projectId ?? defaultProjectId ?? projects[0]?.id ?? "")
  const [kind, setKind] = useState<MemoryKind>(entry?.kind ?? "experience")
  const [title, setTitle] = useState(entry?.title ?? "")
  const [topic, setTopic] = useState(entry?.topic ?? "")
  const [content, setContent] = useState(entry?.content ?? "")
  const [evidence, setEvidence] = useState(entry?.verificationEvidence ?? "")
  const [resolveConflicts, setResolveConflicts] = useState(false)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<IpcError | null>(null)

  const canSave =
    !!title.trim() &&
    !!content.trim() &&
    (scope !== "asset" || !!assetId) &&
    (scope !== "project" || !!projectId) &&
    !busy

  const handleSave = async () => {
    if (!canSave) return
    setBusy(true)
    setError(null)
    try {
      const saved = await useMemoryStore.getState().save({
        id: entry?.id,
        expectedRevision: entry?.revision,
        scope,
        topic: topic.trim() || undefined,
        assetId: scope === "asset" ? assetId : undefined,
        assetIds: scope === "asset" && assetId ? [assetId] : entry?.assetIds ?? [],
        projectId: scope === "project" ? projectId : undefined,
        title: title.trim(),
        content: content.trim(),
        kind,
        verificationEvidence: evidence.trim() || undefined,
        verified: true,
        resolveConflicts: resolveConflicts || undefined,
      })
      toast.add({ title: copy.memory.savedToast(saved.title), type: "success" })
      onClose()
    } catch (e) {
      setError(toIpcError(e))
    } finally {
      setBusy(false)
    }
  }

  return (
    <Dialog open onOpenChange={(open) => !open && !busy && onClose()}>
      <DialogContent variant="editor" closeLabel={copy.common.close} className="sm:max-w-[520px]">
        <DialogHeader className="shrink-0 border-b border-line-2 px-5 py-4 pr-12">
          <DialogTitle className="text-[15px] font-semibold">
            {entry ? copy.memory.editorEditTitle : copy.memory.editorCreateTitle}
          </DialogTitle>
          <DialogDescription className="text-xs text-muted-foreground">
            {copy.memory.editorDescription}
          </DialogDescription>
        </DialogHeader>
        <ScrollArea layout="flex" className="min-h-0 flex-1">
          <div className="flex flex-col gap-3.5 px-5 py-4">
            {error && (
              <Alert variant="destructive">
                <CircleXIcon />
                <AlertDescription>{ipcErrorText(error.id, error.params)}</AlertDescription>
              </Alert>
            )}

            <div className="flex flex-col gap-1.5">
              <span className="text-[13px] font-medium">{copy.memory.fieldScope}</span>
              {entry ? (
                <span className="text-xs text-muted-foreground">
                  {copy.memory.scope[entry.scope]}
                  {entry.assetId && assetsById[entry.assetId] ? ` · ${assetsById[entry.assetId].name}` : ""}
                  {entry.projectId && projectsById[entry.projectId] ? ` · ${projectsById[entry.projectId].name}` : ""}
                </span>
              ) : (
                <ToggleGroup
                  aria-label={copy.memory.fieldScope}
                  variant="outline"
                  size="sm"
                  spacing={0}
                  value={[scope]}
                  onValueChange={(next) => next[0] && setScope(next[0] as MemoryScope)}
                >
                  {SCOPES.map((s) => (
                    <ToggleGroupItem key={s} value={s} className="px-3">
                      {copy.memory.scope[s]}
                    </ToggleGroupItem>
                  ))}
                </ToggleGroup>
              )}
            </div>

            {!entry && scope === "asset" && (
              <label className="flex flex-col gap-1.5">
                <span className="text-[13px] font-medium">{copy.memory.fieldAsset}</span>
                <Select value={assetId} onValueChange={(v) => setAssetId(v as string)}>
                  <SelectTrigger size="sm" aria-label={copy.memory.fieldAsset} className="w-full">
                    <SelectValue>{(v: string) => assetsById[v]?.name ?? copy.common.none}</SelectValue>
                  </SelectTrigger>
                  <SelectContent>
                    {assets.map((a) => (
                      <SelectItem key={a.id} value={a.id}>
                        {a.name}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </label>
            )}

            {!entry && scope === "project" && (
              <label className="flex flex-col gap-1.5">
                <span className="text-[13px] font-medium">{copy.memory.fieldProject}</span>
                <Select value={projectId} onValueChange={(v) => setProjectId(v as string)}>
                  <SelectTrigger size="sm" aria-label={copy.memory.fieldProject} className="w-full">
                    <SelectValue>{(v: string) => projectsById[v]?.name ?? copy.common.none}</SelectValue>
                  </SelectTrigger>
                  <SelectContent>
                    {projects.map((p) => (
                      <SelectItem key={p.id} value={p.id}>
                        {p.name}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </label>
            )}

            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
              <label className="flex flex-col gap-1.5">
                <span className="text-[13px] font-medium">{copy.memory.fieldKind}</span>
                <Select value={kind} onValueChange={(v) => setKind(v as MemoryKind)}>
                  <SelectTrigger size="sm" aria-label={copy.memory.fieldKind} className="w-full">
                    <SelectValue>{(v: string) => copy.memory.kind[v as MemoryKind]}</SelectValue>
                  </SelectTrigger>
                  <SelectContent>
                    {KINDS.map((k) => (
                      <SelectItem key={k} value={k}>
                        {copy.memory.kind[k]}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </label>
              <label className="flex flex-col gap-1.5">
                <span className="text-[13px] font-medium">{copy.memory.fieldTopic}</span>
                <Input
                  value={topic}
                  onChange={(e) => setTopic(e.target.value)}
                  placeholder={copy.memory.fieldTopicPlaceholder}
                  className="h-8 font-mono text-xs"
                />
              </label>
            </div>

            <label className="flex flex-col gap-1.5">
              <span className="text-[13px] font-medium">{copy.memory.fieldTitle}</span>
              <Input
                value={title}
                onChange={(e) => setTitle(e.target.value)}
                placeholder={copy.memory.fieldTitlePlaceholder}
                className="text-[13px]"
                autoFocus
              />
            </label>

            <label className="flex flex-col gap-1.5">
              <span className="text-[13px] font-medium">{copy.memory.fieldContent}</span>
              <Textarea
                value={content}
                onChange={(e) => setContent(e.target.value)}
                placeholder={copy.memory.fieldContentPlaceholder}
                rows={4}
                className="text-[13px]"
              />
            </label>

            <label className="flex flex-col gap-1.5">
              <span className="text-[13px] font-medium">{copy.memory.fieldEvidence}</span>
              <Input
                value={evidence}
                onChange={(e) => setEvidence(e.target.value)}
                placeholder={copy.memory.fieldEvidencePlaceholder}
                className="text-[13px]"
              />
            </label>

            {entry?.status === "conflicted" && (
              <label className="flex items-center justify-between gap-3 rounded-list border border-line-2 bg-card-2 px-3 py-2.5">
                <span className="text-xs text-foreground">{copy.memory.resolveConflictLabel}</span>
                <Switch size="sm" checked={resolveConflicts} onCheckedChange={setResolveConflicts} />
              </label>
            )}
          </div>
        </ScrollArea>
        <DialogFooter className="shrink-0 border-t border-line-2 px-5 py-3">
          <Button type="button" variant="outline" size="sm" disabled={busy} onClick={onClose}>
            {copy.common.cancel}
          </Button>
          <Button type="button" size="sm" disabled={!canSave} onClick={() => void handleSave()}>
            {busy && <Spinner data-icon="inline-start" aria-hidden />}
            {busy ? copy.memory.saving : copy.memory.saveSubmit}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
