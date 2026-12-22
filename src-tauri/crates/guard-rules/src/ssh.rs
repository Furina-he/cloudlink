use crate::shell::{self, Simple};

pub(crate) fn credential_path(word: &str) -> bool {
    let lower = word.to_ascii_lowercase().replace('\\', "/");
    let path = lower.split_once('=').map_or(lower.as_str(), |(_, value)| value);
    path.split('/').any(|part| {
        part.starts_with(".env")
            || part == ".ssh"
            || part.starts_with("id_")
            || part.ends_with(".pem")
            || part.ends_with(".key")
            || part == "authorized_keys"
    }) || path.contains("/etc/shadow")
        || path.contains(".aws/credentials")
        || path.contains(".oci/config")
}

pub(crate) fn destination(word: &str) -> String {
    let word = word
        .strip_prefix("ssh://")
        .or_else(|| word.strip_prefix("sftp://"))
        .unwrap_or(word);
    let host = word.rsplit_once('@').map_or(word, |(_, host)| host);
    if host.starts_with('[') {
        return host
            .split_once(']')
            .map_or(host, |(h, _)| h.trim_start_matches('['))
            .to_ascii_lowercase();
    }
    if host.matches(':').count() <= 1 {
        host.split(':').next().unwrap_or(host).to_ascii_lowercase()
    } else {
        host.to_ascii_lowercase()
    }
}

#[derive(Default)]
pub(crate) struct Invocation {
    pub target: String,
    pub remote: String,
    pub no_contact: bool,
    pub unsupported: bool,
}

pub(crate) fn invocation(words: &[String]) -> Invocation {
    let mut out = Invocation::default();
    let mut i = 1;
    let mut options = true;
    while i < words.len() {
        let value = &words[i];
        if options && value == "--" {
            options = false;
            i += 1;
            continue;
        }
        if options && value.starts_with('-') && value != "-" {
            let chars: Vec<char> = value.chars().skip(1).collect();
            let mut n = 0;
            while n < chars.len() {
                let option = chars[n];
                if ['G', 'V', 'Q'].contains(&option) {
                    out.no_contact = true;
                }
                if ['L', 'R', 'D', 'W', 'w', 'N', 's', 'O'].contains(&option) {
                    out.unsupported = true;
                }
                if "BbcDEeFIiJLlmOopQRSWw".contains(option) {
                    let parameter = if n + 1 < chars.len() {
                        chars[n + 1..].iter().collect::<String>()
                    } else {
                        i += 1;
                        if let Some(parameter) = words.get(i) {
                            parameter.clone()
                        } else {
                            out.unsupported = true;
                            break;
                        }
                    };
                    if option == 'o' {
                        let setting = parameter.to_ascii_lowercase();
                        if [
                            "proxycommand",
                            "localcommand",
                            "remotecommand",
                            "hostname",
                            "controlpath",
                            "permitlocalcommand",
                            "forward",
                        ]
                        .iter()
                        .any(|s| setting.starts_with(s))
                        {
                            out.unsupported = true;
                        }
                    }
                    break;
                }
                if !"46AaCfGgKkMNnqsTtVvXxYy".contains(option) {
                    out.unsupported = true;
                }
                n += 1;
            }
            i += 1;
            continue;
        }
        out.target = destination(value);
        out.remote = words[i + 1..].join(" ");
        // Without --, OpenSSH can still interpret options after the destination.
        if options && words.get(i + 1).is_some_and(|v| v.starts_with('-')) {
            out.unsupported = true;
        }
        break;
    }
    out
}

/// Opaque scripts feed content CloudLink cannot inspect into an interpreter.
/// This is a text-level backstop for `curl … | sh`, `base64 -d … | sh`,
/// `eval "$(…)"`, and shell `-c "$(…)"`, including inside expansions.
pub(crate) fn opaque_script(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let segments: Vec<&str> = lower.split('|').collect();
    for pair in segments.windows(2) {
        let left = pair[0].trim();
        let right = pair[1].trim_start();
        let Some(word) = right.split_whitespace().next() else {
            continue;
        };
        if !["sh", "bash", "zsh", "dash"].contains(&word) || left.is_empty() {
            continue;
        }
        // A `-c` script is literal and judged normally; a bare shell (or `-s`)
        // reads content CloudLink cannot see.
        let rest = right[word.len()..].trim_start();
        let reads_stdin = rest.is_empty()
            || rest.starts_with("-s")
            || rest
                .split_whitespace()
                .all(|option| option.starts_with('-') && option != "-c" && option != "-lc" && option != "-ic");
        if reads_stdin {
            return true;
        }
    }
    if let Some(index) = lower.find("eval") {
        let rest = &lower[index + 4..];
        if rest.contains("$(") || rest.contains('`') {
            return true;
        }
    }
    for shell in ["sh", "bash", "zsh", "dash"] {
        let mut start = 0;
        while let Some(found) = lower[start..].find(shell) {
            let index = start + found;
            let before = lower[..index].chars().next_back();
            let after = lower[index + shell.len()..].chars().next();
            let boundary =
                before.is_none_or(|c| !c.is_ascii_alphanumeric()) && after.is_none_or(|c| !c.is_ascii_alphanumeric());
            if boundary {
                let rest = &lower[index + shell.len()..];
                let option = rest.trim_start();
                if option.starts_with("-c")
                    && option
                        .split_whitespace()
                        .nth(1)
                        .is_some_and(|word| word.contains("$(") || word.contains('`'))
                {
                    return true;
                }
            }
            start = index + shell.len();
        }
    }
    false
}

