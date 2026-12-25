import { RotateCcwIcon } from "lucide-react"
import { useState } from "react"

import type { ExecutionPreference, Project, ProjectExecutionPreference } from "@/bindings"
import { ListGroup, PrefRow } from "@/components/app/SettingsList"
import { Button } from "@/components/ui/button"
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select"
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group"
import { toast } from "@/components/ui/toast"
import { toastError } from "@/features/servers/actions"
import { copy } from "@/lib/copy"
import { selectEffectiveExecutionPref, useDelegationStore } from "@/stores/delegation"
import { useProjectStore } from "@/stores/projects"

const INHERIT = "__inherit__"

type ModeChoice = typeof INHERIT | ExecutionPreference
const MODE_CHOICES: ModeChoice[] = [INHERIT, "ask-as-needed", "prefer-direct", "prefer-delegate"]

export function ProjectExecutionSection({ project }: { project: Project }) {
  const overview = useDelegationStore((s) => s.overview)
  const [saving, setSaving] = useState(false)

  const effective = selectEffectiveExecutionPref(overview?.config, project.executionPref)
  const hasOverride =
    project.executionPref.mode != null ||
    project.executionPref.defaultDeviceId != null ||
    project.executionPref.defaultExecutorId != null
  const availableExecutors = (overview?.executors ?? []).filter((e) => e.available)
  const currentModeChoice: ModeChoice = project.executionPref.mode ?? INHERIT

  const savePref = (next: ProjectExecutionPreference, restored = false) => {
    setSaving(true)
    void useProjectStore
      .getState()
      .updateExecutionPref({
        projectId: project.id,
        executionPref: next,
        explicitUserIntent: true,
      })
      .then(() =>
        toast.add({
          title: restored ? copy.delegation.projectPrefRestoredToast : copy.delegation.projectPrefSavedToast,
        })
      )
      .catch(toastError)
      .finally(() => setSaving(false))
  }

  return (
    <ListGroup
      id="project-execution"
      title={copy.delegation.projectPrefGroup}
      action={
        hasOverride ? (
          <Button
            type="button"
            variant="ghost"
            size="xs"
            disabled={saving}
            onClick={() => savePref({}, true)}
          >
            <RotateCcwIcon data-icon="inline-start" />
            {copy.delegation.projectPrefRestore}
          </Button>
        ) : undefined
      }
    >
      <PrefRow
        label={copy.delegation.projectPrefTitle}
        hint={copy.delegation.projectPrefEffective(copy.delegation.pref[effective.mode], effective.modeInherited)}
      >
        <ToggleGroup
          aria-label={copy.delegation.projectPrefTitle}
          variant="segmented"
          size="segmented"
          spacing={0}
          value={[currentModeChoice]}
          onValueChange={(vals) => {
            const v = vals[0] as ModeChoice | undefined
            if (!v || v === currentModeChoice) return
            savePref({
              ...project.executionPref,
              mode: v === INHERIT ? undefined : v,
            })
          }}
        >
          {MODE_CHOICES.map((choice) => (
            <ToggleGroupItem key={choice} value={choice} disabled={saving} className="px-2.5">
              {choice === INHERIT ? copy.delegation.projectPrefFollowGlobal : copy.delegation.pref[choice]}
            </ToggleGroupItem>
          ))}
        </ToggleGroup>
      </PrefRow>

      {overview && (
        <PrefRow label={copy.delegation.defaultExecutorTitle}>
          <Select
            value={project.executionPref.defaultExecutorId ?? INHERIT}
            disabled={saving}
            onValueChange={(v) =>
              savePref({
                ...project.executionPref,
                defaultExecutorId: v === INHERIT ? undefined : (v as string),
              })
            }
          >
            <SelectTrigger size="sm" aria-label={copy.delegation.defaultExecutorTitle} className="w-52">
              <SelectValue>
                {(v: string) =>
                  v === INHERIT
                    ? copy.delegation.projectPrefFollowGlobal
                    : overview.executors.find((e) => e.id === v)?.label ?? copy.delegation.projectPrefFollowGlobal
                }
              </SelectValue>
            </SelectTrigger>
            <SelectContent>
              <SelectItem value={INHERIT}>{copy.delegation.projectPrefFollowGlobal}</SelectItem>
              {availableExecutors.map((ex) => (
                <SelectItem key={ex.id} value={ex.id}>
                  {ex.label}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </PrefRow>
      )}
    </ListGroup>
  )
}
