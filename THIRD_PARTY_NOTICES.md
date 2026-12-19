# Third-party notices

CloudLink bundles material from the following third-party projects. Rust crates and npm packages are listed in `src-tauri/Cargo.lock` and `pnpm-lock.yaml` and carry their own licenses.

## gitleaks — secret detection rules

- Used in: `src-tauri/crates/cloudlink-core/src/compile/rules/gitleaks.json` (converted from `config/gitleaks.toml` to JSON for the Rust regex engine; path-only rules dropped)
- Source: https://github.com/gitleaks/gitleaks/blob/5f6ec56cfa6f8c67648d863582c7ae2f206d5c1c/config/gitleaks.toml
- License: MIT

```
MIT License

Copyright (c) 2019 Zachary Rice

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## Beszel — Linux telemetry edge-case handling reference (v0.21.2)

- Referenced in: `src-tauri/crates/cloudlink-probe/src/collector.rs`, `src-tauri/crates/cloudlink-probe/src/collector_linux.rs` (Linux memory accounting for `SReclaimable`, counter-reset / virtualization guards, and virtual disk/network interface filtering)
- Source: https://github.com/henrygd/beszel/tree/v0.21.2/agent (commit `c97759f0ca4badc824ab0ff43f1571cc3c8f3a72`)
- License: MIT

```
MIT License

Copyright (c) 2024 Henry

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## P15 Linux Probe & Verification Direct Dependencies

Direct Rust dependencies introduced for `cloudlink-probe` and desktop artifact verification (exact resolved versions recorded in `src-tauri/Cargo.lock`):

- `procfs` `0.18` (Linux target only, `default-features = false`) — `MIT OR Apache-2.0`
- `zbus` `6` (Linux target only, `default-features = false, features = ["tokio"]`) — `MIT`
- `minisign-verify` `0.3` (desktop `cloudlink-core` verification only, reused from existing `Cargo.lock`) — `MIT`
- `rusqlite` `0.41` (`bundled`), `tokio` `1`, `serde` `1`, `serde_json` `1` — reused from workspace (`MIT` / `MIT OR Apache-2.0`)
