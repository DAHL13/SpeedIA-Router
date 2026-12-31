#!/usr/bin/env python3
"""Deterministically generate or verify THIRD_PARTY_LICENSES.txt.

Sources:
  1. `cargo metadata --locked --format-version 1` (all non-workspace crates in Cargo.lock)
  2. `ui/package-lock.json` (runtime production dependencies reachable from ui/package.json `dependencies`)

Usage:
  python scripts/generate-third-party-licenses.py           # writes THIRD_PARTY_LICENSES.txt
  python scripts/generate-third-party-licenses.py --check   # exits non-zero if out of sync
"""

from __future__ import annotations

import argparse
import collections
import json
import pathlib
import re
import subprocess
import sys
from typing import Any

REPO_ROOT = pathlib.Path(__file__).resolve().parent.parent
OUTPUT_PATH = REPO_ROOT / "THIRD_PARTY_LICENSES.txt"
UI_PACKAGE_JSON = REPO_ROOT / "ui" / "package.json"
UI_LOCK_JSON = REPO_ROOT / "ui" / "package-lock.json"

FORBIDDEN_LICENSE_RE = re.compile(r"\b(A?GPL|LGPL|SSPL)\b", re.IGNORECASE)


def requires_forbidden_copyleft(spdx_expr: str) -> bool:
    """Return True if an SPDX expression cannot be satisfied without a forbidden copyleft license."""
    normalized = spdx_expr.strip()
    if not FORBIDDEN_LICENSE_RE.search(normalized):
        return False

    # Evaluate conjuncts separated by `AND` (outside parentheses): if ANY conjunct requires
    # a forbidden copyleft license, the overall expression requires it.
    conjuncts = _split_top_level(normalized, r"\s+AND\s+")
    for conj in conjuncts:
        clause = _strip_outer_parens(conj)
        if not FORBIDDEN_LICENSE_RE.search(clause):
            continue
        # Within a conjunct, disjunctive `OR` (or legacy `/`) allows picking a permissive branch.
        branches = _split_top_level(clause, r"\s+OR\s+|/")
        if all(requires_forbidden_copyleft(branch) if "(" in branch else bool(FORBIDDEN_LICENSE_RE.search(branch)) for branch in branches):
            return True
    return False


def _strip_outer_parens(expr: str) -> str:
    s = expr.strip()
    while s.startswith("(") and s.endswith(")"):
        depth = 0
        wraps_all = True
        for i, ch in enumerate(s):
            if ch == "(":
                depth += 1
            elif ch == ")":
                depth -= 1
                if depth == 0 and i != len(s) - 1:
                    wraps_all = False
                    break
        if wraps_all and depth == 0:
            s = s[1:-1].strip()
        else:
            break
    return s


def _split_top_level(expr: str, sep_pattern: str) -> list[str]:
    parts: list[str] = []
    depth = 0
    last = 0
    i = 0
    sep_re = re.compile(sep_pattern, re.IGNORECASE)
    while i < len(expr):
        ch = expr[i]
        if ch == "(":
            depth += 1
            i += 1
            continue
        if ch == ")":
            depth = max(0, depth - 1)
            i += 1
            continue
        if depth == 0:
            m = sep_re.match(expr, i)
            if m:
                parts.append(expr[last:i].strip())
                i = m.end()
                last = i
                continue
        i += 1
    parts.append(expr[last:].strip())
    return [p for p in parts if p]


def load_rust_third_party() -> list[dict[str, str]]:
    raw = subprocess.check_output(
        ["cargo", "metadata", "--locked", "--format-version", "1"],
        cwd=REPO_ROOT,
        text=True,
        encoding="utf-8",
    )
    meta: dict[str, Any] = json.loads(raw)
    workspace_ids = set(meta.get("workspace_members", []))

    crates: list[dict[str, str]] = []
    seen: set[tuple[str, str]] = set()
    for pkg in meta.get("packages", []):
        if pkg.get("id") in workspace_ids:
            continue
        name = str(pkg["name"])
        version = str(pkg["version"])
        key = (name, version)
        if key in seen:
            continue
        seen.add(key)

        lic = pkg.get("license") or pkg.get("license_file") or "UNKNOWN"
        lic_str = str(lic).strip()
        if requires_forbidden_copyleft(lic_str):
            raise SystemExit(
                f"ERROR: Forbidden copyleft license '{lic_str}' detected in Rust crate {name} {version}"
            )
        repo = str(pkg.get("repository") or pkg.get("homepage") or "").strip()
        crates.append(
            {
                "name": name,
                "version": version,
                "license": lic_str,
                "repository": repo,
            }
        )

    crates.sort(key=lambda item: (item["name"].lower(), item["name"], item["version"]))
    return crates


