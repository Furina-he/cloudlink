import { CircleCheckIcon, CopyIcon, EyeIcon, EyeOffIcon, FolderOpenIcon, InfoIcon, TriangleAlertIcon } from "lucide-react"
import { useState } from "react"
import { Controller, useFormContext, useWatch } from "react-hook-form"

import type { EnvId, KeyCheck } from "@/bindings"
import { ListNote } from "@/components/app/SettingsList"
import { Button } from "@/components/ui/button"
import { Field, FieldDescription, FieldLabel, FieldLegend, FieldSet } from "@/components/ui/field"
import { InputGroup, InputGroupAddon, InputGroupButton, InputGroupInput } from "@/components/ui/input-group"
import { toast } from "@/components/ui/toast"
import { copy } from "@/lib/copy"
import { ipc } from "@/lib/ipc"
import { isUnderMnt, mntToWindows, toEnvPath } from "@/lib/paths"
import type { ServerFormValues } from "@/lib/schemas"
import { useAssetStore } from "@/stores/assets"
import { serverActions } from "./actions"
import { CopyKeyDialog, type CopyKeyRequest } from "./CopyKeyDialog"
import { forgetKeyCheck, useKeyCheck } from "./keyCheck"
import { PASSWORD_MASK } from "./SecretPasswordRow"
import { sortEnvs } from "./serverForm"
import { useAvailableEnvs } from "./useServerForm"
import { ValidationError } from "./ValidationError"

/** 预检结论的一行说明；没能检查（unchecked）时不显示 */
function keyCheckText(check: KeyCheck, wsl: boolean): { tone: "ok" | "warn" | "info"; text: string } | null {
  switch (check.status) {
    case "ok":
      return { tone: "ok", text: check.keyType && check.fingerprint ? copy.keyCheck.ok(check.keyType, check.fingerprint) : copy.keyCheck.okPlain }
    case "missing":
      return { tone: "warn", text: copy.keyCheck.missing }
    case "permissions":
      return { tone: "warn", text: wsl ? copy.keyCheck.permissionsWsl : copy.keyCheck.permissionsWindows }
    case "passphrase":
      return { tone: "info", text: copy.keyCheck.passphrase }
    case "putty":
      return { tone: "warn", text: copy.keyCheck.putty }
    case "public-key":
      return { tone: "warn", text: copy.keyCheck.publicKey }
    case "invalid":
      return { tone: "warn", text: copy.keyCheck.invalid }
    case "unchecked":
      return null
  }
}

/** 私钥路径下面的预检结果（F-108「检测常见问题」）；Windows 权限过宽时就地提供「复制到 ~/.ssh」 */
function KeyStatus({ id, env, path, hideWslPermissions, onCopy }: { id: string; env: EnvId; path: string; hideWslPermissions: boolean; onCopy: () => void }) {
  const check = useKeyCheck(env, path)
  const wsl = env.startsWith("wsl:")
  if (!check || (wsl && hideWslPermissions && check.status === "permissions")) return null
  const line = keyCheckText(check, wsl)
  if (!line) return null
  const Icon = line.tone === "ok" ? CircleCheckIcon : line.tone === "warn" ? TriangleAlertIcon : InfoIcon
  return (
    <div id={id} data-key-check={check.status} className="col-start-2 flex flex-wrap items-center gap-x-2 gap-y-1">
      <span className={line.tone === "warn" ? "flex min-w-0 items-start gap-1 text-xs text-warning" : "flex min-w-0 items-start gap-1 text-xs text-muted-foreground"}>
        <Icon className={line.tone === "ok" ? "mt-px size-3.5 shrink-0 text-success" : "mt-px size-3.5 shrink-0"} aria-hidden />
        <span className={line.tone === "ok" ? "font-mono break-all" : undefined}>{line.text}</span>
      </span>
      {check.status === "permissions" && !wsl && (
        <Button type="button" variant="outline" size="xs" onClick={onCopy}>
          <CopyIcon data-icon="inline-start" />
          {copy.keyCheck.fix}
        </Button>
      )}
    </div>
  )
}

/**
 * 私钥文件：每个写入的运行环境一行路径，带文件选择；WSL 的行可以「复制到 WSL」（F-108 AC4）。
 * compact（新建表单，PRD 6.5）：只留第一个运行环境的一行，WSL 的那一份添加后在详情里一键复制
 */