fn trim_shell_token(token: &str) -> &str {
    token.trim_matches(|c: char| matches!(c, '\'' | '"' | ',' | ';'))
}

fn segment_command_words(segment: &str) -> Vec<&str> {
    let raw: Vec<&str> = segment
        .split_whitespace()
        .map(trim_shell_token)
        .filter(|w| !w.is_empty())
        .collect();
    let mut i = 0;
    while i < raw.len() {
        let word = raw[i];
        let lower_word = word.to_ascii_lowercase();
        if matches!(
            lower_word.as_str(),
            "if" | "then" | "do" | "else" | "elif" | "fi" | "done" | "!" | "time"
        ) || shell::assignment(word).is_some()
        {
            i += 1;
            continue;
        }
        let bin = shell::binary(word).to_ascii_lowercase();
        match bin.as_str() {
            "sudo" => {
                i += 1;
                while i < raw.len() && raw[i].starts_with('-') {
                    let opt = raw[i];
                    i += 1;
                    if matches!(opt, "-u" | "-g" | "-C" | "-h" | "-p" | "-r" | "-t" | "-U") {
                        i += 1;
                    }
                }
            }
            "env" => {
                i += 1;
                while i < raw.len() {
                    let w = raw[i];
                    if w.starts_with('-') {
                        i += 1;
                        if matches!(w, "-u" | "-C" | "-S") {
                            i += 1;
                        }
                    } else if shell::assignment(w).is_some() {
                        i += 1;
                    } else {
                        break;
                    }
                }
            }
            "command" | "exec" | "nohup" => {
                i += 1;
                while i < raw.len() && raw[i].starts_with('-') {
                    i += 1;
                }
            }
            "nice" | "ionice" => {
                i += 1;
                while i < raw.len() && raw[i].starts_with('-') {
                    let opt = raw[i];
                    i += 1;
                    if matches!(opt, "-n" | "-c" | "-p") {
                        i += 1;
                    }
                }
            }
            "timeout" => {
                i += 1;
                while i < raw.len() && raw[i].starts_with('-') {
                    let opt = raw[i];
                    i += 1;
                    if matches!(opt, "-k" | "-s") {
                        i += 1;
                    }
                }
                if i < raw.len() {
                    i += 1; // duration
                }
            }
            "xargs" => {
                i += 1;
                while i < raw.len() && raw[i].starts_with('-') {
                    let opt = raw[i];
                    i += 1;
                    if matches!(opt, "-I" | "-n" | "-L" | "-P" | "-d" | "-E") {
                        i += 1;
                    }
                }
            }
            _ => break,
        }
    }
    raw.get(i..).unwrap_or_default().to_vec()
}

fn push_segments<'a>(text: &'a str, out: &mut Vec<&'a str>, depth: usize) {
    if depth > 4 {
        return;
    }
    for segment in text.split(['\n', ';', '|', '&', '(', ')', '`']) {
        let trimmed = segment.trim();
        if trimmed.is_empty() {
            continue;
        }
        out.push(trimmed);
        // Inspect inline `sh -c "..."` and `docker exec <container> ...` payloads even inside unparsed text.
        let words = segment_command_words(trimmed);
        if let Some(first) = words.first().copied() {
            let bin = shell::binary(first).to_ascii_lowercase();
            if matches!(bin.as_str(), "sh" | "bash" | "dash" | "zsh") {
                for flag in [" -c ", " -lc ", " -ic "] {
                    if let Some(pos) = trimmed.find(flag) {
                        let inner = trimmed[pos + flag.len()..].trim();
                        let inner = inner
                            .strip_prefix('\'')
                            .and_then(|s| s.strip_suffix('\''))
                            .or_else(|| inner.strip_prefix('"').and_then(|s| s.strip_suffix('"')))
                            .unwrap_or(inner);
                        push_segments(inner, out, depth + 1);
                    }
                }
            } else if bin == "docker"
                && words.get(1).is_some_and(|w| w.eq_ignore_ascii_case("exec"))
                && let Some(pos) = trimmed.find(" exec ")
            {
                let after_exec = trimmed[pos + " exec ".len()..].trim();
                let mut iter = after_exec.split_whitespace();
                let mut skip = 0usize;
                let mut seen_container = false;
                while let Some(tok) = iter.next() {
                    skip += 1;
                    if tok.starts_with('-') {
                        if matches!(
                            tok,
                            "-u" | "--user" | "-w" | "--workdir" | "-e" | "--env" | "--env-file" | "--detach-keys"
                        ) && iter.next().is_some()
                        {
                            skip += 1;
                        }
                        continue;
                    }
                    seen_container = true;
                    break;
                }
                if seen_container {
                    let mut rest = after_exec;
                    for _ in 0..skip {
                        rest = rest.trim_start();
                        if let Some(idx) = rest.find(char::is_whitespace) {
                            rest = &rest[idx..];
                        } else {
                            rest = "";
                            break;
                        }
                    }
                    let rest = rest.trim();
                    if !rest.is_empty() {
                        push_segments(rest, out, depth + 1);
                    }
                }
            }
        }
    }
}

