import { PlusIcon, RefreshCwIcon, Trash2Icon } from "lucide-react"
import { useMemo, useState } from "react"

import type { ExecutionPreference, Executor } from "@/bindings"
import { ListGroup, PrefRow } from "@/components/app/SettingsList"
import { Button } from "@/components/ui/button"
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select"
import { Spinner } from "@/components/ui/spinner"
import { Switch } from "@/components/ui/switch"
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group"
import { toast } from "@/components/ui/toast"
import { toastError } from "@/features/servers/actions"
import { copy } from "@/lib/copy"
import { useDelegationStore } from "@/stores/delegation"
import { RemoteExecutorDialog } from "./RemoteExecutorDialog"

const PREFERENCES: ExecutionPreference[] = ["ask-as-needed", "prefer-direct", "prefer-delegate"]
const NONE = "__none__"

function formatExecutorCaps(ex: Executor): string {
  const parts: string[] = []
  if (ex.capabilities.canStart) parts.push(copy.delegation.capStart)
  if (ex.capabilities.canQuery) parts.push(copy.delegation.capQuery)
  if (ex.capabilities.canCancel) parts.push(copy.delegation.capCancel)
  if (ex.capabilities.canResume) parts.push(copy.delegation.capResume)
  if (ex.capabilities.enforcesScope) parts.push(copy.delegation.capScope)
  if (ex.capabilities.returnsDiff) parts.push(copy.delegation.capDiff)
  if (ex.capabilities.supportsSummaryOnly) parts.push(copy.delegation.capSummary)
  return parts.join(" · ")
}