function KeyRows({
  assetId,
  compact,
  onPasswordCleared,
}: {
  assetId?: string
  compact?: boolean
  onPasswordCleared?: () => void
}) {
  const { control, getValues, setValue, formState: { errors } } = useFormContext<ServerFormValues>()
  const [definedIn, passwordSaved] = useWatch({ control, name: ["connection.definedIn", "connection.passwordSaved"] })
  const written = sortEnvs(
    useAvailableEnvs()
      .filter((e) => definedIn.includes(e.id))
      .map((e) => e.id)
  )
  const envs = compact ? written.slice(0, 1) : written
  const [copyReq, setCopyReq] = useState<CopyKeyRequest | null>(null)
  const error = errors.connection?.identityFile

  // 运行环境 id 带点号，不能拼进表单路径；整个记录一起更新
  const setKey = (env: EnvId, path: string) =>
    setValue("connection.identityFile", { ...getValues("connection.identityFile"), [env]: path }, { shouldDirty: true, shouldValidate: !!error })
  const pick = async (env: EnvId) => {
    const path = await ipc.pickFile()
    if (typeof path === "string") setKey(env, toEnvPath(path, env))
  }
  const requestCopy = (env: EnvId) => {
    const keys = getValues("connection.identityFile")
    const source = keys.windows?.trim() || mntToWindows(keys[env] ?? "") || ""
    if (!source) toast.add({ title: copy.copyKey.noSource, type: "warning" })
    else setCopyReq({ source, envId: env })
  }
  const copied = (env: EnvId, path: string) => {
    forgetKeyCheck(env, path)
    setKey(env, path)
  }
  const clearRetainedPassword = async () => {
    if (!assetId) return
    await serverActions.deletePassword(assetId)
    const a = useAssetStore.getState().byId[assetId]
    const next = (a?.type === "vps" && a.connection.auth?.passwordSaved) || false
    setValue("connection.passwordSaved", next)
    if (!next) onPasswordCleared?.()
  }

  return (
    <FieldSet className="min-w-0 gap-2" data-invalid={!!error || undefined}>
      <FieldLegend variant="label" className="mb-0">
        {copy.serverForm.key}
      </FieldLegend>
      <Controller
        name="connection.identityFile"
        control={control}
        render={({ field }) => (
          <div className={compact ? "grid grid-cols-[0_minmax(0,1fr)] items-center gap-y-2" : "grid grid-cols-[max-content_minmax(0,1fr)] items-center gap-x-3 gap-y-2"}>
            {envs.map((env, i) => {
              const value = field.value[env] ?? ""
              const wsl = env.startsWith("wsl:")
              const mnt = wsl && isUnderMnt(value)
              const id = `server-key-${i}`
              return (
                <div key={env} className="contents">
                  <FieldLabel htmlFor={id} className={compact ? "sr-only" : "text-xs font-normal text-muted-foreground"}>
                    {copy.env.long(env)}
                  </FieldLabel>
                  <InputGroup className="col-start-2">
                    <InputGroupInput
                      id={id}
                      ref={i === 0 ? field.ref : undefined}
                      value={value}
                      onChange={(e) => setKey(env, e.target.value)}
                      onBlur={field.onBlur}
                      aria-label={copy.serverForm.keyLabel(copy.env.long(env))}
                      aria-invalid={!!error || undefined}
                      aria-describedby={mnt ? `${id}-mnt` : `${id}-check`}
                      className="font-mono text-[12.5px]"
                      spellCheck={false}
                      autoComplete="off"
                    />
                    <InputGroupAddon align="inline-end">
                      <InputGroupButton size="xs" onClick={() => void pick(env)} aria-label={copy.serverForm.keyPickLabel(copy.env.long(env))}>
                        <FolderOpenIcon />
                        {copy.serverForm.keyPick}
                      </InputGroupButton>
                    </InputGroupAddon>
                  </InputGroup>
                  <KeyStatus id={`${id}-check`} env={env} path={value} hideWslPermissions={mnt} onCopy={() => requestCopy(env)} />
                  {wsl && !compact && (
                    <div className="col-start-2 flex flex-wrap items-center gap-x-2 gap-y-1">
                      {mnt && (
                        <span id={`${id}-mnt`} className="flex items-center gap-1 text-xs text-warning">
                          <TriangleAlertIcon className="size-3.5 shrink-0" aria-hidden />
                          {copy.serverForm.keyMntWarning}
                        </span>
                      )}
                      <Button type="button" variant="outline" size="xs" onClick={() => requestCopy(env)}>
                        <CopyIcon data-icon="inline-start" />
                        {copy.serverForm.copyToWsl}
                      </Button>
                    </div>
                  )}
                </div>
              )
            })}
          </div>
        )}
      />
      <ValidationError error={error} />
      {compact && written.some((env) => env.startsWith("wsl:")) && <p className="text-xs text-muted-foreground">{copy.create.keyHint}</p>}
      {assetId && !compact && passwordSaved && (
        <div
          className="flex items-center gap-2.5 rounded-lg bg-card-2 px-2.5 py-1.5 text-xs"
          data-testid="retained-password-row"
        >
          <span className="font-medium text-fg-2">{copy.connection.retainedPassword}</span>
          <span className="font-mono tracking-[0.06em] text-muted-foreground select-none">{PASSWORD_MASK}</span>
          <Button
            type="button"
            variant="ghost"
            size="xs"
            className="ml-auto"
            data-testid="clear-retained-password-btn"
            onClick={() => void clearRetainedPassword()}
          >
            {copy.connection.deletePassword}
          </Button>
        </div>
      )}
      <CopyKeyDialog request={copyReq} onClose={() => setCopyReq(null)} onCopied={copied} />
    </FieldSet>
  )
}

