import { useState } from "react"

import type { Project, ProjectRemoteAccess } from "@/bindings"
import { ListGroup, PrefRow } from "@/components/app/SettingsList"
import { Button } from "@/components/ui/button"
import { Switch } from "@/components/ui/switch"
import { toast } from "@/components/ui/toast"
import { toastError } from "@/features/servers/actions"
import { copy } from "@/lib/copy"
import { useProjectStore } from "@/stores/projects"

export function ProjectRemoteSection({ project }: { project: Project }) {
  const [saving, setSaving] = useState(false)
  const ra = project.remoteAccess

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

  return (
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
  )
}