def load_ui_prod_third_party() -> list[dict[str, str]]:
    pkg_json = json.loads(UI_PACKAGE_JSON.read_text(encoding="utf-8"))
    lock_json = json.loads(UI_LOCK_JSON.read_text(encoding="utf-8"))
    packages: dict[str, dict[str, Any]] = lock_json.get("packages", {})

    # BFS over runtime `dependencies` only (excludes devDependencies & optional peerDependencies).
    root_deps: dict[str, str] = pkg_json.get("dependencies", {})
    visited_keys: set[str] = set()
    queue: collections.deque[str] = collections.deque()

    def resolve_dep_key(parent_key: str, dep_name: str) -> str | None:
        # Walk up nested node_modules scopes to match npm resolution rules.
        if parent_key:
            nested = f"{parent_key}/node_modules/{dep_name}"
            if nested in packages:
                return nested
        top = f"node_modules/{dep_name}"
        if top in packages:
            return top
        return None

    for dep_name in sorted(root_deps.keys()):
        resolved = resolve_dep_key("", dep_name)
        if resolved is None:
            raise SystemExit(
                f"ERROR: UI production dependency '{dep_name}' missing from ui/package-lock.json"
            )
        if resolved not in visited_keys:
            visited_keys.add(resolved)
            queue.append(resolved)

    while queue:
        current_key = queue.popleft()
        entry = packages.get(current_key, {})
        for child_name in sorted(entry.get("dependencies", {}).keys()):
            resolved = resolve_dep_key(current_key, child_name)
            if resolved and resolved not in visited_keys:
                visited_keys.add(resolved)
                queue.append(resolved)

    items: list[dict[str, str]] = []
    seen: set[tuple[str, str]] = set()
    for key in sorted(visited_keys):
        entry = packages[key]
        name = key.split("node_modules/")[-1]
        version = str(entry.get("version", "UNKNOWN"))
        if (name, version) in seen:
            continue
        seen.add((name, version))
        lic = str(entry.get("license") or "UNKNOWN").strip()
        if requires_forbidden_copyleft(lic):
            raise SystemExit(
                f"ERROR: Forbidden copyleft license '{lic}' detected in UI package {name} {version}"
            )
        resolved_url = str(entry.get("resolved") or "").strip()
        items.append(
            {
                "name": name,
                "version": version,
                "license": lic,
                "repository": resolved_url,
            }
        )

    items.sort(key=lambda item: (item["name"].lower(), item["name"], item["version"]))
    return items


