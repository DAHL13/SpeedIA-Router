#!/usr/bin/env bash
# Reproducibly builds and packages the SpeedIA Router Linux x86_64 headless CLI tarball
# (`SpeedIA-Router-<version>-linux-x86_64-cli.tar.gz`) and `SHA256SUMS-linux.txt` in dist/release/.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
OUT_DIR="${OUT_DIR:-${REPO_ROOT}/dist/release}"
SKIP_BUILD="${SKIP_BUILD:-0}"

cd "${REPO_ROOT}"

echo "==> Checking version synchronization across Cargo.toml, tauri.conf.json, and ui/package.json"
VERSION="$(python3 - <<'PY'
import json, pathlib, re, sys

root = pathlib.Path(".")
cargo = (root / "Cargo.toml").read_text(encoding="utf-8")
m = re.search(r'(?ms)\[workspace\.package\].*?^\s*version\s*=\s*"([^"]+)"', cargo)
if not m:
    sys.exit("ERROR: could not read [workspace.package] version from Cargo.toml")
cargo_ver = m.group(1)
tauri_ver = json.loads((root / "src-tauri" / "tauri.conf.json").read_text(encoding="utf-8"))["version"]
ui_ver = json.loads((root / "ui" / "package.json").read_text(encoding="utf-8"))["version"]
if not (cargo_ver == tauri_ver == ui_ver):
    sys.exit(f"ERROR: version mismatch Cargo={cargo_ver} tauri={tauri_ver} ui={ui_ver}")
if not re.fullmatch(r"\d+\.\d+\.\d+", cargo_ver):
    sys.exit(f"ERROR: invalid version '{cargo_ver}'")
print(cargo_ver)
PY
)"

echo "==> Packaging SpeedIA Router v${VERSION} (Linux x86_64 headless CLI)"

echo "==> Verifying THIRD_PARTY_LICENSES.txt sync"
python3 "${REPO_ROOT}/scripts/generate-third-party-licenses.py" --check

if [[ "${SKIP_BUILD}" != "1" ]]; then
  echo "==> Building embedded Web UI (ui/dist)"
  (
    cd "${REPO_ROOT}/ui"
    if [[ ! -d node_modules || "${CI:-}" == "true" ]]; then
      npm ci
    fi
    npm run build
  )

  echo "==> Verifying zero GUI/Tauri dependencies in speedia-router"
  TREE="$(cargo tree --locked -p speedia-router -e normal)"
  if echo "${TREE}" | grep -Eq '\b(tauri|wry|tao|webkit2gtk|gtk|tray-icon)\b'; then
    echo "ERROR: speedia-router must not depend on GUI/Tauri crates" >&2
    exit 1
  fi

  echo "==> Building headless speedia-router release binary (--locked)"
  cargo build --release --locked -p speedia-router
fi

BIN_PATH="${REPO_ROOT}/target/release/speedia-router"
if [[ ! -x "${BIN_PATH}" ]]; then
  echo "ERROR: release binary not found or not executable: ${BIN_PATH}" >&2
  exit 1
fi

mkdir -p "${OUT_DIR}"
ARCHIVE_STEM="SpeedIA-Router-${VERSION}-linux-x86_64-cli"
ARCHIVE_NAME="${ARCHIVE_STEM}.tar.gz"
ARCHIVE_PATH="${OUT_DIR}/${ARCHIVE_NAME}"
SUMS_PATH="${OUT_DIR}/SHA256SUMS-linux.txt"

STAGE_DIR="$(mktemp -d "${TMPDIR:-/tmp}/speedia-router-pkg-linux.XXXXXX")"
trap 'rm -rf "${STAGE_DIR}"' EXIT

BUNDLE_DIR="${STAGE_DIR}/${ARCHIVE_STEM}"
mkdir -p "${BUNDLE_DIR}"
install -m 0755 "${BIN_PATH}" "${BUNDLE_DIR}/speedia-router"
install -m 0644 "${REPO_ROOT}/LICENSE" "${BUNDLE_DIR}/LICENSE"
install -m 0644 "${REPO_ROOT}/THIRD_PARTY_LICENSES.txt" "${BUNDLE_DIR}/THIRD_PARTY_LICENSES.txt"

echo "==> Creating tarball: ${ARCHIVE_NAME}"
tar -C "${STAGE_DIR}" -czf "${ARCHIVE_PATH}" "${ARCHIVE_STEM}"

echo "==> Verifying archive contents"
TAR_LIST="$(tar -tzf "${ARCHIVE_PATH}")"
for required in \
  "${ARCHIVE_STEM}/speedia-router" \
  "${ARCHIVE_STEM}/LICENSE" \
  "${ARCHIVE_STEM}/THIRD_PARTY_LICENSES.txt"; do
  if ! grep -Fxq "${required}" <<< "${TAR_LIST}"; then
    echo "ERROR: tarball missing required entry: ${required}" >&2
    exit 1
  fi
done

echo "==> Generating and verifying SHA256SUMS-linux.txt (LF)"
(
  cd "${OUT_DIR}"
  sha256sum "${ARCHIVE_NAME}" > "${SUMS_PATH}"
  sha256sum -c "${SUMS_PATH}"
)

echo "==> Linux packaging complete: ${ARCHIVE_PATH}"