fn is_destructive_rm_segment(words: &[&str]) -> bool {
    let Some(cmd) = words.first().copied() else {
        return false;
    };
    if !shell::binary(cmd).eq_ignore_ascii_case("rm") {
        return false;
    }
    let mut has_rf = false;
    let mut after_double_dash = false;
    let mut targets = Vec::new();
    for &word in &words[1..] {
        if !after_double_dash && word == "--" {
            after_double_dash = true;
            continue;
        }
        if !after_double_dash && word.starts_with('-') {
            if word.eq_ignore_ascii_case("--recursive")
                || word.eq_ignore_ascii_case("--force")
                || (!word.starts_with("--") && word[1..].chars().any(|c| matches!(c, 'r' | 'R' | 'f')))
            {
                has_rf = true;
            }
        } else {
            targets.push(word);
        }
    }
    if !has_rf {
        return false;
    }
    targets.into_iter().any(|raw_target| {
        let target = raw_target.to_ascii_lowercase();
        let parts: Vec<_> = target.split('/').filter(|p| !p.is_empty() && *p != ".").collect();
        target == "/"
            || target == "/*"
            || target == "~"
            || target == "~/"
            || target.starts_with("~/")
            || target.starts_with("$home")
            || target.starts_with("${home}")
            || target.starts_with("/var/lib")
            || target.starts_with("/home")
            || (target.starts_with('/') && (parts.len() <= 2 || parts.contains(&"..")))
    })
}

fn is_reboot_segment(words: &[&str]) -> bool {
    let Some(cmd) = words.first().map(|w| shell::binary(w).to_ascii_lowercase()) else {
        return false;
    };
    matches!(cmd.as_str(), "reboot" | "shutdown" | "poweroff" | "halt")
        || cmd == "init" && words.get(1).is_some_and(|w| matches!(*w, "0" | "6"))
        || cmd == "systemctl"
            && words.iter().skip(1).any(|w| {
                matches!(
                    w.to_ascii_lowercase().as_str(),
                    "reboot" | "poweroff" | "halt" | "kexec" | "rescue" | "emergency"
                )
            })
}

fn is_firewall_segment(words: &[&str]) -> bool {
    let Some(cmd) = words.first().map(|w| shell::binary(w).to_ascii_lowercase()) else {
        return false;
    };
    if !matches!(cmd.as_str(), "iptables" | "ip6tables" | "nft" | "ufw" | "firewall-cmd") {
        return false;
    }
    let owned: Vec<String> = words.iter().map(|w| (*w).to_string()).collect();
    !firewall_query(&owned)
}

fn is_ssh_config_segment(words: &[&str], segment: &str) -> bool {
    let Some(cmd) = words.first().map(|w| shell::binary(w).to_ascii_lowercase()) else {
        return false;
    };
    if matches!(cmd.as_str(), "systemctl" | "service" | "pkill" | "killall") {
        let disruptive = matches!(cmd.as_str(), "pkill" | "killall")
            || words.iter().skip(1).any(|w| {
                matches!(
                    w.to_ascii_lowercase().as_str(),
                    "stop" | "restart" | "kill" | "disable" | "mask" | "reload-or-restart"
                )
            });
        if disruptive
            && words
                .iter()
                .skip(1)
                .any(|w| matches!(w.to_ascii_lowercase().as_str(), "sshd" | "ssh" | "sshd.service" | "ssh.service"))
        {
            return true;
        }
    }
    let lower_seg = segment.to_ascii_lowercase();
    (lower_seg.contains("/etc/ssh/") || lower_seg.contains("sshd_config") || lower_seg.contains("authorized_keys"))
        && !matches!(cmd.as_str(), "cat" | "head" | "tail" | "less" | "grep" | "stat" | "ls")
}