/** ssh-agent：安静 card-2 说明 + 各运行环境 ssh-add -l 检测到的密钥数 */
function AgentInfo() {
  const { control } = useFormContext<ServerFormValues>()
  const definedIn = useWatch({ control, name: "connection.definedIn" })
  const envs = useAvailableEnvs().filter((e) => definedIn.includes(e.id))
  return (
    <div className="flex flex-col gap-1 rounded-lg bg-card-2 px-3 py-2 text-xs text-muted-foreground">
      <p>{copy.serverForm.agentHint}</p>
      {envs.length > 0 && (
        <ul className="flex flex-col gap-0.5">
          {envs.map((e) => (
            <li key={e.id}>{copy.serverForm.agentKeys(copy.env.long(e.id), e.sshAgentKeys)}</li>
          ))}
        </ul>
      )}
    </div>
  )
}

/** 密码（F-108、P18）：只在这次请求里经 IPC 交给后端，存进系统凭据库；编辑态改用安静 card-2 ListNote */
function PasswordField({
  assetId,
  onPasswordCleared,
}: {
  assetId?: string
  onPasswordCleared?: () => void
}) {
  const { register, control, setValue, formState: { errors } } = useFormContext<ServerFormValues>()
  const saved = useWatch({ control, name: "connection.passwordSaved" })
  const [show, setShow] = useState(false)
  const error = errors.connection?.password

  const removeSaved = async () => {
    if (!assetId) return
    await serverActions.deletePassword(assetId)
    const a = useAssetStore.getState().byId[assetId]
    const next = (a?.type === "vps" && a.connection.auth?.passwordSaved) || false
    setValue("connection.passwordSaved", next)
    if (!next) onPasswordCleared?.()
  }

  return (
    <div className="flex flex-col gap-2.5">
      <Field data-invalid={!!error || undefined}>
        <FieldLabel htmlFor="server-password">{copy.serverForm.password}</FieldLabel>
        <InputGroup>
          <InputGroupInput
            id="server-password"
            type={show ? "text" : "password"}
            autoComplete="new-password"
            placeholder={saved ? copy.serverForm.passwordKeep : undefined}
            aria-invalid={!!error || undefined}
            aria-describedby={saved ? "server-password-saved" : undefined}
            {...register("connection.password")}
          />
          <InputGroupAddon align="inline-end">
            <InputGroupButton size="icon-xs" onClick={() => setShow((v) => !v)} aria-label={show ? copy.serverForm.hidePassword : copy.serverForm.showPassword}>
              {show ? <EyeOffIcon /> : <EyeIcon />}
            </InputGroupButton>
          </InputGroupAddon>
        </InputGroup>
        {saved && (
          <FieldDescription id="server-password-saved" className="flex flex-wrap items-center gap-2">
            {copy.connection.passwordSaved}
            {assetId && (
              <Button type="button" variant="link" size="xs" className="h-auto p-0 text-xs text-signal" onClick={() => void removeSaved()}>
                {copy.connection.deletePassword}
              </Button>
            )}
          </FieldDescription>
        )}
        <ValidationError error={error} />
      </Field>
      {assetId ? (
        <div className="overflow-hidden rounded-lg">
          <ListNote icon={<InfoIcon aria-hidden />}>{copy.serverForm.passwordAlert}</ListNote>
        </div>
      ) : (
        <p className="text-xs text-muted-foreground">{copy.create.passwordHint}</p>
      )}
    </div>
  )
}

/** 认证方式下面随之变化的字段 */
export function AuthFields({
  assetId,
  compact,
  onPasswordCleared,
}: {
  assetId?: string
  compact?: boolean
  onPasswordCleared?: () => void
}) {
  const { control } = useFormContext<ServerFormValues>()
  const method = useWatch({ control, name: "connection.method" })
  if (method === "key") return <KeyRows assetId={assetId} compact={compact} onPasswordCleared={onPasswordCleared} />
  if (method === "agent") return <AgentInfo />
  return <PasswordField assetId={assetId} onPasswordCleared={onPasswordCleared} />
}