def render_document(
    rust_crates: list[dict[str, str]],
    ui_packages: list[dict[str, str]],
) -> str:
    rust_license_counts = collections.Counter(item["license"] for item in rust_crates)
    ui_license_counts = collections.Counter(item["license"] for item in ui_packages)

    lines: list[str] = [
        "SpeedIA Router — Third-Party Software Licenses and Notices",
        "==========================================================",
        "",
        "SpeedIA Router itself is licensed under the MIT License (see LICENSE).",
        "This file is deterministically generated from `Cargo.lock` (via",
        "`cargo metadata --locked`) and `ui/package-lock.json` (runtime production",
        "packages bundled into the embedded Web Panel) using:",
        "  python scripts/generate-third-party-licenses.py",
        "",
        "Summary",
        "-------",
        f"- Rust third-party crates (Cargo.lock): {len(rust_crates)}",
        f"- Embedded Web UI runtime packages (ui/package-lock.json): {len(ui_packages)}",
        "- Copyleft GPL/AGPL/LGPL/SSPL dependencies: 0",
        "",
        "Rust License Expression Counts:",
    ]
    for lic, count in sorted(rust_license_counts.items(), key=lambda kv: (-kv[1], kv[0])):
        lines.append(f"  - {lic}: {count}")

    lines.append("")
    lines.append("Embedded Web UI Runtime License Counts:")
    for lic, count in sorted(ui_license_counts.items(), key=lambda kv: (-kv[1], kv[0])):
        lines.append(f"  - {lic}: {count}")

    lines.extend(
        [
            "",
            "========================================================================",
            "1. Rust Crates (from Cargo.lock)",
            "========================================================================",
            "",
        ]
    )
    for item in rust_crates:
        repo_suffix = f" | {item['repository']}" if item["repository"] else ""
        lines.append(f"- {item['name']} {item['version']} — {item['license']}{repo_suffix}")

    lines.extend(
        [
            "",
            "========================================================================",
            "2. Embedded Web UI Runtime Packages (from ui/package-lock.json)",
            "========================================================================",
            "",
        ]
    )
    for item in ui_packages:
        repo_suffix = f" | {item['repository']}" if item["repository"] else ""
        lines.append(f"- {item['name']} {item['version']} — {item['license']}{repo_suffix}")

    lines.extend(
        [
            "",
            "========================================================================",
            "3. Standard License Notices",
            "========================================================================",
            "",
            "All third-party components listed above are distributed under their",
            "respective open-source licenses (SPDX identifiers listed per package).",
            "Key license families used across this distribution:",
            "",
            "--- MIT License ---",
            "Permission is hereby granted, free of charge, to any person obtaining a copy",
            "of this software and associated documentation files (the \"Software\"), to deal",
            "in the Software without restriction, including without limitation the rights",
            "to use, copy, modify, merge, publish, distribute, sublicense, and/or sell",
            "copies of the Software, and to permit persons to whom the Software is",
            "furnished to do so, subject to the following conditions:",
            "The above copyright notice and this permission notice shall be included in all",
            "copies or substantial portions of the Software.",
            "THE SOFTWARE IS PROVIDED \"AS IS\", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR",
            "IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,",
            "FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT.",
            "",
            "--- Apache License, Version 2.0 ---",
            "Licensed under the Apache License, Version 2.0 (the \"License\"); you may not",
            "use those components except in compliance with the License. You may obtain a",
            "copy of the License at: http://www.apache.org/licenses/LICENSE-2.0",
            "Unless required by applicable law or agreed to in writing, software",
            "distributed under the License is distributed on an \"AS IS\" BASIS, WITHOUT",
            "WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.",
            "",
            "--- BSD 3-Clause License ---",
            "Redistribution and use in source and binary forms, with or without",
            "modification, are permitted provided that the conditions of the BSD 3-Clause",
            "License (https://opensource.org/licenses/BSD-3-Clause) are met.",
            "",
            "--- ISC License ---",
            "Permission to use, copy, modify, and/or distribute this software for any",
            "purpose with or without fee is hereby granted, provided that the copyright",
            "notice and this permission notice appear in all copies.",
            "",
            "--- Mozilla Public License, Version 2.0 (MPL-2.0) ---",
            "Components licensed under MPL-2.0 (e.g., `webpki-roots` or `option-ext` if",
            "present) are unmodified upstream crates whose source code is publicly",
            "available at their listed upstream repositories under",
            "https://mozilla.org/MPL/2.0/.",
            "",
            "--- zlib License ---",
            "This software is provided 'as-is', without any express or implied warranty.",
            "Full text: https://opensource.org/licenses/Zlib",
            "",
            "--- Unicode License v3 (Unicode-3.0) ---",
            "Full text: https://www.unicode.org/license.txt",
            "",
            "--- The Unlicense ---",
            "Public domain dedication: https://unlicense.org/",
            "",
        ]
    )

    return "\n".join(lines)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--check",
        action="store_true",
        help="Verify THIRD_PARTY_LICENSES.txt is up to date without modifying it.",
    )
    args = parser.parse_args()

    rust_crates = load_rust_third_party()
    ui_packages = load_ui_prod_third_party()
    rendered = render_document(rust_crates, ui_packages)

    if args.check:
        if not OUTPUT_PATH.exists():
            print(f"ERROR: {OUTPUT_PATH} does not exist.", file=sys.stderr)
            return 1
        existing = OUTPUT_PATH.read_bytes().decode("utf-8").replace("\r\n", "\n")
        if existing != rendered:
            print(
                "ERROR: THIRD_PARTY_LICENSES.txt is out of sync with Cargo.lock / ui/package-lock.json.\n"
                "Run: python scripts/generate-third-party-licenses.py",
                file=sys.stderr,
            )
            return 1
        print(
            f"OK: THIRD_PARTY_LICENSES.txt is in sync "
            f"({len(rust_crates)} Rust crates, {len(ui_packages)} UI runtime packages)."
        )
        return 0

    OUTPUT_PATH.write_bytes(rendered.encode("utf-8"))
    print(
        f"Wrote {OUTPUT_PATH.name} "
        f"({len(rust_crates)} Rust crates, {len(ui_packages)} UI runtime packages)."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