export function TaskExecutionSection() {
  const overview = useDelegationStore((s) => s.overview)
  const detecting = useDelegationStore((s) => s.detecting)
  const [remoteDialogOpen, setRemoteDialogOpen] = useState(false)
  const [verifyingId, setVerifyingId] = useState<string | null>(null)

  const deviceOptions = useMemo(() => {
    if (!overview) return []
    const map = new Map<string, string>()
    map.set(overview.deviceId, overview.deviceLabel)
    for (const ex of overview.executors) {
      if (!map.has(ex.deviceId)) map.set(ex.deviceId, ex.deviceLabel)
    }
    return Array.from(map.entries()).map(([id, label]) => ({ id, label }))
  }, [overview])

  if (!overview) return null
  const { config, executors } = overview
  const availableExecutors = executors.filter((e) => e.available)

  const handleDetect = () => {
    void useDelegationStore
      .getState()
      .detect()
      .then((next) => {
        const avail = next.executors.filter((e) => e.available).length
        toast.add({ title: copy.delegation.redetectedToast(avail, next.executors.length) })
      })
      .catch(toastError)
  }

  const updatePref = (defaultPreference: ExecutionPreference) => {
    if (defaultPreference === config.defaultPreference) return
    void useDelegationStore
      .getState()
      .updateConfig({ expectedRevision: config.revision, defaultPreference })
      .then(() => toast.add({ title: copy.delegation.configSavedToast }))
      .catch(toastError)
  }

  const updateDevice = (next: string) => {
    void useDelegationStore
      .getState()
      .updateConfig({
        expectedRevision: config.revision,
        defaultDeviceId: next === NONE ? null : next,
      })
      .then(() => toast.add({ title: copy.delegation.configSavedToast }))
      .catch(toastError)
  }

  const updateExecutor = (next: string) => {
    void useDelegationStore
      .getState()
      .updateConfig({
        expectedRevision: config.revision,
        defaultExecutorId: next === NONE ? null : next,
      })
      .then(() => toast.add({ title: copy.delegation.configSavedToast }))
      .catch(toastError)
  }

  const toggleRemoteDelegation = (allowRemoteDelegation: boolean) => {
    void useDelegationStore
      .getState()
      .updateConfig({ expectedRevision: config.revision, allowRemoteDelegation })
      .then(() => toast.add({ title: copy.delegation.configSavedToast }))
      .catch(toastError)
  }

  const toggleExecutor = (ex: Executor, enabled: boolean) => {
    void useDelegationStore
      .getState()
      .setExecutorEnabled({ executorId: ex.id, enabled })
      .catch(toastError)
  }

  const handleVerifyRemote = (ex: Executor) => {
    setVerifyingId(ex.id)
    void useDelegationStore
      .getState()
      .verifyRemoteExecutor({ executorId: ex.id })
      .then((next) => {
        const updated = next.executors.find((e) => e.id === ex.id)
        if (updated?.available) {
          toast.add({ title: copy.delegation.remoteVerifiedToast(ex.label), type: "success" })
        } else {
          toast.add({ title: copy.delegation.remoteVerifyFailedToast(ex.label), type: "error" })
        }
      })
      .catch(toastError)
      .finally(() => setVerifyingId(null))
  }

  const handleRemoveRemote = (ex: Executor) => {
    void useDelegationStore
      .getState()
      .removeRemoteExecutor(ex.id)
      .then(() => toast.add({ title: copy.delegation.remoteRemovedToast(ex.label) }))
      .catch(toastError)
  }

  const headerActions = (
    <div className="flex items-center gap-1">
      <Button
        type="button"
        variant="ghost"
        size="xs"
        className="text-muted-foreground"
        onClick={() => setRemoteDialogOpen(true)}
      >
        <PlusIcon data-icon="inline-start" />
        {copy.delegation.addRemoteExecutor}
      </Button>
      <Button
        type="button"
        variant="ghost"
        size="xs"
        className="text-muted-foreground"
        disabled={detecting}
        onClick={handleDetect}
      >
        {detecting ? <Spinner data-icon="inline-start" aria-hidden /> : <RefreshCwIcon data-icon="inline-start" />}
        {copy.delegation.redetect}
      </Button>
    </div>
  )

  return (
    <>
    <ListGroup id="agents-execution" title={copy.delegation.sectionTitle} action={headerActions}>
      <PrefRow label={copy.delegation.prefTitle} hint={copy.delegation.prefHint}>
        <ToggleGroup
          aria-label={copy.delegation.prefTitle}
          variant="segmented"
          size="segmented"
          spacing={0}
          value={[config.defaultPreference]}
          onValueChange={(vals) => {
            if (vals[0]) updatePref(vals[0] as ExecutionPreference)
          }}
        >
          {PREFERENCES.map((p) => (
            <ToggleGroupItem key={p} value={p} className="px-2.5">
              {copy.delegation.pref[p]}
            </ToggleGroupItem>
          ))}
        </ToggleGroup>
      </PrefRow>

      <PrefRow label={copy.delegation.defaultDeviceTitle}>
        <Select value={config.defaultDeviceId ?? NONE} onValueChange={(v) => updateDevice(v as string)}>
          <SelectTrigger size="sm" aria-label={copy.delegation.defaultDeviceTitle} className="w-52">
            <SelectValue>
              {(v: string) =>
                v === NONE
                  ? copy.delegation.defaultDeviceNone
                  : deviceOptions.find((d) => d.id === v)?.label ?? copy.delegation.defaultDeviceNone
              }
            </SelectValue>
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={NONE}>{copy.delegation.defaultDeviceNone}</SelectItem>
            {deviceOptions.map((dev) => (
              <SelectItem key={dev.id} value={dev.id}>
                {dev.label}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </PrefRow>

      <PrefRow label={copy.delegation.defaultExecutorTitle}>
        <Select value={config.defaultExecutorId ?? NONE} onValueChange={(v) => updateExecutor(v as string)}>
          <SelectTrigger size="sm" aria-label={copy.delegation.defaultExecutorTitle} className="w-52">
            <SelectValue>
              {(v: string) =>
                v === NONE
                  ? copy.delegation.defaultExecutorNone
                  : executors.find((e) => e.id === v)?.label ?? copy.delegation.defaultExecutorNone
              }
            </SelectValue>
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={NONE}>{copy.delegation.defaultExecutorNone}</SelectItem>
            {availableExecutors.map((ex) => (
              <SelectItem key={ex.id} value={ex.id}>
                {ex.label}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </PrefRow>

      <PrefRow label={copy.delegation.allowRemoteTitle} hint={copy.delegation.allowRemoteHint}>
        <Switch
          checked={config.allowRemoteDelegation}
          onCheckedChange={toggleRemoteDelegation}
          aria-label={copy.delegation.allowRemoteAria}
        />
      </PrefRow>

      {executors.map((ex) => (
        <PrefRow
          key={ex.id}
          warn={!ex.available}
          label={
            <span className="flex flex-wrap items-baseline gap-x-1.5">
              <span>{ex.label}</span>
              {ex.remote && (
                <span className="text-xs font-normal text-muted-foreground">· {copy.delegation.remoteTag}</span>
              )}
              {ex.experimental && (
                <span className="text-xs font-normal text-warning">· {copy.delegation.experimentalTag}</span>
              )}
              {ex.version && (
                <span className="font-mono text-xs font-normal text-muted-foreground">{ex.version}</span>
              )}
            </span>
          }
          hint={
            ex.available
              ? formatExecutorCaps(ex)
              : ex.unavailableReason
                ? copy.delegation.unavailable[ex.unavailableReason]
                : copy.delegation.executorsHint
          }
        >
          {ex.remote && (
            <>
              <Button
                type="button"
                variant="outline"
                size="xs"
                disabled={verifyingId === ex.id}
                onClick={() => handleVerifyRemote(ex)}
              >
                {verifyingId === ex.id && <Spinner data-icon="inline-start" aria-hidden />}
                {verifyingId === ex.id ? copy.delegation.verifyingRemote : copy.delegation.verifyRemote}
              </Button>
              <Button
                type="button"
                variant="ghost"
                size="icon-xs"
                aria-label={copy.delegation.removeRemote}
                onClick={() => handleRemoveRemote(ex)}
              >
                <Trash2Icon />
              </Button>
            </>
          )}
          <Switch
            checked={ex.available && ex.enabled}
            disabled={!ex.available}
            onCheckedChange={(on) => toggleExecutor(ex, on)}
            aria-label={copy.delegation.executorEnableAria(ex.label)}
          />
        </PrefRow>
      ))}
    </ListGroup>
    {remoteDialogOpen && <RemoteExecutorDialog onClose={() => setRemoteDialogOpen(false)} />}
    </>
  )
}
