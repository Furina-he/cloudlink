import {
  CopyIcon,
  DownloadIcon,
  EllipsisIcon,
  InfoIcon,
  PlayIcon,
  PlusIcon,
  RotateCcwIcon,
  SquareIcon,
  Trash2Icon,
} from "lucide-react"
import { useState } from "react"

import type { RemoteClient, RemoteRunningMode, RemoteTunnelMode, RemoteTunnelState } from "@/bindings"
import { CopyValue, FoldRow, ListGroup, ListNote, PrefRow } from "@/components/app/SettingsList"
import { StatusDot, type DotTone } from "@/components/app/StatusDot"
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog"
import { Button } from "@/components/ui/button"
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuGroup,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
import { Input } from "@/components/ui/input"
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select"
import { Spinner } from "@/components/ui/spinner"
import { Switch } from "@/components/ui/switch"
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group"
import { toast } from "@/components/ui/toast"
import { toastError } from "@/features/servers/actions"
import { copy } from "@/lib/copy"
import { formatRelative } from "@/lib/format"
import { useHubStore } from "@/stores/hub"
import { formatMaskedDirectUrl, useRemoteStore } from "@/stores/remote"
import { HubAccessSection } from "./HubAccessSection"
import { NewDirectUrlDialog, NewRemoteClientDialog, RemoteClientGrantsDialog } from "./RemoteClientDialogs"

const RUNNING_MODES: RemoteRunningMode[] = ["local-tunnel", "self-hosted-hub"]

function tunnelTone(state: RemoteTunnelState): DotTone {
  if (state === "running") return "ok"
  if (state === "error") return "err"
  if (state === "starting" || state === "reconnecting") return "warn"
  return "off"
}

