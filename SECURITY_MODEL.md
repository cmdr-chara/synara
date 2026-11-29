# Synara (Rust/GPUI port) — Threat model

Scope: `cmdr-chara/synara`, branch `feat/rust-port` (commit `19a67cc`). Repository has no `SECURITY_MODEL.md`; this model is built from the code, `REMOTE.md`, `AGENTS.md` and the owner's answers (marked **[user]**).

## System overview and trust boundaries
Synara is a multi-provider coding-agent workspace running on the owner's Mac. The Rust server (`rust/app`, axum + tokio, SQLite via rusqlite) hosts HTTP and WebSocket RPC, spawns provider CLIs (Claude, Codex, OpenCode, Pi, ACP), a PTY terminal, Computer Use helpers and a CDP browser host. The GPUI desktop shell (`rust/shell`) is the main client.

Trust boundaries:
1. **Network → server**: the server is reachable from other devices via LAN, Tailscale, Cloudflare Remote tunnel or SSH forward **[user]**.
2. **Browser web origins → localhost**: any web page the owner opens can hit `127.0.0.1` **[user: attacker in scope]**.
3. **Agent content → tools**: repository files, provider output, web pages loaded in the browser host and MCP server responses are untrusted (`AGENTS.md`) and drive agents that can call tools **[user: attacker in scope]**.
4. **Server → OS**: terminal, filesystem RPC, Computer Use (`rust/native/appsnap`, `rust/native/device-helper`), browser host unix socket.
5. **Server → cloud account service**: `account.rs`, `hosts.rs` talk to the Synara account API (out of scope on the service side **[user]**).

## Components
| Name | Code |
|---|---|
| Server Auth | `rust/app/src/{auth_http,auth_sessions,auth_connections,ws_relay,native_ws,main}.rs` |
| Remote Access | `rust/app/src/{remote_*,pairing_gateway,hosts,host_auth_verify,host_grant_verify,host_identity,host_secrets}.rs` |
| Agent Runtime | provider runners (`claude_*`, `codex_*`, `opencode_runner`, `pi_runner`, `acp_runner`), `agent_gateway_*`, `mcp_connectors`, `mcp_oauth`, `automation*`, `orchestration_*`, `project_agent` |
| Workspace Ops | `terminal`, `fs_browse`, `projects_*`, `attachments_http`, `git_*`, `pull_requests`, `editor*` |
| Computer Use | `rust/app/src/computer_*`, `input_monitor`, `device_*`, `rust/native/appsnap`, `rust/native/device-helper` |
| Browser Host | `rust/browserhost-rs/src`, `rust/app/src/browser_automation.rs` |
| Desktop Shell | `rust/shell/src` (updater, ws_client, vault UI, CUA, beta diagnostics) |

## Entry points and who reaches them
- `/ws` (main RPC), `/ws/device-frames`, `/ws/computer-frames`, `/ws/bootstrap`, remote negotiate routes (`ws_relay.rs`) — local clients; remote devices when exposed; web pages (cross-origin).
- `/api/auth/*` (bootstrap, session, ws-token, pairing-token, logout, clients, revoke) in `auth_http.rs`.
- `/oauth/mcp/callback` (`mcp_oauth.rs`), attachments HTTP (`attachments_http.rs`), `/health`, static web assets.
- Agent gateway MCP endpoint on `http://127.0.0.1:$PORT` (`agent_gateway_mcp.rs`) — called by provider CLIs with a bearer token.
- Remote tunnel/pairing (`remote_tunnel.rs`, `pairing_gateway.rs`, `remote_pairing.rs`) — remote devices.
- Browser host unix socket (`browserhost-rs/src/server.rs`) — local processes.

## Assets (critical ones marked by the owner **[user]**)
- Provider credentials (Claude/Codex/Google tokens) **[user: critical]**.
- Control of the desktop (Computer Use) and of the browser host **[user: critical]**.
- Source code and local files **[user: critical]**.
- BrowserVault secrets and host secrets / sync key (`host_secrets.rs`, `browserhost-rs/src/vault.rs`) **[user: critical]**.
- Session tokens, pairing credentials, remote TLS identity, agent gateway tokens.
- Account/billing data: not named critical by the owner.

## Attacker profiles
In scope **[user]**:
1. **Network attacker / remote device** without a valid session, once the server is exposed (LAN, Tailscale, Cloudflare, SSH).
2. **Malicious web page** in the owner's browser targeting localhost (cross-origin WebSocket, CSRF, DNS rebinding).
3. **Malicious repository / provider output / web content / MCP response** steering agents (prompt injection into tools, Computer Use, browser).

Not selected by the owner: arbitrary users of the account API (public sign-up) — the cloud services are out of scope.