/// Segment-aware backstop for unparsed SSH commands in auto-ops.
/// Avoids substring false positives such as `docker run --rm` + Nginx `location / {`
/// or config/comment text mentioning `remove` / `shutdown`.
pub(crate) fn ssh_conservative_scan(text: &str) -> Option<&'static str> {
    let lower = text.to_ascii_lowercase();
    let has = |needle: &str| lower.contains(needle);
    if opaque_script(text) {
        return Some("opaque-script");
    }
    let mut segments = Vec::new();
    push_segments(text, &mut segments, 0);
    let parsed_segments: Vec<(&str, Vec<&str>)> = segments
        .into_iter()
        .map(|seg| (seg, segment_command_words(seg)))
        .collect();
    if has("drop database")
        || has("drop schema")
        || has("drop table")
        || has("truncate table")
        || has("dropdatabase(")
        || parsed_segments.iter().any(|(seg, words)| {
            is_destructive_rm_segment(words)
                || words
                    .first()
                    .map(|w| shell::binary(w).to_ascii_lowercase())
                    .is_some_and(|cmd| {
                        cmd.starts_with("mkfs")
                            || matches!(cmd.as_str(), "wipefs" | "dropdb")
                            || cmd == "mysqladmin" && words.iter().skip(1).any(|w| w.eq_ignore_ascii_case("drop"))
                            || cmd == "dd"
                                && words
                                    .iter()
                                    .skip(1)
                                    .any(|w| w.to_ascii_lowercase().starts_with("of=/dev/"))
                            || cmd == "redis-cli"
                                && words
                                    .iter()
                                    .skip(1)
                                    .any(|w| w.eq_ignore_ascii_case("flushall") || w.eq_ignore_ascii_case("flushdb"))
                            || matches!(cmd.as_str(), "psql" | "mysql") && seg.to_ascii_lowercase().contains("delete from")
                    })
        })
    {
        return Some("data-delete");
    }
    if has("volume rm")
        || has("volume remove")
        || has("volume prune")
        || has("down -v")
        || has("down --volumes")
        || has("prune --volumes")
        || parsed_segments.iter().any(|(_, words)| {
            words
                .first()
                .is_some_and(|w| shell::binary(w).eq_ignore_ascii_case("kubectl"))
                && words.iter().any(|w| w.eq_ignore_ascii_case("delete"))
                && words.iter().any(|w| {
                    let wl = w.to_ascii_lowercase();
                    matches!(wl.as_str(), "pv" | "pvc" | "namespace" | "namespaces" | "--all") || wl.starts_with("--all=")
                })
        })
    {
        return Some("volume-delete");
    }
    if parsed_segments.iter().any(|(_, words)| is_reboot_segment(words)) {
        return Some("host-reboot");
    }
    if parsed_segments.iter().any(|(_, words)| is_firewall_segment(words)) {
        return Some("firewall");
    }
    if parsed_segments
        .iter()
        .any(|(seg, words)| is_ssh_config_segment(words, seg))
    {
        return Some("ssh-config");
    }
    None
}

/// When a cloud/GitHub CLI command structure is unparsed, scan for destructive CLI/SSH verbs
/// that must never run silently in auto-ops. Red lines are checked separately.
pub(crate) fn conservative_scan(text: &str) -> Option<&'static str> {
    if let Some(reason) = ssh_conservative_scan(text) {
        return Some(reason);
    }
    let lower = text.to_ascii_lowercase();
    let has = |needle: &str| lower.contains(needle);
    if has("release delete") || has("run delete") || has("gh api") && has("delete") {
        return Some("github-delete");
    }
    if [" delete ", " remove ", " purge ", " destroy ", " terminate "]
        .iter()
        .any(|verb| has(verb))
    {
        return Some("cli-destroy");
    }
    None
}

fn command_words(words: &[String]) -> &[String] {
    let i = shell::executable(words);
    words.get(i..).unwrap_or_default()
}

fn subcommand(words: &[String], start: usize, takes_value: &[&str]) -> usize {
    let mut i = start;
    while i < words.len() && words[i].starts_with('-') {
        if takes_value.contains(&words[i].as_str()) {
            i += 1;
        }
        i += 1;
    }
    i
}

fn docker_parts(words: &[String]) -> &[String] {
    let start = subcommand(
        words,
        1,
        &["-H", "--host", "--context", "-c", "--config", "--log-level"],
    );
    words.get(start..).unwrap_or_default()
}

fn compose_parts(parts: &[String]) -> &[String] {
    let start = subcommand(
        parts,
        1,
        &[
            "-f",
            "--file",
            "-p",
            "--project-name",
            "--project-directory",
            "--env-file",
            "--profile",
        ],
    );
    parts.get(start..).unwrap_or_default()
}

fn exec_inner(parts: &[String]) -> &[String] {
    let container = subcommand(
        parts,
        1,
        &[
            "-u",
            "--user",
            "-w",
            "--workdir",
            "-e",
            "--env",
            "--env-file",
            "--detach-keys",
        ],
    );
    parts.get(container + 1..).unwrap_or_default()
}

