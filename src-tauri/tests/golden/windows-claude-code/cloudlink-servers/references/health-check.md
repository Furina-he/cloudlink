# Health check

Check the servers the user asked about; if none were named, check every server in the overview table. Read each server's details first and use its Connect entry for one remote command, then report one table: server, status (OK / attention / unreachable), findings. Do not fix anything; list suggested actions separately and wait for the user.

For every server, pass each quoted remote command below after `--` in its absolute CloudLink runner Connect entry. Do not replace that entry with direct SSH, in either mode. Keep the stable resource ID and use the PowerShell variant when applicable. Use `query` for these checks.

    ssh <alias> 'uptime; nproc; free -m; df -hP -x tmpfs -x devtmpfs -x overlay -x squashfs; docker ps -a --format "{{.Names}}\t{{.Status}}"; systemctl --failed --no-legend --plain; journalctl -p err --since "24 hours ago" --no-pager | tail -n 30'

Mark a server as attention when:
- any filesystem is at 85% or more
- available memory is under 10% of the total
- the 1-minute load is above the number of CPU cores
- a container is exited, restarting or unhealthy (compare with the services in the details file)
- a systemd unit has failed
- the same error repeats in the last 24 hours

Certificates: for each site in the server's details file, run on that server

    ssh <alias> 'echo | openssl s_client -connect 127.0.0.1:443 -servername <site> 2>/dev/null | openssl x509 -noout -enddate'

and mark certificates that expire within 14 days.

If a command is missing on a server (no docker, no systemd), skip it and say so. If a server is unreachable, report it and continue with the next one.

## Continuous health history
When continuous monitoring is enabled for a server, query cached historical metrics, anomaly events, and explicit collection gaps read-only through the same CloudLink runner (without recompiling this skill and strictly within this target's authorized resources):
- `<runner> monitor overview --env <env> --target <target> --window-hours 24`
- `<runner> monitor history --env <env> --target <target> --asset <asset-id> --window-hours 24`
- `<runner> monitor events --env <env> --target <target> --window-hours 24`

Report the returned source, observed time, coverage, and any collection gaps honestly; do not treat missing intervals as healthy.
