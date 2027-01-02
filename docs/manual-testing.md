# SpeedIA Router — Manual Testing Guide (2 Real PCs: Wi-Fi & Ethernet)

This guide provides a reproducible, step-by-step verification checklist for validating **SpeedIA Router v0.1.2 (Pre-release / Alpha)** across **two real physical computers** on a local network — testing both **Wi-Fi** and **Ethernet cable** links.

> **Safety reminder:** Never expose `llama-server`, `ollama serve`, or SpeedIA Router's `/v1/*` API to the public internet. All inference engines must stay bound to `127.0.0.1`.

---

## 0. Lab Setup & Prerequisites

| Machine | Role | Suggested Hardware | Package to Use |
| --- | --- | --- | --- |
| **PC 1 (Equipo 1)** | Coordinator (or `mode = both`) — runs your IDE/agents (`OpenCode`, `Continue`, `Cline`, `Open WebUI`, `curl`) | Laptop or workstation (Windows x64) | `SpeedIA-Router-0.1.2-windows-x64-setup.exe`, `.msi`, or `-portable.zip` |
| **PC 2 (Equipo 2)** | Worker — runs GPU inference (`llama-server` and/or `ollama serve` on `127.0.0.1`) | Desktop PC with GPU (Windows x64 or Linux x86_64) | `SpeedIA-Router-0.1.2-windows-x64-cli.zip` or `SpeedIA-Router-0.1.2-linux-x86_64-cli.tar.gz` |

### Before you start

1. **Verify SHA-256 checksums** against `SHA256SUMS.txt` on both PCs:
   - Windows (PowerShell):
     ```powershell
     Get-FileHash -Algorithm SHA256 .\SpeedIA-Router-0.1.2-windows-x64-portable.zip
     ```
   - Linux:
     ```bash
     sha256sum -c SHA256SUMS.txt --ignore-missing
     ```
2. **Start local inference engines strictly on `127.0.0.1`:**
   - On **PC 2**, start at least one engine on loopback:
     - `llama-server --host 127.0.0.1 --port 8080 -m <model.gguf>` (or SpeedIA Desktop)
     - and/or `OLLAMA_HOST=127.0.0.1:11434 ollama serve` with at least one small model pulled.
   - Optionally on **PC 1** (for `mode = both` failover tests), start a small fallback model on `127.0.0.1:11434` or `127.0.0.1:8080`.
3. **Confirm Windows Network Profile is set to "Private"** on Windows PCs:
   - *Settings -> Network & Internet -> Wi-Fi / Ethernet -> Network profile type -> Private network*.
   - Public network profiles block inbound LAN mTLS/mDNS traffic by default.

---

## 1. Installation & Isolated Portable Smoke Test (PC 1)

### 1A. Portable ZIP check