fn critical_match(word: &str, critical: &[String]) -> bool {
    let word = word.trim_start_matches('/').trim_end_matches(".service");
    critical
        .iter()
        .any(|c| c.trim_start_matches('/').trim_end_matches(".service") == word)
}

fn firewall_query(words: &[String]) -> bool {
    match words.first().map(|s| shell::binary(s)) {
        Some("iptables" | "ip6tables") => {
            words
                .iter()
                .any(|v| ["-L", "--list", "-S", "--list-rules"].contains(&v.as_str()))
                && !words.iter().any(|v| {
                    [
                        "-A",
                        "-I",
                        "-D",
                        "-F",
                        "-X",
                        "-P",
                        "-R",
                        "-N",
                        "-Z",
                        "--append",
                        "--insert",
                        "--delete",
                        "--flush",
                        "--policy",
                        "--replace",
                        "--new-chain",
                        "--zero",
                    ]
                    .contains(&v.as_str())
                })
        }
        Some("nft") => words.get(1).is_some_and(|v| v == "list"),
        Some("ufw") => words.get(1).is_some_and(|v| v == "status" || v == "show"),
        Some("firewall-cmd") => {
            words.iter().skip(1).any(|v| {
                v.starts_with("--list") || v.starts_with("--get") || v.starts_with("--query") || v == "--state"
            }) && words.iter().skip(1).all(|v| {
                v.starts_with("--list")
                    || v.starts_with("--get")
                    || v.starts_with("--query")
                    || v.starts_with("--zone=")
                    || v == "--state"
                    || v == "--permanent"
                    || v == "--quiet"
            })
        }
        _ => false,
    }
}

