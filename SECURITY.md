# Security Policy

## Threat Model & Non-Negotiable Invariants (v0.1.0 MVP)

SpeedIA Router assumes that any home, shared, or office Wi-Fi/LAN network may be **hostile** (untrusted IoT devices, guest phones, ARP spoofing, rogue DHCP/DNS, or active on-path MITM attackers). The architecture enforces layered, defense-in-depth controls verified by automated CI regression suites:

1. **Zero telemetry and zero internet traffic:**
   - SpeedIA Router communicates exclusively over `127.0.0.1` (loopback) and private LAN IP ranges (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`, `fc00::/7`, `fe80::/10`).
   - All public/WAN, multicast, unspecified, broadcast, and **IPv4-mapped IPv6** (`::ffff:8.8.8.8`) addresses are rejected on both inbound and outbound sockets before TLS handshakes begin.
   - SpeedIA Router never opens UPnP/NAT-PMP ports, never contacts external relays or update servers, and emits zero telemetry.
2. **Inference engines remain strictly on `127.0.0.1`:**
   - Worker nodes connect to `llama-server` and `ollama serve` strictly on `127.0.0.1` (HTTP redirects `30x` are never followed; `SpeedIA-Desktop` `engine.json` is read strictly read-only and non-loopback hosts are rejected).
   - Raw engine ports are never exposed to the LAN, and Workers never execute arbitrary remote shell commands.
3. **Mandatory TLS 1.3 mTLS with mutual Ed25519 certificate pinning:**
   - All node-to-node LAN traffic uses `rustls` (`ring` cryptographic provider, TLS 1.3 only, session resumption and TLS 1.3 tickets disabled).
   - Both client and server verify Ed25519 leaf certificates in constant time (`subtle::ConstantTimeEq`) against active entries in `paired_peers.json`, enforcing strict `PeerRole` (`Coordinator` vs `Worker`) authorization on every connection.
   - Per-node revocation terminates active outbound and inbound mTLS sessions immediately (including headless CLI revocations reconciled from disk) without affecting other paired nodes.
4. **MITM- and brute-force-resistant dual pairing:**
   - Pairing listeners are closed by default, expire automatically after 120 seconds, and lock out for 5 minutes after 5 failed attempts.
   - **Visual flow (Flow A):** 8-character unambiguous CSPRNG code (`XXXX-XXXX`) plus mutual verification of a Short Authentication String (SAS) derived from the TLS 1.3 handshake (`export_keying_material`, RFC 5705). Local SAS rejection immediately burns the pairing window even if a MITM peer stalls.
   - **Headless CLI flow (Flow B):** single-use 1-line `spdr-pair-v1:` token embedding `ip:port`, full Worker SHA-256 certificate pin, and a 128-bit CSPRNG secret. Pinned TLS 1.3 aborts any MITM before transmitting the secret.
5. **Hardened loopback-only client (`/v1/*`) and control (`/api/*`) boundaries:**
   - Bound strictly to `127.0.0.1` in the MVP (`--no-ui` / headless Worker mode binds zero local control ports and creates zero `local.token` files).
   - Both servers reject duplicate `Host` headers, non-loopback or wrong-port `Host` headers (anti-DNS-rebinding), cross-origin `Origin` headers, and cross-site `Sec-Fetch-Site` headers, with zero CORS headers, `X-Frame-Options: DENY`, `Referrer-Policy: no-referrer`, `Cache-Control: no-store`, and strict CSP (`script-src 'self'; style-src 'self'`, zero inline scripts/styles).
   - The local control API separates read-only `observation` from mutating `administration`, authenticating browsers via a one-time 32-byte RAM bootstrap token exchanged for an `HttpOnly; SameSite=Strict` cookie plus per-session `X-SpeedIA-Router-CSRF` header, and restricting native actions (`/api/v1/session/bootstrap`, `/api/v1/daemon/shutdown`) to the owner-only `local.token`.
   - Hot token rotation immediately revokes active sessions and evicts open/stalled SSE streams.
6. **Hardened local persistence & fail-closed trust stores:**
   - Atomic temp-file writes (`write_atomic_unique` + `sync_all`), bounded UTF-8 reads, symlink refusal (including dangling symlinks and post-open `dev`/`ino` checks on Unix), and owner-only permissions (`0o700`/`0o600` on Unix; protected owner-only NTFS DACL on Windows).
   - Newer-schema protection (`D18`): state files written by future versions are never overwritten or corrupted.
   - Security-critical trust stores (`paired_peers.json` and `api_agents.json`) **fail closed** when corrupt or unreadable (quarantined to `.corrupt.*.bak`, granting zero LAN or API trust and surfacing explicit UI alerts until recovered).
7. **Desktop shell containment & browser boundary (`speedia-router-app`):**
   - The Tauri 2 desktop shell contains zero LAN/TLS/mTLS/reqwest crates, communicates with `speedia-router` exclusively over `127.0.0.1`, enforces exact-port WebView navigation filtering with `NewWindowResponse::Deny`, and uses OS process containment (Windows Job Object `KILL_ON_JOB_CLOSE` / Unix process groups) so the daemon cannot become an orphan.
   - **External browser launch note (`--open-panel` / tray "Open in browser"):** Opening the panel in an external browser passes the short-lived, single-use `http://127.0.0.1:<port>/?t=<hex>` bootstrap URL through the OS launcher (`System32\rundll32.exe` on Windows, `/usr/bin/open` on macOS, `xdg-open` on Linux). The token is single-use, immediately consumed and redirected to `/` via `302 Found`, bound to `127.0.0.1`, and never written to logs. For highest local-user isolation, prefer the built-in Tauri desktop window.
8. **Strict prompt, secret, and path privacy:**
   - Prompts, chat messages, model responses, API keys (`spdr-*`), pairing codes/tokens, SAS codes, local/bootstrap/CSRF tokens, private keys, and unnecessary local filesystem paths are **never** written to logs, HTTP error responses, metrics snapshots, or history files (continuously verified at `TRACE` level in CI).

---

## Supported Versions

| Version | Supported |
| --- | --- |
| `0.1.x` (MVP) | Yes |

---

## Reporting a Vulnerability

Please **do not** open a public GitHub issue for security vulnerabilities.

Report vulnerabilities privately through **GitHub Security Advisories** for this repository:
- <https://github.com/DAHL13/SpeedIA-Router/security/advisories/new>

Include reproduction steps, affected version or commit, operating system, and potential impact. We will acknowledge reports promptly and coordinate a fix before public disclosure.
