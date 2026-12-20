# Singapore database (sg-db)

> Mode: auto-ops | Snapshot: 2026-10-28

## Connect
Use `query` for inspection. For changes, choose `auto`, `exec` or `danger` as described in `references/execution.md`. Pass exactly one quoted remote command after `--`; the stable ID maps to the private SSH configuration. Do not replace this entry with a direct alias:

    'C:/Users/me/.cloudlink/bin/cloudlink-guard.exe' query --env 'windows' --asset 'ast_01JB3QSGDB' -- '<command>'

PowerShell:

    & 'C:/Users/me/.cloudlink/bin/cloudlink-guard.exe' query --env 'windows' --asset 'ast_01JB3QSGDB' -- '<command>'
- System: Debian 12 | 2 vCPU / 4 GB RAM
- Role: PostgreSQL and Redis for the API

## Guardrails (must follow)
1. Never run DROP, TRUNCATE or DELETE without WHERE
2. Stopping or restarting the `postgresql` service is high risk (critical); request the user's one-time approval through the CloudLink runner

## Key directories
| Key | Path | Purpose |
| --- | --- | --- |
| pg-data | `/var/lib/postgresql/16/main` | PostgreSQL data directory |

## Services
| Name | Kind | Image | Ports | Role | Critical |
| --- | --- | --- | --- | --- | --- |
| `postgresql` | systemd | - | - | Primary database | yes |
| `redis` | docker | `redis:7.4` | `127.0.0.1:6379->6379/tcp` | - | no |

## Single-file transfer
Only new destination paths, never overwrite, recurse, glob or resume. Upload is a write and binds the source digest; download follows no local links. Local CLI allows credential-file migration after user confirmation and tags the audit log; never write transferred secrets into shared memory or handoffs. Failure may leave remote partial data; do not delete user directories. The remote existence check is not an exclusive safe-publication guarantee.

    'C:/Users/me/.cloudlink/bin/cloudlink-guard.exe' put --env 'windows' --asset 'ast_01JB3QSGDB' -- '<localFile>' '<remoteFile>'
    'C:/Users/me/.cloudlink/bin/cloudlink-guard.exe' get --env 'windows' --asset 'ast_01JB3QSGDB' -- '<remoteFile>' '<localFile>'

Windows SFTP rejects remote braces (`{`, `}`) and backslashes before transfer because its batch parser cannot safely quote them. Choose a different new path, not a different execution tool.

PowerShell:

    & 'C:/Users/me/.cloudlink/bin/cloudlink-guard.exe' put --env 'windows' --asset 'ast_01JB3QSGDB' -- '<localFile>' '<remoteFile>'
    & 'C:/Users/me/.cloudlink/bin/cloudlink-guard.exe' get --env 'windows' --asset 'ast_01JB3QSGDB' -- '<remoteFile>' '<localFile>'

Live metrics such as free disk or memory are not recorded here; check them on the host when needed (e.g. `df -h`, `free -m`).
