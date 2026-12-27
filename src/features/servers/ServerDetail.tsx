import { ActivityIcon, CopyIcon, FolderOpenIcon, PencilIcon, RadarIcon, TerminalIcon } from "lucide-react"
import { useRef, useState } from "react"
import { FormProvider } from "react-hook-form"
import type { ServerAsset } from "@/bindings"
import { CopyValue, FoldRow, ListGroup, PrefRow } from "@/components/app/SettingsList"
import { PROBE_STATE, TONE_TEXT } from "@/components/app/StateBadge"
import { Button } from "@/components/ui/button"
import { Spinner } from "@/components/ui/spinner"
import { toast } from "@/components/ui/toast"
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip"
import { ResourceKnowledgeMemoryGroup } from "@/features/activity/AssetMemoryGroup"
import { AssetProjectsGroup } from "@/features/projects/AssetProjectsGroup"
import { useMinuteTick } from "@/hooks/use-minute-tick"
import { copy } from "@/lib/copy"
import { formatRelative } from "@/lib/format"
import { ipc } from "@/lib/ipc"
import { keyHostPath, sshDirectCommand } from "@/lib/paths"
import { cn } from "@/lib/utils"
import { isProbing, useProbeStore } from "@/stores/probe"
import { useTargetStore } from "@/stores/targets"
import { useUIStore } from "@/stores/ui"
import { serverActions, toastError } from "./actions"
import { ConnectionDialog } from "./ConnectionDialog"
import { TestResult, useConnectionTest } from "./ConnectionTest"
import { DetailHeader, ServerProblems } from "./DetailHeader"
import { DetailPage, PermissionGroup, RecentActivityGroup, RulesGroup } from "./DetailParts"
import { DraftPreview } from "./DraftPreview"
import { CompileSummary } from "./InspectorParts"
import { MonitorGroup } from "./MonitorGroup"
import { ProfileDialog } from "./ProfileDialog"
import { SecretPasswordRow } from "./SecretPasswordRow"
import { ListeningPorts } from "./sections/ConnectionSection"
import { ServiceInventory } from "./sections/ServicesSection"
import { sortEnvs } from "./serverForm"
import { useAliasContext, useServerForm } from "./useServerForm"

function ProbeButton({ asset }: { asset: ServerAsset }) {
  const probing = useProbeStore((s) => isProbing(s, asset.id))
  return <Button variant="secondary" size="sm" onClick={() => (probing ? serverActions.cancelProbe(asset) : serverActions.probe(asset))}>{probing ? <Spinner data-icon="inline-start" aria-hidden /> : <RadarIcon data-icon="inline-start" />}{probing ? copy.detail.cancelProbe : copy.detail.probe}</Button>
}

