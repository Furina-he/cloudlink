import { CircleXIcon } from "lucide-react"
import { useMemo, useState } from "react"

import type {
  IpcError,
  MemoryLinkRelation,
  MemoryLinkVerification,
  MemoryNodeKind,
} from "@/bindings"
import { Alert, AlertDescription } from "@/components/ui/alert"
import { Field, FieldLabel } from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select"
import { toast } from "@/components/ui/toast"
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group"
import { DraftDialog } from "@/features/servers/DraftDialog"
import { copy, ipcErrorText } from "@/lib/copy"
import { toIpcError } from "@/lib/ipc"
import { useAssetStore } from "@/stores/assets"
import { useMemoryStore } from "@/stores/memory"
import { useProjectStore } from "@/stores/projects"

const TARGET_KINDS: MemoryNodeKind[] = ["project", "asset", "memory"]
const RELATIONS: MemoryLinkRelation[] = [
  "documents",
  "troubleshooting",
  "depends-on",
  "deploys-to",
  "relates-to",
  "derived-from",
  "supersedes",
  "conflicts-with",
]
const VERIFICATIONS: MemoryLinkVerification[] = ["verified", "unverified"]

export function MemoryLinkDialog({
  entryId,
  onClose,
}: {
  entryId: string
  onClose: () => void
}) {
  const projectIds = useProjectStore((s) => s.ids)
  const projectsById = useProjectStore((s) => s.byId)
  const assetIds = useAssetStore((s) => s.ids)
  const assetsById = useAssetStore((s) => s.byId)
  const entries = useMemoryStore((s) => s.entries)

  const [initialLinks] = useState(() => useMemoryStore.getState().detailById[entryId]?.links ?? [])
  const [targetKind, setTargetKind] = useState<MemoryNodeKind>(() =>
    projectIds.length > 0 ? "project" : assetIds.length > 0 ? "asset" : "memory"
  )
  const targets = useMemo(() => {
    if (targetKind === "project") {
      return projectIds
        .map((id) => projectsById[id])
        .filter(Boolean)
        .map((p) => ({ id: p.id, label: p.name }))
    }
    if (targetKind === "asset") {
      return assetIds
        .map((id) => assetsById[id])
        .filter(Boolean)
        .map((a) => ({ id: a.id, label: a.name }))
    }
    return entries
      .filter((e) => e.id !== entryId && e.status !== "archived")
      .map((e) => ({ id: e.id, label: e.title }))
  }, [targetKind, projectIds, projectsById, assetIds, assetsById, entries, entryId])

  const [targetId, setTargetId] = useState<string>("")
  const effectiveTargetId = targets.some((t) => t.id === targetId) ? targetId : (targets[0]?.id ?? "")
  const [relation, setRelation] = useState<MemoryLinkRelation>("relates-to")
  const [meaning, setMeaning] = useState("")
  const [verification, setVerification] = useState<MemoryLinkVerification>("verified")
  const [evidence, setEvidence] = useState("")
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<IpcError | null>(null)

  const dirty = !!meaning.trim() || !!evidence.trim() || targetId !== ""

  const handleSave = async () => {
    if (!effectiveTargetId) return
    setBusy(true)
    setError(null)
    try {
      const existing = initialLinks.find((link) =>
        link.removable && link.direction === "outgoing" && link.peerKind === targetKind &&
        link.peerId === effectiveTargetId && link.relation === relation
      )
      await useMemoryStore.getState().saveLink({
        id: existing?.linkId,
        expectedRevision: existing?.revision,
        fromKind: "memory",
        fromId: entryId,
        toKind: targetKind,
        toId: effectiveTargetId,
        relation,
        meaning: meaning.trim() || undefined,
        verification,
        evidence: evidence.trim() || undefined,
      })
      toast.add({ title: copy.memory.detail.linkSavedToast, type: "success" })
      onClose()
    } catch (e) {
      setError(toIpcError(e))
    } finally {
      setBusy(false)
    }
  }

  return (
    <DraftDialog
      title={copy.memory.detail.addLinkDialogTitle}
      name={copy.memory.detail.addLinkDialogDesc}
      hint=""
      dirty={dirty}
      busy={busy}
      saveEnabled={!!effectiveTargetId}
      saveLabel={copy.memory.detail.addLinkSubmit}
      onSave={() => void handleSave()}
      onClose={onClose}
    >
      {error && (
        <Alert variant="destructive">
          <CircleXIcon />
          <AlertDescription>{ipcErrorText(error.id, error.params)}</AlertDescription>
        </Alert>
      )}

      <div className="flex flex-col gap-1.5">
        <FieldLabel className="text-[13px]">{copy.memory.detail.addLinkTargetKind}</FieldLabel>
        <ToggleGroup
          aria-label={copy.memory.detail.addLinkTargetKind}
          variant="segmented"
          size="segmented"
          spacing={0}
          value={[targetKind]}
          onValueChange={(next) => {
            if (!next[0]) return
            setTargetKind(next[0] as MemoryNodeKind)
            setTargetId("")
          }}
        >
          {TARGET_KINDS.map((k) => (
            <ToggleGroupItem key={k} value={k} className="px-3">
              {copy.memory.nodeKind[k]}
            </ToggleGroupItem>
          ))}
        </ToggleGroup>
      </div>

      <Field className="gap-1.5">
        <FieldLabel className="text-[13px]">{copy.memory.detail.addLinkTarget}</FieldLabel>
        {targets.length === 0 ? (
          <p className="text-xs text-muted-foreground">{copy.memory.detail.addLinkNoTargets}</p>
        ) : (
          <Select value={effectiveTargetId} onValueChange={(v) => v && setTargetId(v as string)}>
            <SelectTrigger size="sm" aria-label={copy.memory.detail.addLinkTarget} className="w-full">
              <SelectValue>
                {(v: string) => targets.find((t) => t.id === v)?.label ?? copy.common.none}
              </SelectValue>
            </SelectTrigger>
            <SelectContent>
              {targets.map((t) => (
                <SelectItem key={t.id} value={t.id}>
                  {t.label}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        )}
      </Field>

      <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
        <Field className="gap-1.5">
          <FieldLabel className="text-[13px]">{copy.memory.detail.addLinkRelation}</FieldLabel>
          <Select value={relation} onValueChange={(v) => v && setRelation(v as MemoryLinkRelation)}>
            <SelectTrigger size="sm" aria-label={copy.memory.detail.addLinkRelation} className="w-full">
              <SelectValue>
                {(v: string) => copy.memory.linkRelation[v as MemoryLinkRelation]}
              </SelectValue>
            </SelectTrigger>
            <SelectContent>
              {RELATIONS.map((r) => (
                <SelectItem key={r} value={r}>
                  {copy.memory.linkRelation[r]}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </Field>
        <div className="flex flex-col gap-1.5">
          <FieldLabel className="text-[13px]">{copy.memory.detail.addLinkVerification}</FieldLabel>
          <ToggleGroup
            aria-label={copy.memory.detail.addLinkVerification}
            variant="segmented"
            size="segmented"
            spacing={0}
            value={[verification]}
            onValueChange={(next) => next[0] && setVerification(next[0] as MemoryLinkVerification)}
          >
            {VERIFICATIONS.map((v) => (
              <ToggleGroupItem key={v} value={v} className="px-3">
                {copy.memory.linkVerification[v]}
              </ToggleGroupItem>
            ))}
          </ToggleGroup>
        </div>
      </div>

      <Field className="gap-1.5">
        <FieldLabel htmlFor="link-meaning" className="text-[13px]">
          {copy.memory.detail.addLinkMeaning}
        </FieldLabel>
        <Input
          id="link-meaning"
          value={meaning}
          onChange={(e) => setMeaning(e.target.value)}
          placeholder={copy.memory.detail.addLinkMeaningPlaceholder}
          className="text-[13px]"
        />
      </Field>

      <Field className="gap-1.5">
        <FieldLabel htmlFor="link-evidence" className="text-[13px]">
          {copy.memory.detail.addLinkEvidence}
        </FieldLabel>
        <Input
          id="link-evidence"
          value={evidence}
          onChange={(e) => setEvidence(e.target.value)}
          placeholder={copy.memory.detail.addLinkEvidencePlaceholder}
          className="text-[13px]"
        />
      </Field>
    </DraftDialog>
  )
}