fn dangerous(words: &[String], critical: &[String], depth: usize) -> Option<&'static str> {
    if depth > 8 {
        return None;
    }
    if words.iter().any(|s| credential_path(s)) {
        return Some("credential-read");
    }
    let executable = shell::executable(words);
    if words
        .iter()
        .take(executable.saturating_add(1))
        .any(|word| matches!(shell::binary(word), "env" | "printenv"))
    {
        return Some("credential-read");
    }
    let words = command_words(words);
    let name = words.first().map(|s| shell::binary(s)).unwrap_or("");
    let all = words.join(" ").to_ascii_lowercase();
    if ["env", "printenv"].contains(&name)
        || name == "kubectl"
            && (words.iter().any(|word| {
                word.split([',', '/']).any(|part| ["secret", "secrets"].contains(&part))
                    || word == "--raw"
                    || word.starts_with("--raw=")
            }) || words.windows(2).any(|pair| pair[0] == "config" && pair[1] == "view"))
    {
        return Some("credential-read");
    }
    if ["sh", "bash", "dash", "zsh"].contains(&name)
        && let Some(i) = words.iter().position(|s| s == "-c" || s == "-lc")
        && let Some(script) = words.get(i + 1)
        && let Some(reason) = judge_inner(script, true, critical, false, depth + 1)
    {
        return Some(reason);
    }
    if name == "docker" {
        let parts = docker_parts(words);
        if parts.first().is_some_and(|s| s == "inspect") || parts.get(1).is_some_and(|s| s == "inspect") {
            return Some("credential-read");
        }
        if parts.first().is_some_and(|s| s == "exec") {
            return dangerous(exec_inner(parts), critical, depth + 1);
        }
        if parts.first().is_some_and(|s| s == "volume")
            && parts.get(1).is_some_and(|s| s == "rm" || s == "remove" || s == "prune")
            || parts.first().is_some_and(|s| s == "system")
                && parts.get(1).is_some_and(|s| s == "prune")
                && parts.iter().any(|s| s == "--volumes" || s.starts_with("--volumes="))
        {
            return Some("volume-delete");
        }
        let parts = if parts.first().is_some_and(|s| s == "compose") {
            let parts = compose_parts(parts);
            if parts.first().is_some_and(|s| s == "config")
                && parts.iter().any(|s| s == "--environment" || s == "--variables")
            {
                return Some("credential-read");
            }
            if parts.first().is_some_and(|s| s == "down")
                && parts.iter().any(|s| {
                    s == "--volumes"
                        || s.starts_with("--volumes=")
                        || (s.starts_with('-') && !s.starts_with("--") && s.contains('v'))
                })
            {
                return Some("volume-delete");
            }
            if !critical.is_empty() && parts.first().is_some_and(|s| s == "down") {
                return Some("critical-service");
            }
            if !critical.is_empty()
                && parts
                    .first()
                    .is_some_and(|s| ["stop", "restart", "kill", "rm", "remove"].contains(&s.as_str()))
                && !parts.iter().skip(1).any(|s| !s.starts_with('-'))
            {
                return Some("critical-service");
            }
            parts
        } else if parts.first().is_some_and(|s| s == "container") {
            &parts[1..]
        } else {
            parts
        };
        if parts
            .first()
            .is_some_and(|s| ["stop", "restart", "kill", "rm", "remove"].contains(&s.as_str()))
            && parts.iter().skip(1).any(|s| critical_match(s, critical))
        {
            return Some("critical-service");
        }
    }
    if name == "docker-compose" {
        let mut normalized = vec!["docker".to_string(), "compose".to_string()];
        normalized.extend_from_slice(&words[1..]);
        return dangerous(&normalized, critical, depth + 1);
    }
    if name.starts_with("mkfs")
        || ["wipefs", "dropdb"].contains(&name)
        || name == "mysqladmin" && words.iter().any(|s| s.eq_ignore_ascii_case("drop"))
        || name == "dd" && words.iter().any(|s| s.starts_with("of=/dev/"))
        || name == "redis-cli"
            && words
                .iter()
                .any(|s| s.eq_ignore_ascii_case("flushall") || s.eq_ignore_ascii_case("flushdb"))
        || ["psql", "mysql"].contains(&name)
            && (all.contains("drop database")
                || all.contains("drop schema")
                || all.contains("drop table")
                || all.contains("truncate table")
                || all.contains("delete from"))
        || ["mongo", "mongosh"].contains(&name) && all.contains("dropdatabase(")
    {
        return Some("data-delete");
    }
    if name == "kubectl"
        && words.iter().any(|s| s == "delete")
        && (words
            .iter()
            .any(|s| ["pv", "pvc", "namespace", "namespaces"].contains(&s.as_str()))
            || words.iter().any(|s| s == "--all" || s.starts_with("--all=")))
    {
        return Some(if words.iter().any(|s| ["pv", "pvc"].contains(&s.as_str())) {
            "volume-delete"
        } else {
            "data-delete"
        });
    }
    if name == "rm"
        && words.iter().any(|s| {
            s == "--recursive" || s.starts_with('-') && !s.starts_with("--") && (s.contains('r') || s.contains('R'))
        })
    {
        for target in words.iter().skip(1).filter(|s| !s.starts_with('-')) {
            let parts: Vec<_> = target.split('/').filter(|p| !p.is_empty() && *p != ".").collect();
            if target.starts_with('/') && (parts.len() <= 2 || parts.contains(&".."))
                || [
                    "/var/lib/docker",
                    "/var/lib/mysql",
                    "/var/lib/postgresql",
                    "/var/lib/mongodb",
                    "/var/lib/redis",
                ]
                .iter()
                .any(|prefix| target.starts_with(prefix))
                || target == "~"
                || target == "~/"
                || target.starts_with("$HOME")
            {
                return Some("data-delete");
            }
        }
    }
    if ["reboot", "shutdown", "poweroff", "halt"].contains(&name)
        || name == "init" && words.get(1).is_some_and(|s| s == "0" || s == "6")
        || name == "systemctl"
            && words
                .iter()
                .any(|s| ["reboot", "poweroff", "halt", "kexec", "rescue", "emergency"].contains(&s.as_str()))
    {
        return Some("host-reboot");
    }
    if ["iptables", "ip6tables", "nft", "ufw", "firewall-cmd"].contains(&name) && !firewall_query(words) {
        return Some("firewall");
    }
    if words
        .iter()
        .any(|w| w.contains("/etc/ssh/") || w.ends_with("sshd_config"))
        && !["cat", "head", "tail", "less", "grep", "stat", "ls"].contains(&name)
    {
        return Some("ssh-config");
    }
    if ["systemctl", "service", "pkill", "killall"].contains(&name) {
        let disruptive = name == "pkill"
            || name == "killall"
            || words
                .iter()
                .any(|s| ["stop", "restart", "kill", "disable", "mask", "reload-or-restart"].contains(&s.as_str()));
        if disruptive
            && words
                .iter()
                .any(|s| ["sshd", "ssh", "sshd.service", "ssh.service"].contains(&s.as_str()))
        {
            return Some("ssh-config");
        }
        if disruptive && words.iter().any(|s| critical_match(s, critical)) {
            return Some("critical-service");
        }
    }
    None
}