function ConnectionFold({ asset, onEdit }: { asset: ServerAsset; onEdit: () => void }) {
  const [open, setOpen] = useState(false)
  const environments = useTargetStore((s) => s.environments)
  const c = asset.connection, r = c.resolved, imported = c.source === "imported"
  const host = imported ? r?.hostname : c.host, user = imported ? r?.user : c.user, port = imported ? r?.port : c.port
  const address = host ? `${user ? `${user}@` : ""}${host}${port && port !== 22 ? `:${port}` : ""}` : copy.common.none
  const jump = (imported ? r?.proxyJump : c.proxyJump) ?? null
  const method = c.auth?.method
  const authLabel =
    method === "key"
      ? c.auth?.generatedByCloudLink
        ? copy.detail.authMethodDetail.keyGenerated
        : copy.detail.authMethodDetail.keyCustom
      : method
        ? copy.detail.authMethod[method]
        : null
  const keyEntries =
    method === "key" && c.auth
      ? sortEnvs(Object.keys(c.auth.identityFile))
          .map((envId) => [envId, c.auth?.identityFile[envId]?.trim() ?? ""] as const)
          .filter(([, path]) => Boolean(path))
      : []
  const sshCmd = sshDirectCommand(asset)

  const copyPath = (path: string) =>
    void navigator.clipboard
      .writeText(path)
      .then(() => toast.add({ title: copy.detail.keyPathCopied }))
      .catch(() => undefined)

  const copySshCommand = () =>
    void navigator.clipboard
      .writeText(sshCmd)
      .then(() => toast.add({ title: copy.detail.sshCommandCopied }))
      .catch(() => undefined)

  return (
    <FoldRow
      id="detail-connection"
      triggerTestId="fold-connection"
      label={copy.detail.rows.connectionInfo}
      hint={<span className="font-mono">{c.sshAlias}</span>}
      open={open}
      onOpenChange={setOpen}
    >
      <PrefRow label={copy.detail.rows.sshHost} shrinkValue>
        <CopyValue value={c.sshAlias} label={copy.detail.rows.sshHost} />
      </PrefRow>
      <PrefRow
        label={copy.detail.rows.address}
        hint={imported ? copy.connection.importedFrom(sortEnvs(c.definedIn).map(copy.env.long).join("、")) : undefined}
        shrinkValue
      >
        <CopyValue value={address} label={copy.detail.rows.address} />
      </PrefRow>
      {authLabel && (
        <PrefRow label={copy.detail.rows.auth} shrinkValue>
          <span className="text-xs text-fg-2" data-testid="connection-auth-label">{authLabel}</span>
        </PrefRow>
      )}
      {keyEntries.map(([envId, path]) => {
        const keyLabel = copy.detail.rows.envKey(copy.env.long(envId))
        const envHome = environments.find((e) => e.id === envId)?.home
        const hostPath = keyHostPath(path, envId, envHome)
        return (
          <PrefRow key={envId} label={keyLabel} shrinkValue>
            <span
              className="group/copy inline-flex max-w-full min-w-0 items-center gap-1 font-mono text-xs select-text"
              data-testid={`connection-key-path-${envId}`}
            >
              <span className="min-w-0 truncate">{path}</span>
              <Tooltip>
                <TooltipTrigger
                  render={
                    <Button
                      type="button"
                      variant="ghost"
                      size="icon-xs"
                      className="text-ctl-fg hover:text-foreground"
                      aria-label={copy.detail.copyKeyPath(keyLabel)}
                      data-testid={`copy-key-path-${envId}`}
                      onClick={() => copyPath(path)}
                    />
                  }
                >
                  <CopyIcon />
                </TooltipTrigger>
                <TooltipContent>{copy.detail.copyPath}</TooltipContent>
              </Tooltip>
              {hostPath && (
                <Tooltip>
                  <TooltipTrigger
                    render={
                      <Button
                        type="button"
                        variant="ghost"
                        size="icon-xs"
                        className="text-ctl-fg hover:text-foreground"
                        aria-label={copy.detail.revealKeyPath(keyLabel)}
                        data-testid={`reveal-key-path-${envId}`}
                        onClick={() => void ipc.revealInDir(hostPath).catch(toastError)}
                      />
                    }
                  >
                    <FolderOpenIcon />
                  </TooltipTrigger>
                  <TooltipContent>{copy.common.reveal}</TooltipContent>
                </Tooltip>
              )}
            </span>
          </PrefRow>
        )
      })}
      {c.auth?.passwordSaved && <SecretPasswordRow key={`${asset.id}:${open ? "open" : "closed"}`} assetId={asset.id} />}
      <PrefRow label={copy.detail.rows.jump} shrinkValue>
        {jump ? <CopyValue value={jump} label={copy.detail.rows.jump} /> : <span className="text-xs text-muted-foreground">{copy.common.none}</span>}
      </PrefRow>
      <div className="flex flex-wrap items-center gap-2 px-3.5 py-2">
        <Button type="button" variant="secondary" size="sm" onClick={onEdit} data-testid="connection-edit-btn">
          <PencilIcon data-icon="inline-start" />
          {imported ? copy.detail.editExport : copy.detail.editConnection}
        </Button>
        <Button type="button" variant="ghost" size="sm" onClick={copySshCommand} data-testid="connection-copy-ssh-btn">
          <TerminalIcon data-icon="inline-start" />
          {copy.detail.copySshCommand}
        </Button>
      </div>
    </FoldRow>
  )
}

function probeStatusSummary(asset: ServerAsset, probing: boolean, now: number): string {
  if (probing) return copy.probing
  const { status, lastSuccessAt } = asset.probe
  if (status === "never") return copy.detail.neverProbed
  if (status === "failed") return copy.detail.probeFailed
  if (!lastSuccessAt) return copy.probeState[status]
  return (status === "stale" ? copy.detail.staleAt : copy.detail.probedAt)(formatRelative(lastSuccessAt, now))
}