1. Extract `SpeedIA-Router-0.1.2-windows-x64-portable.zip` to a clean folder (e.g., `C:\Temp\SpeedIA-Portable\`).
2. Confirm the folder contains `speedia-router-app.exe`, `speedia-router.exe`, `portable.flag`, `LICENSE`, and `THIRD_PARTY_LICENSES.txt`.
3. Double-click `speedia-router-app.exe`.
   - If Windows SmartScreen warns about an unsigned publisher, confirm your SHA-256 matched `SHA256SUMS.txt`, then click **More info -> Run anyway**.
4. **Expected results:**
   - The SpeedIA Router desktop window opens in Simple View (Spanish or English matching system locale) and a tray icon appears.
   - A `data/` subdirectory (`data\config`, `data\cache`, `data\logs`) is created **inside** `C:\Temp\SpeedIA-Portable\` (not in `%APPDATA%`).
   - Launching `speedia-router-app.exe` a second time focuses the existing window rather than spawning a second daemon.
   - Clicking **Quit** from the system tray closes both `speedia-router-app.exe` and `speedia-router.exe` cleanly (verify in Task Manager: zero orphan processes).

### 1B. Installer check (NSIS / MSI)

1. Run `SpeedIA-Router-0.1.2-windows-x64-setup.exe` as a **standard non-admin user**.
2. Verify the **Spanish / English** installer language selector appears, no UAC admin prompt appears, installation completes into `%LOCALAPPDATA%\Programs\SpeedIA Router`, and Start Menu + Add/Remove Programs entries exist.

---

## 2. Windows Firewall & Diagnostics (`doctor`)

1. On **PC 2**, run:
   ```powershell
   .\speedia-router.exe doctor
   ```
   *(Linux: `./speedia-router doctor`)*
2. **Expected results:**
   - Physical LAN interface (Wi-Fi or Ethernet) is detected; virtual adapters (WSL, Docker, Hyper-V, VPN tunnels) are automatically filtered out.
   - Local engine ports (`127.0.0.1:8080` / `127.0.0.1:11434`) show reachable status.
   - On Windows, if the network profile is **Public**, `doctor` reports an actionable Private Network / Firewall guidance item.
3. On **PC 1**, switch on **Advanced Mode** in the Web/Desktop Panel -> open **Doctor** -> click **Run diagnostics** and confirm the same structured diagnostics appear cleanly.

---

## 3. Dual Pairing Verification (Visual Flow A + Headless CLI Flow B)

### 3A. Flow A — Visual Pairing (Code + Mutual SAS + Rejection Burn)

1. On **PC 2**, start a manual pairing window:
   ```powershell
   .\speedia-router.exe pair listen --role worker --name "Desktop-GPU"
   ```
   Note the printed LAN `ip:port` and 8-character code (`XXXX-XXXX`).
2. **Negative test (SAS rejection burns window):**
   - On **PC 1** UI, click **+ Add PC** (verify PC 2 appears via mDNS if on same subnet, or enter PC 2's LAN `ip:port` manually) -> enter the `XXXX-XXXX` code.
   - When the SAS confirmation screen appears on **both** PCs, click **Reject** on PC 1 (or answer `n` on PC 2).
   - **Expected:** Both sides abort immediately, the pairing window closes/burns, PC 2 is **not** added to `paired_peers.json`, and reusing the same code fails.
3. **Positive test (SAS match):**
   - Re-run `pair listen --role worker --name "Desktop-GPU"` on PC 2.
   - On PC 1, click **+ Add PC**, enter the new code, verify the **exact same SAS** displays on both PCs, and confirm on both sides.
   - **Expected:** Pairing succeeds, both PCs persist each other in `paired_peers.json`, and PC 2 appears in `speedia-router peers list`.

### 3B. Flow B — Headless 1-Line CLI Token Pairing

1. Revoke the previous pairing on PC 1 (`speedia-router peers revoke <node_id>`) and PC 2 so both start fresh.
2. On **PC 2**, open a pairing window (prints both the manual code and the 1-line `spdr-pair-v1:...` CLI token at once):
   ```powershell
   .\speedia-router.exe pair listen --role worker --name "Desktop-GPU"
   ```
3. Copy the single `spdr-pair-v1:...` line to **PC 1** (either paste it in the UI **+ Add PC -> CLI Token** tab or run):
   ```powershell
   .\speedia-router.exe pair join --token "spdr-pair-v1:..."
   ```
4. **Expected results:**
   - Pairing completes immediately over pinned TLS 1.3 without an interactive SAS prompt.
   - Attempting to reuse the same `spdr-pair-v1:...` token a second time fails cleanly.

---

## 4. Start Live Multi-Node Session & Run `bench-net` (Wi-Fi vs. Ethernet)

1. On **PC 2**, start the headless Worker daemon:
   ```powershell
   .\speedia-router.exe serve --mode worker --no-ui
   ```
   - **Verify:** PC 2 opens **no** Web Panel port and creates **no** `local.token` file.
   - Verify live CLI monitoring works on PC 2: `.\speedia-router.exe status --watch --interval 2`.
2. On **PC 1**, start `speedia-router-app.exe` (or `speedia-router serve --mode both`).
   - **Verify:** PC 2 transitions to **Online / Ready** in PC 1's UI with its live model inventory and hardware badge.

### 4A. Test over Wi-Fi

1. Connect PC 1 and PC 2 over **Wi-Fi**.
2. Click **Test LAN speed** (`Probar velocidad LAN`) in PC 1's UI — or run `speedia-router bench-net`.
3. **Record metrics:** RTT p50, RTT p95, jitter, encrypted mTLS bandwidth (Mbps), and verdict (**Yellow** for typical Wi-Fi `< 800 Mbps` or **Red** if latency `>= 50 ms` / jitter `>= 15 ms`). Confirm `phase2_eligible` is `false` unless all Green thresholds pass.

### 4B. Test over Ethernet Cable (Gigabit LAN)

1. Connect both PCs via **Ethernet cable** (disable Wi-Fi or select the Ethernet interface in Advanced Mode -> Load & Network).
2. Re-run **Test LAN speed** (`speedia-router bench-net`).
3. **Expected results:** Lower RTT (`< 2.5 ms` p95), low jitter (`< 1.0 ms`), higher encrypted bandwidth (`>= 800 Mbps` on clean Gigabit Ethernet -> **Green** verdict, `phase2_eligible: true`), and both historical runs recorded in Advanced Mode -> Load & Network -> Benchmark History.

---

## 5. Streaming Inference, Cancellation, Agent Keys & Automatic Failover

1. **Create a scoped Agent API Key (Advanced Mode -> Apps / Agents):**
   - Create an agent (e.g., `opencode-test`) with an optional `max_tokens_cap` (e.g., `256` for 8 GB GPU safety).
   - Copy the one-time `spdr-...` key and confirm it is never shown again after closing the banner.
2. **Test a real client (`OpenCode`, `Continue`, `Cline`, `Open WebUI`, or `curl`):**
   ```bash
   curl -N http://127.0.0.1:4667/v1/chat/completions \
     -H "Authorization: Bearer spdr-..." \
     -H "Content-Type: application/json" \
     -d '{"model":"auto","stream":true,"messages":[{"role":"user","content":"Count from 1 to 80 slowly."}]}'
   ```
   - **Expected:** Smooth SSE token streaming routed to PC 2's GPU; live metrics (`TTFT`, `tok/s`, per-agent request counter) update in PC 1's Live Observability panel.
3. **Anti-interference benchmark check:**
   - Start a long streaming prompt, and while tokens are streaming, click **Test LAN speed** (`bench-net`).
   - **Expected:** The benchmark reports **`Skipped (busy)`** without interrupting or slowing down the active stream.
4. **Mid-stream cancellation check:**
   - Start a long streaming prompt and press `Ctrl+C` (or click Stop in your IDE) after ~10 tokens.
   - **Expected:** PC 2's GPU utilization drops to idle within `< 1 s` (upstream loopback request cancelled immediately), and PC 2's `in_flight` returns to `0`.
5. **Automatic pre-first-token failover check (`mode = both`):**
   - Ensure PC 1 has a local fallback model and PC 2 is preferred/faster.
   - Stop `speedia-router` on PC 2 (or unplug PC 2's network cable), then immediately send a new request on PC 1.
   - **Expected:** PC 1 transparently fails over before the first token to PC 1's local engine and completes the response without failing the user request.
6. **Mid-stream disconnect check:**
   - Reconnect PC 2, start a long streaming request routed to PC 2, and unplug PC 2's Ethernet cable (or terminate PC 2's process) **after** tokens have started arriving.
   - **Expected:** PC 1 closes the SSE stream cleanly with an explicit `event: error` (`upstream_disconnected`) frame — **never** hanging indefinitely and **never** splicing a different model mid-sentence.

---

## 6. Node Pause/Resume & Per-Node Revocation

1. **Graceful pause & drain:**
   - Start a streaming request on PC 2 and click **Pause node** in PC 1's UI (or run `speedia-router pause` on PC 2).
   - **Expected:** The in-flight stream finishes cleanly, while any new request avoids PC 2 (`WorkerPaused`) until you click **Resume** (`speedia-router resume`).
2. **Immediate revocation:**
   - Click **Revoke** for PC 2 on PC 1 (or run `speedia-router peers revoke <node_id>`).
   - **Expected:** PC 2's active mTLS session disconnects immediately, PC 2 cannot reconnect, and any other paired node (if present) stays online uninterrupted.

---

## 7. Privacy & Zero-Leak Verification

1. Send a test chat message containing a distinctive sentinel string (e.g., `MANUAL_TEST_SECRET_PROMPT_9942`).
2. Inspect all files inside SpeedIA Router's config/cache/logs directory (`*.log`, `runtime_state.json`, `net_bench_history.json`, `api_agents.json`, `paired_peers.json`) on both PCs.
3. **Expected:**
   - **Zero** occurrences of `MANUAL_TEST_SECRET_PROMPT_9942` or any model reply.
   - **Zero** plaintext `spdr-*` API keys, pairing codes, SAS codes, or `local.token` values in any log file (`api_agents.json` stores SHA-256 hashes only).
   - Verify file permissions: owner-only (`0600` on Linux; owner-only NTFS DACL via `icacls` on Windows).

---

## Sign-off Checklist

- [ ] Portable ZIP boots and shuts down cleanly in an isolated temp folder (0 orphan processes)
- [ ] NSIS per-user installer installs without admin (`es`/`en` selector) and uninstalls cleanly
- [ ] `doctor` accurately diagnoses Windows Private vs. Public Firewall & filters virtual NICs
- [ ] Visual pairing (Flow A + SAS rejection burn) and CLI token pairing (Flow B + non-replay) verified
- [ ] `bench-net` measured honestly over both Wi-Fi and Ethernet (`SkippedBusy` verified under load)
- [ ] Streaming inference, mid-stream cancellation, pre-first-token failover, and clean mid-stream error verified
- [ ] Pause/resume drain and immediate per-node revocation verified
- [ ] Zero prompts, replies, or secrets found in logs or persisted state files
