# Security Policy

## Threat Model & Non-Negotiable Invariants

SpeedIA Router assumes that any home, shared, or office Wi-Fi/LAN network may be **hostile** (untrusted IoT devices, guest phones, ARP spoofing, or active on-path MITM attackers). The architecture enforces layered defenses:

1. **Zero telemetry and zero internet traffic:** SpeedIA Router communicates exclusively over `127.0.0.1` (loopback) and private LAN IP ranges (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`, `fc00::/7`, `fe80::/10`). It never opens UPnP/NAT-PMP ports, never contacts external relays, and never sends analytics.
2. **Inference engines remain on `127.0.0.1`:** Worker nodes talk to `llama-server` and `ollama serve` strictly on `127.0.0.1`. SpeedIA Router never exposes raw engine ports to the LAN and never executes arbitrary remote commands on Workers.
3. **Mandatory TLS 1.3 mTLS with mutual certificate pinning:** Node-to-node LAN traffic uses `rustls` (`ring` provider, TLS 1.3 only) with Ed25519 identities and strict SHA-256 certificate pinning against `paired_peers.json` (constant-time verification). Per-node revocation terminates active sessions immediately without impacting other paired nodes.
4. **MITM- and brute-force-resistant dual pairing:** Pairing windows are closed by default, expire automatically after 120 seconds, and lock out after 5 failed attempts.
   - **Visual flow:** 8-character unambiguous code (`XXXX-XXXX`) plus mutual verification of a Short Authentication String (SAS) derived from the TLS 1.3 handshake (`export_keying_material`, RFC 5705).
   - **Headless CLI flow:** single-use 1-line token embedding `ip:port`, full Worker certificate SHA-256 fingerprint, and a 128-bit secret.
5. **Hardened loopback-only client & control boundaries (`/v1/*` and `/api/*`):**
   - Bound strictly to `127.0.0.1` in the MVP with `Host` validation against DNS rebinding and zero open CORS headers.
   - Control/Web Panel API separates `observation` (read-only, no prompt content) from `administration` (mutations), using one-time 32-byte in-memory tokens, `HttpOnly; SameSite=Strict` cookies, per-session CSRF headers, `Origin`/`Sec-Fetch-Site: same-origin` checks, strict CSP (`style-src 'self'; script-src 'self'`), connection caps, and rate-limited lockouts.
6. **Hardened local persistence & fail-closed trust stores:**
   - Atomic writes (`write_atomic_unique` + `sync_all`), bounded file reads, symlink refusal, and owner-only permissions (`0o700`/`0o600` on Unix; protected owner-only NTFS DACL on Windows).
   - Newer-schema protection (`D18`): state files written by newer versions are never overwritten or corrupted.
   - Security-critical files (`paired_peers.json`, `api_agents.json`) **fail closed** when corrupt or unreadable (quarantined to `.corrupt.*.bak` with zero LAN/API trust granted until recovered).
7. **Strict prompt and secret privacy:** Prompts, chat messages, model responses, pairing codes/tokens, API keys (`spdr-*`), local control tokens, and private keys are **never** written to logs, metrics, or history files.

---

## Reporting a Vulnerability

Please **do not** open a public GitHub issue for security vulnerabilities.

Report vulnerabilities privately through **GitHub Security Advisories** for this repository:
- <https://github.com/DAHL13/SpeedIA-Router/security/advisories/new>

Include reproduction steps, affected version or commit, and potential impact. We will acknowledge reports promptly and coordinate a fix before public disclosure.