function ProbedFold({ asset }: { asset: ServerAsset }) {
  const probing = useProbeStore((s) => isProbing(s, asset.id))
  const now = useMinuteTick()
  const probeTone = probing ? "neutral" : PROBE_STATE[asset.probe.status].tone
  const probeLabel = probeStatusSummary(asset, probing, now)
  const summary = copy.detail.probedSummary(asset.services.length, asset.services.filter((x) => x.critical).length, asset.paths.length, asset.listeningPorts.length)
  return (
    <FoldRow id="detail-probed" triggerTestId="fold-probed" label={copy.detail.groups.probed} hint={`${probeLabel} · ${summary}`}>
      <PrefRow label={copy.probeState[asset.probe.status]}>
        <div className="flex flex-wrap items-center justify-end gap-2">
          <span className={cn("inline-flex items-center gap-1.5 text-xs", TONE_TEXT[probeTone])} data-testid="probed-status-text">
            {probing && <Spinner className="size-3.5" aria-hidden />}
            {probeLabel}
          </span>
          <ProbeButton asset={asset} />
        </div>
      </PrefRow>
      <PrefRow label={copy.detail.groups.services} block><ServiceInventory services={asset.services} /></PrefRow>
      <PrefRow label={copy.detail.groups.paths} block>
        {asset.paths.length ? <ul className="flex flex-col gap-2">{asset.paths.map((p) => <li key={p.key} className="flex flex-col gap-0.5"><span className="text-xs text-fg-2">{p.label}</span><span className="font-mono text-xs wrap-anywhere select-text">{p.path}</span></li>)}</ul> : <span className="text-xs text-muted-foreground">{copy.paths.empty}</span>}
      </PrefRow>
      <PrefRow label={copy.connection.listening} block><ListeningPorts asset={asset} /></PrefRow>
    </FoldRow>
  )
}

function ServerGroup({ asset, onEdit }: { asset: ServerAsset; onEdit: () => void }) {
  return (
    <ListGroup
      id="detail-server"
      title={copy.detail.groups.server}
      action={
        <Button
          type="button"
          variant="ghost"
          size="sm"
          onClick={() => useUIStore.getState().openHealthServer(asset.id)}
          data-testid="detail-open-health-btn"
        >
          <ActivityIcon data-icon="inline-start" />
          {copy.nav.health}
        </Button>
      }
    >
      <MonitorGroup asset={asset} embedded />
      <ConnectionFold key={asset.id} asset={asset} onEdit={onEdit} />
      <ProbedFold key={`probed:${asset.id}`} asset={asset} />
    </ListGroup>
  )
}

/** 资料以查看为主；更多 → 编辑资料/连接均在当前详情上打开居中弹窗（P8 D6）。 */
export function ServerDetail({ asset }: { asset: ServerAsset }) {
  const ctx = useAliasContext(asset.id)
  const form = useServerForm(asset, ctx)
  const titleRef = useRef<HTMLHeadingElement>(null)
  const conn = useConnectionTest(form, asset.id, asset.id)
  const [editor, setEditor] = useState<"connection" | "profile" | null>(null)
  const pendingEdit = useUIStore((s) => (s.pendingEdit?.assetId === asset.id ? s.pendingEdit.kind : null))
  const activeEditor = editor ?? pendingEdit
  const closeEditor = () => {
    setEditor(null)
    useUIStore.getState().consumePendingEdit(asset.id)
  }
  const edit = () => setEditor("connection")
  const runTest = () => void conn.run()
  const convert = () => void serverActions.convertToKey(asset.id)
  return (
    <FormProvider {...form}>
      <DetailPage>
        <DetailHeader asset={asset} name={asset.name} titleRef={titleRef} conn={conn} onTest={runTest} onEditConnection={edit} onEditProfile={() => setEditor("profile")} />
        <TestResult className="empty:hidden" test={conn.test} current={conn.current} method={conn.method} assetId={asset.id} onConvert={convert} />
        <div className="empty:hidden"><CompileSummary asset={asset} dirty={form.formState.isDirty} /></div>
        <PermissionGroup asset={asset} problems={<ServerProblems asset={asset} onTest={runTest} onConvert={convert} onEdit={edit} />} />
        <AssetProjectsGroup assetId={asset.id} />
        <ServerGroup asset={asset} onEdit={edit} />
        <ResourceKnowledgeMemoryGroup asset={asset} onEditProfile={() => setEditor("profile")} />
        <RulesGroup rules={asset.guardrails.rules} />
        <RecentActivityGroup assetId={asset.id} />
      </DetailPage>
      <ConnectionDialog asset={asset} open={activeEditor === "connection"} onOpenChange={(open) => !open && closeEditor()} />
      {activeEditor === "profile" && <ProfileDialog asset={asset} onClose={closeEditor} />}
      <DraftPreview control={form.control} asset={asset} dirty={form.formState.isDirty} />
    </FormProvider>
  )
}