export function RemoteAccessSection() {
  const overview = useRemoteStore((s) => s.overview)
  const busy = useRemoteStore((s) => s.busy)
  const hubOverview = useHubStore((s) => s.overview)

  const [newDirectOpen, setNewDirectOpen] = useState(false)
  const [newClientOpen, setNewClientOpen] = useState(false)
  const [manageClient, setManageClient] = useState<RemoteClient | null>(null)
  const [resetTarget, setResetTarget] = useState<RemoteClient | null>(null)
  const [revokeTarget, setRevokeTarget] = useState<RemoteClient | null>(null)
  const [confirmRotateAll, setConfirmRotateAll] = useState(false)
  const [copyingId, setCopyingId] = useState<string | null>(null)
  const [testingId, setTestingId] = useState<string | null>(null)
  const [draftMode, setDraftMode] = useState<RemoteTunnelMode | null>(null)
  const [namedHostDraft, setNamedHostDraft] = useState<string | null>(null)
  const [portDraft, setPortDraft] = useState<string | null>(null)
  const [namedToken, setNamedToken] = useState("")

  if (!overview) return null
  const { config, status, clients } = overview
  const activeClients = clients.filter((c) => !c.revoked)
  const directClients = [...clients.filter((c) => c.authMethod === "direct-url")].sort((a, b) => {
    if (a.revoked !== b.revoked) return a.revoked ? 1 : -1
    if (a.isDefault !== b.isDefault) return a.isDefault ? -1 : 1
    return 0
  })
  const activeDirect = directClients.filter((c) => !c.revoked)
  const legacyClients = clients.filter((c) => c.authMethod !== "direct-url")
  const activeLegacy = legacyClients.filter((c) => !c.revoked)

  const effectiveMode = draftMode ?? config.tunnelMode
  const hostValue = namedHostDraft ?? config.namedTunnelHostname ?? ""
  const temporaryUrl = config.runningMode === "local-tunnel" && config.tunnelMode === "quick"
  // 已有固定域名可能正在使用系统分配的端口，优先保留用户当前的回源配置。
  const boundPort = config.tunnelMode === "named" ? status.listenAddr?.split(":").at(-1) : undefined
  const portValue = portDraft ?? String(config.publicPort || boundPort || 47921)
  const port = Number(portValue)
  const validPort = /^[0-9]+$/.test(portValue) && port >= 1 && port <= 65535
  const activeBaseUrl =
    config.runningMode === "self-hosted-hub"
      ? hubOverview?.config.enabled && hubOverview.config.hubUrl?.startsWith("https://")
        ? hubOverview.config.hubUrl
        : undefined
      : status.running && status.tunnelState === "running" && status.publicUrl?.startsWith("https://")
        ? status.publicUrl
        : undefined
  const legacyMcpUrl = activeBaseUrl ? `${activeBaseUrl.replace(/\/+$/, "")}/mcp` : undefined

  const toggleEnabled = (enabled: boolean) => {
    void useRemoteStore
      .getState()
      .updateConfig({ expectedRevision: config.revision, enabled })
      .then(() => toast.add({ title: enabled ? copy.remote.enabledToast : copy.remote.disabledToast }))
      .catch(toastError)
  }

  const changeRunningMode = (runningMode: RemoteRunningMode) => {
    if (runningMode === config.runningMode) return
    void useRemoteStore
      .getState()
      .updateConfig({ expectedRevision: config.revision, runningMode })
      .catch(toastError)
  }

  const changeMode = (tunnelMode: RemoteTunnelMode) => {
    if (tunnelMode === "named") {
      // 首次切到 Named Tunnel 且尚未填写域名或 Token 时，先在本地展开表单，填完后一次提交
      if (!config.namedTunnelTokenConfigured || !config.namedTunnelHostname || !config.publicPort) {
        setDraftMode("named")
        setNamedHostDraft(config.namedTunnelHostname ?? "")
        return
      }
      setDraftMode(null)
      void useRemoteStore
        .getState()
        .updateConfig({ expectedRevision: config.revision, tunnelMode: "named" })
        .catch(toastError)
      return
    }
    setDraftMode(null)
    setNamedHostDraft(null)
    setPortDraft(null)
    setNamedToken("")
    if (config.tunnelMode === "quick") return
    void useRemoteStore
      .getState()
      .updateConfig({ expectedRevision: config.revision, tunnelMode: "quick" })
      .catch(toastError)
  }

  const cancelNamedDraft = () => {
    setDraftMode(null)
    setNamedHostDraft(null)
    setPortDraft(null)
    setNamedToken("")
  }

  const saveNamed = () => {
    if (!validPort) return
    void useRemoteStore
      .getState()
      .updateConfig({
        expectedRevision: config.revision,
        tunnelMode: "named",
        publicPort: port,
        namedTunnelHostname: hostValue.trim(),
        ...(namedToken.trim() ? { namedTunnelToken: namedToken.trim() } : {}),
      })
      .then(({ status: savedStatus }) => {
        cancelNamedDraft()
        toast.add(savedStatus.running
          ? { title: copy.remote.namedSavedToast, type: "success" }
          : { title: copy.remote.namedNotListening, type: "error" })
      })
      .catch(toastError)
  }

  const handleDownload = () => {
    void useRemoteStore
      .getState()
      .downloadCloudflared()
      .then(() => toast.add({ title: copy.remote.cloudflaredDownloadedToast, type: "success" }))
      .catch(toastError)
  }

  const handleStartStop = () => {
    const action = status.running
      ? useRemoteStore.getState().stopServer()
      : useRemoteStore.getState().startServer()
    void action
      .then(() =>
        toast.add({ title: status.running ? copy.remote.tunnelStoppedToast : copy.remote.tunnelStartedToast })
      )
      .catch(toastError)
  }

  const handleCopyDirectUrl = async (client: RemoteClient) => {
    setCopyingId(client.id)
    try {
      const res = await useRemoteStore.getState().copyDirectUrl(client.id)
      await navigator.clipboard.writeText(res.url)
      toast.add({ title: copy.remote.directUrlCopiedToast(client.name), type: "success" })
    } catch (e) {
      if (e && typeof e === "object" && "id" in e) {
        toastError(e)
      } else {
        toast.add({ title: copy.remote.directUrlCopyFailed, type: "error" })
      }
    } finally {
      setCopyingId(null)
    }
  }

  const handleResetDirectUrl = () => {
    if (!resetTarget) return
    const target = resetTarget
    void useRemoteStore
      .getState()
      .resetDirectUrl(target.id)
      .then((res) => {
        setResetTarget(null)
        toast.add({
          title: res.hubSyncPending
            ? copy.remote.directUrlResetPendingToast(target.name)
            : copy.remote.directUrlResetToast(target.name),
          type: res.hubSyncPending ? "info" : "success",
        })
      })
      .catch(toastError)
  }

  const handleTestClient = (client: RemoteClient) => {
    setTestingId(client.id)
    void useRemoteStore
      .getState()
      .testClient(client.id)
      .then((res) => {
        if (res.ok && res.clientHandshakeVerified) {
          toast.add({ title: copy.remote.clientTestOk(client.name, res.latencyMs), type: "success" })
        } else if (res.errorId === "client-handshake-pending") {
          toast.add({
            title: copy.remote.clientTestPendingHandshake(client.name, res.latencyMs),
            type: "info",
          })
        } else if (res.errorId === "tunnel-not-running") {
          toast.add({ title: copy.remote.clientTestTunnelDown(client.name), type: "error" })
        } else {
          toast.add({ title: copy.remote.clientTestFailed(client.name), type: "error" })
        }
      })
      .catch(toastError)
      .finally(() => setTestingId(null))
  }

  const handleRevokeClient = () => {
    if (!revokeTarget) return
    const target = revokeTarget
    void useRemoteStore
      .getState()
      .revokeClient(target.id)
      .then(() => {
        setRevokeTarget(null)
        toast.add({ title: copy.remote.clientRevokedToast(target.name) })
      })
      .catch(toastError)
  }

  const handleRotateAll = () => {
    void useRemoteStore
      .getState()
      .revokeAllTokens()
      .then((res) => {
        setConfirmRotateAll(false)
        toast.add({ title: copy.remote.rotatedToast(res.revokedClients, res.revokedTokens) })
      })
      .catch(toastError)
  }

  return (
    <>
      <ListGroup
        id="agents-remote"
        title={copy.remote.sectionTitle}
        action={
          config.enabled ? (
            <span className="text-xs text-muted-foreground tabular-nums">
              {copy.remote.directUrlCount(activeDirect.length)}
            </span>
          ) : undefined
        }
      >
        <PrefRow
          label={copy.remote.enableTitle}
          hint={config.enabled ? copy.remote.enableHintOn : copy.remote.enableHintOff}
        >
          <Switch
            checked={config.enabled}
            disabled={busy}
            onCheckedChange={toggleEnabled}
            aria-label={copy.remote.enableAria}
          />
        </PrefRow>

        {config.enabled && (
          <>
            <PrefRow
              label={copy.remote.runningModeTitle}
              hint={copy.remote.runningModeHint[config.runningMode]}
            >
              <ToggleGroup
                aria-label={copy.remote.runningModeTitle}
                variant="nav"
                size="nav"
                spacing={0}
                value={[config.runningMode]}
                onValueChange={(vals) => {
                  if (vals[0]) changeRunningMode(vals[0] as RemoteRunningMode)
                }}
              >
                {RUNNING_MODES.map((m) => (
                  <ToggleGroupItem key={m} value={m} disabled={busy} className="rounded-control! px-2.5">
                    {copy.remote.runningMode[m]}
                  </ToggleGroupItem>
                ))}
              </ToggleGroup>
            </PrefRow>

            {config.runningMode === "self-hosted-hub" ? (
              <HubAccessSection />
            ) : (
              <>
                <PrefRow
                  label={copy.remote.tunnelModeTitle}
                  hint={
                    effectiveMode === "quick" ? copy.remote.tunnelModeHintQuick : copy.remote.tunnelModeHintNamed
                  }
                >
                  <Select
                    value={effectiveMode}
                    disabled={busy}
                    onValueChange={(v) => changeMode(v as RemoteTunnelMode)}
                  >
                    <SelectTrigger size="sm" aria-label={copy.remote.tunnelModeTitle} className="w-56">
                      <SelectValue>{(v: string) => copy.remote.tunnelMode[v as RemoteTunnelMode]}</SelectValue>
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value="named">{copy.remote.tunnelMode.named}</SelectItem>
                      <SelectItem value="quick">{copy.remote.tunnelMode.quick}</SelectItem>
                    </SelectContent>
                  </Select>
                </PrefRow>

                {effectiveMode === "named" && (
                  <div className="flex flex-col gap-2.5 bg-card-2 px-3.5 py-3">
                    <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
                      <label className="flex flex-col gap-1 text-xs text-muted-foreground">
                        <span>{copy.remote.namedHostnameLabel}</span>
                        <Input
                          value={hostValue}
                          onChange={(e) => setNamedHostDraft(e.target.value)}
                          placeholder={copy.remote.namedHostnamePlaceholder}
                          className="h-8 font-mono text-xs"
                        />
                      </label>
                      <label className="flex flex-col gap-1 text-xs text-muted-foreground">
                        <span>{copy.remote.namedTokenLabel}</span>
                        <Input
                          type="password"
                          value={namedToken}
                          onChange={(e) => setNamedToken(e.target.value)}
                          placeholder={
                            config.namedTunnelTokenConfigured
                              ? copy.remote.namedTokenConfigured
                              : copy.remote.namedTokenPlaceholder
                          }
                          className="h-8 font-mono text-xs"
                        />
                      </label>
                    </div>
                    <div className="flex flex-wrap items-end gap-3">
                      <label className="flex w-28 flex-col gap-1 text-xs text-muted-foreground">
                        {copy.remote.namedPort}
                        <Input
                          inputMode="numeric"
                          value={portValue}
                          onChange={(e) => setPortDraft(e.target.value)}
                          aria-invalid={!validPort}
                          className="h-8 font-mono text-xs"
                        />
                      </label>
                      {validPort ? (
                        <div className="flex flex-col gap-1 text-xs text-muted-foreground">
                          {copy.remote.namedOrigin}
                          <div className="flex h-8 items-center text-fg-2">
                            <CopyValue value={`http://127.0.0.1:${port}`} label={copy.remote.namedOrigin} />
                          </div>
                        </div>
                      ) : (
                        <span role="alert" className="pb-2 text-xs text-destructive">{copy.remote.namedPortInvalid}</span>
                      )}
                    </div>
                    {config.tunnelMode === "named" && !config.publicPort && (
                      <p className="text-xs text-warning">{copy.remote.namedPortUnsaved}</p>
                    )}
                    <div className="flex justify-end gap-2">
                      {draftMode === "named" && (
                        <Button type="button" variant="ghost" size="xs" disabled={busy} onClick={cancelNamedDraft}>
                          {copy.remote.namedCancel}
                        </Button>
                      )}
                      <Button
                        type="button"
                        variant="outline"
                        size="xs"
                        disabled={
                          busy || !validPort || !hostValue.trim() || (!config.namedTunnelTokenConfigured && !namedToken.trim())
                        }
                        onClick={saveNamed}
                      >
                        {copy.remote.namedSave}
                      </Button>
                    </div>
                  </div>
                )}

                <PrefRow
                  warn={!status.cloudflared.installed}
                  label={copy.remote.cloudflaredTitle}
                  hint={
                    status.cloudflared.installed
                      ? copy.remote.cloudflaredInstalled(status.cloudflared.version, status.cloudflared.managed)
                      : copy.remote.cloudflaredMissing
                  }
                >
                  {!status.cloudflared.installed && (
                    <Button
                      type="button"
                      variant="outline"
                      size="xs"
                      disabled={busy || status.cloudflared.downloading}
                      onClick={handleDownload}
                    >
                      {status.cloudflared.downloading ? (
                        <Spinner data-icon="inline-start" aria-hidden />
                      ) : (
                        <DownloadIcon data-icon="inline-start" />
                      )}
                      {status.cloudflared.downloading
                        ? copy.remote.cloudflaredDownloading
                        : copy.remote.cloudflaredDownload}
                    </Button>
                  )}
                </PrefRow>

                <PrefRow
                  warn={status.tunnelState === "error" || status.tunnelState === "reconnecting"}
                  label={
                    <span className="inline-flex items-center gap-1.5">
                      <StatusDot tone={tunnelTone(status.tunnelState)} />
                      <span>
                        {copy.remote.tunnelStateTitle} · {copy.remote.tunnelState[status.tunnelState]}
                      </span>
                    </span>
                  }
                  hint={
                    status.tunnelState === "reconnecting"
                      ? copy.remote.tunnelReconnectHint(status.reconnectAttempt, status.nextRetrySec)
                      : status.listenAddr
                        ? `http://${status.listenAddr}`
                        : copy.remote.publicUrlEmpty
                  }
                >
                  <Button
                    type="button"
                    variant="outline"
                    size="xs"
                    disabled={busy || !status.cloudflared.installed}
                    onClick={handleStartStop}
                  >
                    {status.running ? (
                      <SquareIcon data-icon="inline-start" />
                    ) : (
                      <PlayIcon data-icon="inline-start" />
                    )}
                    {status.running ? copy.remote.tunnelStop : copy.remote.tunnelStart}
                  </Button>
                </PrefRow>

                {status.publicUrlChanged && (
                  <PrefRow
                    warn
                    label={copy.remote.quickUrlChangedTitle}
                    hint={copy.remote.quickUrlChangedHint}
                  />
                )}
              </>
            )}

            <PrefRow
              label={copy.remote.directUrlsTitle}
              hint={temporaryUrl && draftMode === "named"
                ? copy.remote.namedDraftHint
                : temporaryUrl ? copy.remote.quickCopyHint : copy.remote.directUrlsHint}
            >
              <Button type="button" variant="outline" size="xs" disabled={busy} onClick={() => setNewDirectOpen(true)}>
                <PlusIcon data-icon="inline-start" />
                {copy.remote.directUrlAdd}
              </Button>
            </PrefRow>

            {directClients.map((client) => {
              const masked = formatMaskedDirectUrl(activeBaseUrl, client.tokenPrefix)
              const scopeText = client.revoked
                ? copy.remote.clientRevoked
                : client.assetGrants.length === 0 && client.projectGrants.length === 0
                  ? copy.remote.directUrlEmptyScope
                  : copy.remote.clientGrantSummary(client.assetGrants.length, client.projectGrants.length)
              const usageText = client.lastUsedAt
                ? copy.remote.directUrlLastUsed(formatRelative(client.lastUsedAt), client.capabilities.clientName)
                : copy.remote.directUrlUnused
              return (
                <PrefRow
                  key={client.id}
                  warn={client.hubSyncState === "pending-sync"}
                  label={
                    <span className="flex flex-wrap items-baseline gap-x-1.5">
                      <span className={client.revoked ? "text-muted-foreground line-through" : undefined}>
                        {client.name}
                      </span>
                      <span className="text-xs font-normal text-muted-foreground">· {scopeText}</span>
                      {client.hubSyncState === "pending-sync" && (
                        <span className="text-xs font-normal text-warning">
                          · {client.revoked ? copy.remote.clientRevokePendingSync : copy.remote.directUrlPendingSync}
                        </span>
                      )}
                    </span>
                  }
                  hint={
                    <span className="flex flex-col gap-0.5">
                      <span className="truncate font-mono text-xs text-fg-2">
                        {client.revoked
                          ? copy.remote.directUrlMeta(client.tokenPrefix)
                          : (masked ?? copy.remote.directUrlMaskedEmpty(client.tokenPrefix))}
                      </span>
                      <span>{usageText}</span>
                    </span>
                  }
                >
                  {client.revoked ? (
                    <span
                      className={
                        client.hubSyncState === "pending-sync"
                          ? "text-xs text-warning"
                          : "text-xs text-muted-foreground"
                      }
                    >
                      {client.hubSyncState === "pending-sync"
                        ? copy.remote.clientRevokePendingSync
                        : copy.remote.clientRevoked}
                    </span>
                  ) : (
                    <>
                      <Button
                        type="button"
                        size="xs"
                        disabled={busy || copyingId === client.id || !activeBaseUrl}
                        title={!activeBaseUrl ? copy.remote.directUrlNoHttps : undefined}
                        onClick={() => void handleCopyDirectUrl(client)}
                      >
                        {copyingId === client.id ? (
                          <Spinner data-icon="inline-start" aria-hidden />
                        ) : (
                          <CopyIcon data-icon="inline-start" />
                        )}
                        {copyingId === client.id ? copy.remote.directUrlCopying : copy.remote.directUrlCopy}
                      </Button>
                      <Button
                        type="button"
                        variant="outline"
                        size="xs"
                        onClick={() => setManageClient(client)}
                      >
                        {copy.remote.directUrlScope}
                      </Button>
                      <DropdownMenu>
                        <DropdownMenuTrigger
                          render={
                            <Button
                              type="button"
                              variant="ghost"
                              size="icon-xs"
                              aria-label={copy.remote.directUrlMoreAria(client.name)}
                            />
                          }
                        >
                          <EllipsisIcon />
                        </DropdownMenuTrigger>
                        <DropdownMenuContent align="end" className="w-auto min-w-40">
                          <DropdownMenuGroup>
                            <DropdownMenuItem onClick={() => setResetTarget(client)}>
                              <RotateCcwIcon />
                              {copy.remote.directUrlReset}
                            </DropdownMenuItem>
                            <DropdownMenuItem onClick={() => setNewDirectOpen(true)}>
                              <PlusIcon />
                              {copy.remote.directUrlAdd}
                            </DropdownMenuItem>
                          </DropdownMenuGroup>
                          <DropdownMenuSeparator />
                          <DropdownMenuGroup>
                            <DropdownMenuItem variant="destructive" onClick={() => setRevokeTarget(client)}>
                              <Trash2Icon />
                              {copy.remote.clientRevoke}
                            </DropdownMenuItem>
                          </DropdownMenuGroup>
                        </DropdownMenuContent>
                      </DropdownMenu>
                    </>
                  )}
                </PrefRow>
              )
            })}

            <ListNote icon={<InfoIcon />}>{copy.remote.directUrlSecurityNote}</ListNote>

            <FoldRow
              label={copy.remote.compatFoldTitle}
              hint={copy.remote.compatFoldHint(activeLegacy.length)}
            >
              {legacyMcpUrl && (
                <PrefRow label={copy.remote.publicUrlTitle}>
                  <CopyValue value={legacyMcpUrl} label={copy.remote.publicUrlTitle} className="max-w-80" />
                </PrefRow>
              )}

              {config.runningMode === "local-tunnel" && (
                <PrefRow label={copy.remote.allowUnauthInitTitle} hint={copy.remote.allowUnauthInitHint}>
                  <Switch
                    checked={config.allowUnauthenticatedInitialize}
                    disabled={busy}
                    onCheckedChange={(on) =>
                      void useRemoteStore
                        .getState()
                        .updateConfig({
                          expectedRevision: config.revision,
                          allowUnauthenticatedInitialize: on,
                        })
                        .catch(toastError)
                    }
                    aria-label={copy.remote.allowUnauthInitTitle}
                  />
                </PrefRow>
              )}

              <PrefRow label={copy.remote.clientsTitle} hint={copy.remote.clientsHint}>
                <Button type="button" variant="outline" size="xs" onClick={() => setNewClientOpen(true)}>
                  <PlusIcon data-icon="inline-start" />
                  {copy.remote.addClient}
                </Button>
                {activeClients.length > 0 && (
                  <Button
                    type="button"
                    variant="ghost"
                    size="xs"
                    disabled={busy}
                    onClick={() => setConfirmRotateAll(true)}
                  >
                    <RotateCcwIcon data-icon="inline-start" />
                    {copy.remote.rotateAll}
                  </Button>
                )}
              </PrefRow>

              {legacyClients.length === 0 ? (
                <p className="px-3.5 py-3 text-xs text-muted-foreground">{copy.remote.noClients}</p>
              ) : (
                legacyClients.map((client) => {
                  const capText = client.capabilities.verified
                    ? copy.remote.clientCapVerified(client.capabilities.supportsElicitation)
                    : copy.remote.clientCapUnverified
                  const meta = [
                    copy.remote.preset[client.preset],
                    copy.remote.authMethodShort[client.authMethod],
                    client.revoked
                      ? copy.remote.clientRevoked
                      : copy.remote.clientGrantSummary(client.assetGrants.length, client.projectGrants.length),
                  ].join(" · ")
                  return (
                    <PrefRow
                      key={client.id}
                      warn={client.hubSyncState === "pending-sync"}
                      label={
                        <span className="flex flex-wrap items-baseline gap-x-1.5">
                          <span className={client.revoked ? "text-muted-foreground line-through" : undefined}>
                            {client.name}
                          </span>
                          <span className="text-xs font-normal text-muted-foreground">· {meta}</span>
                          {client.hubSyncState === "pending-sync" && (
                            <span className="text-xs font-normal text-warning">
                              · {copy.remote.clientRevokePendingSync}
                            </span>
                          )}
                        </span>
                      }
                      hint={
                        client.lastUsedAt
                          ? `${formatRelative(client.lastUsedAt)} · ${capText}`
                          : capText
                      }
                    >
                      {client.revoked ? (
                        <span
                          className={
                            client.hubSyncState === "pending-sync"
                              ? "text-xs text-warning"
                              : "text-xs text-muted-foreground"
                          }
                        >
                          {client.hubSyncState === "pending-sync"
                            ? copy.remote.clientRevokePendingSync
                            : copy.remote.clientRevoked}
                        </span>
                      ) : (
                        <>
                          <Button
                            type="button"
                            variant="ghost"
                            size="xs"
                            disabled={testingId === client.id}
                            onClick={() => handleTestClient(client)}
                          >
                            {testingId === client.id && <Spinner data-icon="inline-start" aria-hidden />}
                            {testingId === client.id ? copy.remote.clientTesting : copy.remote.clientTest}
                          </Button>
                          <Button
                            type="button"
                            variant="outline"
                            size="xs"
                            onClick={() => setManageClient(client)}
                          >
                            {copy.remote.clientManage}
                          </Button>
                          <Button
                            type="button"
                            variant="ghost"
                            size="xs"
                            onClick={() => setRevokeTarget(client)}
                          >
                            {copy.remote.clientRevoke}
                          </Button>
                        </>
                      )}
                    </PrefRow>
                  )
                })
              )}
            </FoldRow>
          </>
        )}
      </ListGroup>

      {newDirectOpen && <NewDirectUrlDialog onClose={() => setNewDirectOpen(false)} />}
      {newClientOpen && <NewRemoteClientDialog onClose={() => setNewClientOpen(false)} />}
      {manageClient && (
        <RemoteClientGrantsDialog client={manageClient} onClose={() => setManageClient(null)} />
      )}

      <AlertDialog open={!!resetTarget} onOpenChange={(o) => !o && setResetTarget(null)}>
        <AlertDialogContent size="sm">
          <AlertDialogHeader>
            <AlertDialogTitle>
              {resetTarget ? copy.remote.directUrlResetTitle(resetTarget.name) : ""}
            </AlertDialogTitle>
            <AlertDialogDescription>{copy.remote.directUrlResetDescription}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{copy.common.cancel}</AlertDialogCancel>
            <AlertDialogAction variant="destructive" onClick={handleResetDirectUrl}>
              {copy.remote.directUrlResetConfirm}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>

      <AlertDialog open={!!revokeTarget} onOpenChange={(o) => !o && setRevokeTarget(null)}>
        <AlertDialogContent size="sm">
          <AlertDialogHeader>
            <AlertDialogTitle>
              {revokeTarget
                ? revokeTarget.authMethod === "direct-url"
                  ? copy.remote.directUrlRevokeTitle(revokeTarget.name)
                  : copy.remote.clientRevokeTitle(revokeTarget.name)
                : ""}
            </AlertDialogTitle>
            <AlertDialogDescription>
              {revokeTarget?.authMethod === "direct-url"
                ? copy.remote.directUrlRevokeDescription
                : copy.remote.clientRevokeDescription}
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{copy.common.cancel}</AlertDialogCancel>
            <AlertDialogAction variant="destructive" onClick={handleRevokeClient}>
              {copy.remote.clientRevoke}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>

      <AlertDialog open={confirmRotateAll} onOpenChange={setConfirmRotateAll}>
        <AlertDialogContent size="sm">
          <AlertDialogHeader>
            <AlertDialogTitle>{copy.remote.rotateAllTitle}</AlertDialogTitle>
            <AlertDialogDescription>{copy.remote.rotateAllDescription}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{copy.common.cancel}</AlertDialogCancel>
            <AlertDialogAction variant="destructive" onClick={handleRotateAll}>
              {copy.remote.rotateAllConfirm}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </>
  )
}