## Existing controls
- WebSocket admission (`ws_relay.rs`): `websocket_auth_required()` when `SYNARA_AUTH_TOKEN`/`--auth-token`, `SYNARA_PUBLIC_URL`, non-loopback `SYNARA_HOST` or `SYNARA_SSH_FORWARD_PORT` is set; `reject_untrusted_websocket_origin` runs first; `remote_owner_authorized` requires role `owner` for the remote pivot.
- Origin policy (`native_ws.rs`): `is_trusted_app_origin` (public URL, same-origin on trusted host, dev URL, `DESKTOP_APP_CORS_ORIGINS`); absent Origin is allowed for non-browser tooling.
- Sessions (`auth_http.rs`, `auth_sessions.rs`): signed tokens + `auth_sessions` row not revoked/expired; one-shot websocket tickets (`consume_websocket_ticket`); bootstrap credential consumed once; cookie `HttpOnly; SameSite=Lax`.
- Pairing: `remote_pairing.rs` stores SHA-256 of secrets and uses `timing_safe_eq`; `pairing_gateway.rs` verifies device proofs (JWK thumbprint) and owner grants.
- Remote TLS: `remote_tls.rs` self-signed root per environment with `validate_anchor` pinning.
- Host secrets: AES-GCM with AAD bound to host id, owner and version (`host_secrets.rs`); P-256 pairing KEK.
- Computer Use consent (`computer_approval.rs`): per-turn consent, separate foreground consent, queue limits, 5-minute expiry; `computer_denylist.rs`, `computer_shield.rs`.
- Browser host: `NetworkPolicy` blocks cloud metadata; unix socket parent dir `0o700`; vault encryption in `vault.rs`.
- Updater (`rust/shell/src/updater.rs`): `codesign --verify --deep --strict` and `verify_artifact_identity` before install.

## Security Invariants
**Authentication & session admission (CWE-287, CWE-306)**
- Every `/ws*` upgrade except `/ws/bootstrap` and every `/api/auth/*` mutation goes through `authenticate_rpc_websocket_upgrade` / `auth_http::authenticate`; authless access is only valid when `websocket_auth_required()` is false (pure loopback, no token, no public URL, no SSH forward).
- The legacy `?token=` (`trusted_local_legacy_token`) is only honored on loopback without public URL. Gap: it and the agent gateway token (`bearer_caller`) are compared with `==`, not constant time — should use a constant-time compare like `remote_pairing::timing_safe_eq`.
- Random secrets must come from the OS CSPRNG. Gap: `agent_gateway_token`, `issue_thread_token`, `generate_pairing_token` and `projects_fileops::grant_token` fall back to time/pid-derived or zeroed bytes if `/dev/urandom` fails; they should fail closed.

**Authorization / privilege (CWE-285, CWE-639)**
- Client-role sessions never pivot to other hosts (`remote_owner_authorized` → owner only); remote sessions are subject to remote admission; revoked devices/sessions lose access immediately.
- Thread-scoped agent gateway tokens only act on their own thread; the master token is server-internal and never exposed to provider processes or the UI.

**Cross-origin / CSRF / DNS rebinding (CWE-352, CWE-1385, CWE-350)**
- Browser-originated requests with an Origin header must pass `should_reject_untrusted_request_origin`; cookie-authenticated mutations require a trusted Origin. `is_trusted_request_origin_host` must not trust an attacker-controlled Host header (DNS rebinding).

**Filesystem / path traversal (CWE-22, CWE-59)**
- Paths from RPC payloads are confined: relative paths stay inside the canonicalized `cwd` (`projects_fileops::canon`, `projects_fs` `starts_with` on canonical paths); attachments use `safe_thread_segment` and DB-stored relative paths. `fs_browse::expand` accepts absolute paths by design for the owner — must not be reachable without an authenticated session.

**Command execution / injection (CWE-78, CWE-88)**
- Processes are spawned with argument vectors (`Command::new`, `portable_pty::CommandBuilder`), never via shell string interpolation of payload data; terminal env (`env_pairs`) must not let callers override loader variables for other processes.

**Agent tool boundary / prompt injection (CWE-1426 style, CWE-284)**
- Content from repositories, provider output, web pages and MCP servers never authorizes tools, never bypasses `computer_approval` consent, and never reads provider credentials. Synara does not read/inject Claude/Google OAuth tokens; provider CLIs read their own credentials.

**SSRF / egress (CWE-918)**
- Browser host `NetworkPolicy` default allows loopback and private networks (needed for dev servers) but blocks metadata; an agent-driven browser can therefore reach the Synara server on loopback — the server's own auth must hold for those requests. `mcp_oauth::endpoint_origin` accepts only `https://` or loopback `http://` endpoints.

**Secrets & cryptography (CWE-311, CWE-312, CWE-327)**
- Host secrets, vault entries and sync keys use AEAD (AES-GCM) with fresh random nonces and bound AAD; key files are owner-only. Secrets never appear in logs, diagnostics (Beta-only, allowlisted) or WebSocket broadcasts.

**Remote transport & TLS (CWE-295)**
- Remote clients pin the per-environment anchor (`validate_anchor`); tunnels authenticate the device before relaying RPC.

**Update / supply chain (CWE-494)**
- The shell only installs updates whose bundle passes `codesign` strict verification and expected artifact identity.

## Out of scope / accepted risk **[user]**
- Cloud services managed upstream (account API, analytics, profiles): out of scope / accepted risk.
- The authenticated owner on loopback is trusted (terminal, files, Computer Use are features).

## Open questions
- Is `SYNARA_AUTH_TOKEN` always set when Remote is enabled, or does Cloudflare/Tailscale exposure rely only on session pairing?
- Should the browser host's private-network access be restricted when the server is remotely exposed?