fn read_only(words: &[String], depth: usize) -> bool {
    if depth > 8 || words.is_empty() {
        return false;
    }
    let name = shell::binary(&words[0]);
    let args = &words[1..];
    let has = |needle: &str| args.iter().any(|a| a == needle);
    let first = args.first().map(String::as_str).unwrap_or("");
    if firewall_query(words) {
        return true;
    }
    match name {
        "pwd" => args.is_empty(),
        "cd" => args.len() == 1 && !args[0].starts_with('-'),
        "uptime" | "nproc" | "free" | "df" | "du" | "ls" | "stat" | "cat" | "head" | "tail" | "less" | "grep"
        | "wc" | "ps" | "ss" | "netstat" | "uname" | "id" | "whoami" | "lsblk" | "findmnt" | "echo" | "which" => {
            !args
                .iter()
                .any(|a| ["--output", "--log-file", "--log-file-force", "-o"].contains(&a.as_str()) && name == "less")
                && !(name == "ss" && (has("-K") || has("--kill")))
                && !(name == "findmnt" && (has("--tab-file") || has("--verify")))
        }
        "hostname" => {
            args.is_empty()
                || args
                    .iter()
                    .all(|a| ["-f", "--fqdn", "-i", "-I", "-s", "-d", "-A", "-a"].contains(&a.as_str()))
        }
        "date" => {
            !args
                .iter()
                .any(|a| a == "-s" || a.starts_with("--set") || a == "-f" || a.starts_with("--file"))
                && args
                    .iter()
                    .all(|a| a.starts_with('-') || a.starts_with('+') || ["UTC", "utc"].contains(&a.as_str()))
        }
        "top" => {
            (has("-b") || args.iter().any(|a| a.starts_with("-b")))
                && (args.windows(2).any(|pair| pair[0] == "-n" && pair[1] == "1") || has("-n1"))
        }
        "ip" => {
            ["addr", "address", "route"].contains(&first)
                && args
                    .iter()
                    .skip(1)
                    .all(|a| ["show", "list", "-4", "-6", "-s", "-d"].contains(&a.as_str()))
        }
        "command" => has("-v") && args.len() >= 2,
        "kubectl" => {
            let action = subcommand(
                words,
                1,
                &["--context", "--cluster", "--namespace", "-n", "--kubeconfig", "--user"],
            );
            words
                .get(action)
                .is_some_and(|word| ["get", "describe", "logs", "top", "version"].contains(&word.as_str()))
                && !args.iter().any(|word| word == "--raw" || word.starts_with("--raw="))
        }
        "systemctl" => {
            let action = subcommand(
                words,
                1,
                &[
                    "-H",
                    "--host",
                    "-M",
                    "--machine",
                    "--type",
                    "--state",
                    "-p",
                    "--property",
                    "-n",
                    "--lines",
                ],
            );
            (words
                .get(action)
                .is_some_and(|a| ["status", "is-active", "list-units"].contains(&a.as_str()))
                || action == words.len() && has("--failed"))
                && !args.iter().any(|a| {
                    [
                        "start",
                        "stop",
                        "restart",
                        "reload",
                        "enable",
                        "disable",
                        "kill",
                        "set-property",
                        "edit",
                        "daemon-reload",
                        "mask",
                        "unmask",
                        "reset-failed",
                    ]
                    .contains(&a.as_str())
                })
        }
        "journalctl" => !args.iter().any(|a| {
            a.starts_with("--vacuum")
                || a.starts_with("--rotate")
                || a.starts_with("--flush")
                || a.starts_with("--sync")
                || a.starts_with("--relinquish")
                || a.starts_with("--setup-keys")
                || a.starts_with("--update-catalog")
        }),
        "docker" => {
            let parts = docker_parts(words);
            match parts.first().map(String::as_str) {
                Some("ps" | "logs" | "images" | "version" | "info") => true,
                Some("stats") => parts.iter().any(|s| s == "--no-stream"),
                Some("exec") => read_only(exec_inner(parts), depth + 1),
                Some("compose") => {
                    let parts = compose_parts(parts);
                    matches!(parts.first().map(String::as_str), Some("ps" | "logs"))
                        || parts.first().is_some_and(|s| s == "config")
                            && parts.iter().any(|s| s == "--services")
                            && !parts
                                .iter()
                                .any(|s| s == "--output" || s.starts_with("--output=") || s.starts_with("-o"))
                }
                _ => false,
            }
        }
        "nginx" => {
            has("-t")
                && !args
                    .iter()
                    .any(|s| s.starts_with("-s") || s.starts_with("-g") || s.starts_with("-e"))
        }
        "openssl" => {
            (first == "s_client" || first == "x509" && has("-noout"))
                && !args.iter().any(|s| {
                    [
                        "-out",
                        "-keyout",
                        "-sess_out",
                        "-keylogfile",
                        "-writerand",
                        "-new",
                        "-signkey",
                    ]
                    .contains(&s.as_str())
                })
        }
        "curl" => {
            (has("--head")
                || args
                    .iter()
                    .any(|s| s.starts_with('-') && !s.starts_with("--") && s.contains('I')))
                && !args.iter().any(|s| {
                    [
                        "-o",
                        "-O",
                        "--output",
                        "--remote-name",
                        "-X",
                        "--request",
                        "-d",
                        "--data",
                        "--data-binary",
                        "--data-raw",
                        "-F",
                        "--form",
                        "-T",
                        "--upload-file",
                        "--next",
                        "-K",
                        "--config",
                    ]
                    .contains(&s.as_str())
                        || s.starts_with("--output=")
                        || s.starts_with("--request=")
                        || s.starts_with("--data=")
                        || s.starts_with("--config=")
                        || s.starts_with('-')
                            && !s.starts_with("--")
                            && s.chars()
                                .skip(1)
                                .any(|c| ['o', 'O', 'X', 'd', 'F', 'T', 'K'].contains(&c))
                })
        }
        _ => false,
    }
}

