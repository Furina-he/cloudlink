import { useMemo, useState } from "react"

import type { Project, ProjectRemoteAccess, RemoteClient } from "@/bindings"
import { ListGroup, PrefRow } from "@/components/app/SettingsList"
import { Button } from "@/components/ui/button"
import { Switch } from "@/components/ui/switch"
import { toast } from "@/components/ui/toast"
import { RemoteClientGrantsDialog } from "@/features/agents/RemoteClientDialogs"
import { toastError } from "@/features/servers/actions"
import { copy } from "@/lib/copy"
import { useProjectStore } from "@/stores/projects"
import { selectProjectRemoteClients, useRemoteStore } from "@/stores/remote"
import { useUIStore } from "@/stores/ui"

export function ProjectRemoteSection({ project }: { project: Project }) {
  const [saving, setSaving] = useState(false)
  const [manageClient, setManageClient] = useState<RemoteClient | null>(null)
  const remoteOverview = useRemoteStore((s) => s.overview)
  const ra = project.remoteAccess

  const activeClients = useMemo(
    () => (remoteOverview?.clients ?? []).filter((c) => !c.revoked),
    [remoteOverview?.clients]
  )
  const grantedClients = useMemo(
    () => selectProjectRemoteClients(remoteOverview?.clients ?? [], project.id),
    [remoteOverview?.clients, project.id]
  )
  const defaultManageTarget = useMemo(() => {
    const activeDirect = activeClients
      .filter((c) => c.authMethod === "direct-url")
      .sort((a, b) => (a.isDefault === b.isDefault ? 0 : a.isDefault ? -1 : 1))
    return activeDirect[0] ?? activeClients[0] ?? null
  }, [activeClients])

  const patch = (next: Partial<ProjectRemoteAccess>, toastMessage = copy.delegation.projectRemoteSavedToast) => {
    const merged: ProjectRemoteAccess = { ...ra, ...next }
    if (!merged.enabled) {
      merged.allowMetadata = false
      merged.allowWsRead = false
      merged.allowWsEdit = false
      merged.allowWsExec = false
      merged.allowDelegate = false
      merged.delegateOnly = false
    } else if (merged.delegateOnly) {
      merged.allowWsRead = false
      merged.allowWsEdit = false
      merged.allowWsExec = false
    }
    setSaving(true)
    void useProjectStore
      .getState()
      .updateRemoteAccess({
        projectId: project.id,
        remoteAccess: merged,
      })
      .then(() => toast.add({ title: toastMessage }))
      .catch(toastError)
      .finally(() => setSaving(false))
  }

  const revokeClientProject = (client: RemoteClient) => {
    setSaving(true)
    void useRemoteStore
      .getState()
      .updateClientGrants({
        clientId: client.id,
        expectedRevision: client.revision,
        assetGrants: client.assetGrants,
        projectGrants: client.projectGrants.filter((g) => g.projectId !== project.id),
        confirmedScopeExpansion: false,
      })
      .then(() => toast.add({ title: copy.remote.projectDirectRevokedToast(client.name, project.name) }))
      .catch(toastError)
      .finally(() => setSaving(false))
  }

  const remoteEnabled = Boolean(remoteOverview?.config.enabled)

  return (
    <>
      <ListGroup id="project-remote" title={copy.projects.groups.remote}>
        <PrefRow label={copy.delegation.projectRemoteTitle} hint={copy.delegation.projectRemoteHint}>
          {!ra.enabled && (
            <span className="text-xs text-muted-foreground">{copy.projects.remoteOff}</span>
          )}
          <Switch
            checked={ra.enabled}
            disabled={saving}
            onCheckedChange={(enabled) =>
              patch({
                enabled,
                ...(enabled ? { allowMetadata: true } : {}),
              })
            }
            aria-label={copy.delegation.projectRemoteTitle}
          />
        </PrefRow>

        {ra.enabled && (
          <>
            {remoteEnabled && (
              <>
                <PrefRow
                  label={copy.remote.projectDirectRowTitle}
                  hint={copy.remote.projectDirectSummary(
                    grantedClients.map((c) =>
                      c.tokenPrefix ? `${c.name} (${c.tokenPrefix}••••)` : c.name
                    )
                  )}
                >
                  {grantedClients.length === 1 && (
                    <Button
                      type="button"
                      variant="ghost"
                      size="xs"
                      disabled={saving}
                      onClick={() => revokeClientProject(grantedClients[0])}
                    >
                      {copy.remote.projectDirectRevoke}
                    </Button>
                  )}
                  {defaultManageTarget ? (
                    <Button
                      type="button"
                      variant="outline"
                      size="xs"
                      disabled={saving}
                      onClick={() => setManageClient(grantedClients[0] ?? defaultManageTarget)}
                    >
                      {copy.remote.projectDirectManage}
                    </Button>
                  ) : (
                    <Button
                      type="button"
                      variant="outline"
                      size="xs"
                      onClick={() => useUIStore.getState().setView("agents")}
                    >
                      {copy.agentSection.goAgents}
                    </Button>
                  )}
                </PrefRow>

                {grantedClients.length > 1 &&
                  grantedClients.map((client) => (
                    <PrefRow
                      key={client.id}
                      label={client.name}
                      hint={
                        client.authMethod === "direct-url"
                          ? copy.remote.directUrlMeta(client.tokenPrefix)
                          : `${copy.remote.preset[client.preset]} · ${copy.remote.authMethodShort[client.authMethod]}`
                      }
                    >
                      <Button
                        type="button"
                        variant="ghost"
                        size="xs"
                        disabled={saving}
                        onClick={() => revokeClientProject(client)}
                      >
                        {copy.remote.projectDirectRevoke}
                      </Button>
                      <Button
                        type="button"
                        variant="outline"
                        size="xs"
                        disabled={saving}
                        onClick={() => setManageClient(client)}
                      >
                        {copy.remote.projectDirectManage}
                      </Button>
                    </PrefRow>
                  ))}
              </>
            )}

            {ra.delegateOnly && (
              <PrefRow
                warn
                label={copy.delegation.projectDelegateOnlyPausedTitle}
                hint={copy.delegation.projectDelegateOnlyPausedHint}
              >
                <Button
                  type="button"
                  variant="outline"
                  size="xs"
                  disabled={saving}
                  onClick={() =>
                    patch({ delegateOnly: false }, copy.delegation.projectDelegateOnlyLiftedToast)
                  }
                >
                  {copy.delegation.projectDelegateOnlyLift}
                </Button>
              </PrefRow>
            )}
            <PrefRow label={copy.delegation.projectRemoteMeta}>
              <Switch
                checked={ra.allowMetadata}
                disabled={saving}
                onCheckedChange={(allowMetadata) => patch({ allowMetadata })}
                aria-label={copy.delegation.projectRemoteMeta}
              />
            </PrefRow>
            <PrefRow
              label={copy.delegation.projectRemoteWsRead}
              hint={copy.delegation.projectRemoteWsReadHint}
            >
              <Switch
                checked={!ra.delegateOnly && ra.allowWsRead}
                disabled={saving || ra.delegateOnly}
                onCheckedChange={(allowWsRead) => patch({ allowWsRead })}
                aria-label={copy.delegation.projectRemoteWsRead}
              />
            </PrefRow>
            <PrefRow
              label={copy.delegation.projectRemoteWsEdit}
              hint={copy.delegation.projectRemoteWsEditHint}
            >
              <Switch
                checked={!ra.delegateOnly && ra.allowWsEdit}
                disabled={saving || ra.delegateOnly}
                onCheckedChange={(allowWsEdit) => patch({ allowWsEdit })}
                aria-label={copy.delegation.projectRemoteWsEdit}
              />
            </PrefRow>
            <PrefRow
              label={copy.delegation.projectRemoteWsExec}
              hint={copy.delegation.projectRemoteWsExecHint}
            >
              <Switch
                checked={!ra.delegateOnly && ra.allowWsExec}
                disabled={saving || ra.delegateOnly}
                onCheckedChange={(allowWsExec) => patch({ allowWsExec })}
                aria-label={copy.delegation.projectRemoteWsExec}
              />
            </PrefRow>
            <PrefRow
              label={copy.delegation.projectRemoteSummaryOnly}
              hint={copy.delegation.projectRemoteSummaryOnlyHint}
            >
              <Switch
                checked={ra.summaryOnly}
                disabled={saving}
                onCheckedChange={(summaryOnly) => patch({ summaryOnly })}
                aria-label={copy.delegation.projectRemoteSummaryOnly}
              />
            </PrefRow>
          </>
        )}
      </ListGroup>

      {manageClient && (
        <RemoteClientGrantsDialog client={manageClient} onClose={() => setManageClient(null)} />
      )}
    </>
  )
}
