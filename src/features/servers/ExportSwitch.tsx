import { Controller, useFormContext } from "react-hook-form"

import { PrefRow } from "@/components/app/SettingsList"
import { Switch } from "@/components/ui/switch"
import type { ServerFormValues } from "@/lib/schemas"

/** 导出开关（F-105，P18 回归标准 PrefRow：左名称说明、右开关） */
export function ExportSwitch({
  name,
  label,
  hint,
}: {
  name: `export.${keyof ServerFormValues["export"]}`
  label: string
  hint: string
}) {
  const { control } = useFormContext<ServerFormValues>()
  const id = `switch-${name.replace(".", "-")}`
  return (
    <PrefRow label={label} labelFor={id} hint={hint} hintId={`${id}-hint`}>
      <Controller
        name={name}
        control={control}
        render={({ field }) => (
          <Switch id={id} checked={field.value} onCheckedChange={field.onChange} aria-describedby={`${id}-hint`} />
        )}
      />
    </PrefRow>
  )
}