/// The short, auditable auto-operations allowlist. Everything else remains an
/// approval candidate after credential/high-risk checks, even if it tokenizes.
fn routine_change(words: &[String]) -> bool {
    let Some(name) = words.first().map(|word| shell::binary(word)) else {
        return false;
    };
    let args = &words[1..];
    match name {
        "docker" => match args.first().map(String::as_str) {
            Some("start" | "restart" | "stop") => {
                shell::checked_arguments(&args[1..], &[], &["--time", "-t"]).is_some_and(|targets| !targets.is_empty())
            }
            Some("pull") => shell::checked_arguments(&args[1..], &["--quiet", "-q"], &["--platform"])
                .is_some_and(|targets| targets.len() == 1),
            Some("compose") => {
                let Some(parts) = shell::checked_arguments(
                    &args[1..],
                    &[
                        "-d",
                        "--detach",
                        "--build",
                        "--no-build",
                        "--no-deps",
                        "--wait",
                        "--force-recreate",
                        "--no-recreate",
                        "--quiet",
                        "-q",
                    ],
                    &[
                        "-f",
                        "--file",
                        "-p",
                        "--project-name",
                        "--project-directory",
                        "--profile",
                        "--timeout",
                        "-t",
                        "--wait-timeout",
                        "--pull",
                        "--policy",
                    ],
                ) else {
                    return false;
                };
                matches!(parts.first(), Some(&"up" | &"start" | &"restart" | &"pull"))
            }
            _ => false,
        },
        "docker-compose" => {
            let mut normalized = vec!["docker".into(), "compose".into()];
            normalized.extend_from_slice(args);
            routine_change(&normalized)
        }
        "systemctl" => shell::checked_arguments(args, &["--user", "--system", "--no-block", "--quiet", "-q"], &[])
            .is_some_and(|parts| {
                parts.len() >= 2 && matches!(parts[0], "start" | "restart" | "reload" | "try-restart")
            }),
        "nginx" => args.len() == 2 && args[0] == "-s" && args[1] == "reload",
        _ => false,
    }
}

pub(crate) fn judge(remote: &str, auto_ops: bool, critical: &[String], outer_unsafe: bool) -> Option<&'static str> {
    judge_inner(remote, auto_ops, critical, outer_unsafe, 0)
}

fn judge_inner(
    remote: &str,
    auto_ops: bool,
    critical: &[String],
    outer_unsafe: bool,
    depth: usize,
) -> Option<&'static str> {
    if depth > 8 {
        return Some("unparsed");
    }
    if remote.trim().is_empty() {
        return Some("interactive");
    }
    let parsed = shell::parse(remote);
    let mut risk = None;
    for simple in &parsed.commands {
        if simple.redirects.iter().any(|(_, path)| credential_path(path)) {
            return Some("credential-read");
        }
        if let Some(reason) = dangerous(&simple.words, critical, depth) {
            if reason == "credential-read" {
                return Some(reason);
            }
            risk.get_or_insert(reason);
        }
        if simple
            .redirects
            .iter()
            .any(|(op, path)| op.contains('>') && (path.contains("/etc/ssh/") || path.ends_with("sshd_config")))
        {
            risk.get_or_insert("ssh-config");
        }
    }
    // Red lines inside literal expansions must not become approvable opaque commands.
    for embedded in &parsed.embedded {
        if let Some(reason) = judge_inner(embedded, true, critical, false, depth + 1)
            && reason != "unparsed"
        {
            if reason == "credential-read" {
                return Some(reason);
            }
            risk.get_or_insert(reason);
        }
    }
    if risk.is_some() {
        return risk;
    }
    if opaque_script(remote) {
        return Some("opaque-script");
    }
    let unsupported = outer_unsafe || parsed.unparsed || parsed.expansion;
    if unsupported {
        return if auto_ops {
            ssh_conservative_scan(remote)
        } else {
            Some("unparsed")
        };
    }
    if parsed.commands.is_empty() {
        return Some("unparsed");
    }
    let changes: Vec<&Simple> = parsed
        .commands
        .iter()
        .filter(|simple| shell::writes_redirect(simple) || !read_only(&simple.words, 0))
        .collect();
    if changes.is_empty() {
        return None;
    }
    if changes
        .iter()
        .any(|simple| shell::writes_redirect(simple) || !routine_change(&simple.words))
    {
        // Every parsed command and embedded expansion was already checked by `dangerous()` above.
        return if auto_ops { None } else { Some("unparsed") };
    }
    (!auto_ops).then_some("read-only")
}
