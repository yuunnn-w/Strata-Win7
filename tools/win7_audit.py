#!/usr/bin/env python3
"""Windows 7 import audit for the engine and the CUDA runtime DLLs.

Runs `dumpbin /imports` and flags:
  * api-ms-win-* imports (UCRT/API sets)
  * a known list of Windows 8+ APIs
  * optionally, YY.Depends.Analyzer with /Target:6.1.7600 /IgnoreReady

Exit code 1 when a non-allowlisted Win8+ API is found.
"""
from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path

WIN8_PLUS = {
    "GetSystemTimePreciseAsFileTime",
    "WaitOnAddress",
    "WakeByAddressSingle",
    "WakeByAddressAll",
    "ProcessPrng",
    "GetThreadDescription",
    "SetThreadDescription",
    "CreateFile2",
    "GetFirmwareType",
    "GetSystemCpuSetInformation",
    "SetThreadSelectedCpuSets",
    "GetThreadSelectedCpuSets",
    "GetTempPath2W",
    "GetPackageFamilyName",
    "GetCurrentPackageId",
    "GetPackageFullName",
    "SetThreadDescription",
}

# APIs handled by YY-Thunks or by our own Win7 fallback.
ALLOW = {
    "GetSystemTimePreciseAsFileTime",
    "WaitOnAddress",
    "WakeByAddressSingle",
    "WakeByAddressAll",
    "ProcessPrng",
    "GetThreadDescription",
    "SetThreadDescription",
    "CreateFile2",
    "GetFirmwareType",
}


def find_dumpbin() -> str:
    for base in (
        os.environ.get("VCToolsInstallDir"),
        r"C:\Program Files (x86)\Microsoft Visual Studio\2019\BuildTools\VC\Tools\MSVC\14.29.30133",
    ):
        if not base:
            continue
        p = Path(base) / "bin" / "Hostx64" / "x64" / "dumpbin.exe"
        if p.exists():
            return str(p)
    found = shutil.which("dumpbin")
    if found:
        return found
    raise SystemExit("dumpbin not found; run inside a VS x64 environment")


def dump_imports(dumpbin: str, binary: Path) -> dict[str, list[str]]:
    out = subprocess.check_output([dumpbin, "/imports", str(binary)], text=True, errors="replace")
    imports: dict[str, list[str]] = {}
    current = None
    for line in out.splitlines():
        m = re.match(r"\s+([A-Za-z0-9_.-]+\.dll)\s*$", line, re.I)
        if m:
            current = m.group(1)
            imports.setdefault(current, [])
            continue
        m = re.match(r"\s+[0-9A-F]+\s+([A-Za-z_][A-Za-z0-9_@?$]*)", line, re.I)
        if m and current:
            imports[current].append(m.group(1))
    return imports


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--engine", required=True)
    ap.add_argument("--out", default="build/audit")
    ap.add_argument("--cuda-bin", default=os.environ.get("CUDA_PATH", ""))
    ap.add_argument("--analyzer", default="tools/yy/YY.Depends.Analyzer.exe")
    ap.add_argument("--known-gaps", default="tools/win7_known_gaps.txt")
    ap.add_argument("--allow-known-gaps", action="store_true")
    args = ap.parse_args()

    outdir = Path(args.out)
    outdir.mkdir(parents=True, exist_ok=True)
    dumpbin = find_dumpbin()

    known_gaps = set()
    if args.allow_known_gaps:
        kg = Path(args.known_gaps)
        if kg.exists():
            for line in kg.read_text(encoding="utf-8").splitlines():
                line = line.strip()
                if line and not line.startswith("#"):
                    known_gaps.add(line.split("!")[-1])

    binaries = [Path(args.engine)]
    if args.cuda_bin:
        for name in ("cudart64_110.dll", "cublas64_11.dll", "cublasLt64_11.dll"):
            p = Path(args.cuda_bin) / "bin" / name
            if p.exists():
                binaries.append(p)

    report: dict[str, object] = {"binaries": {}, "findings": []}
    bad = 0
    for b in binaries:
        imports = dump_imports(dumpbin, b)
        flags = []
        for dll, funcs in imports.items():
            if dll.lower().startswith("api-ms-win-"):
                flags.append({"dll": dll, "function": "*", "reason": "API set"})
            for f in funcs:
                if f in WIN8_PLUS and f not in ALLOW and f not in known_gaps:
                    flags.append({"dll": dll, "function": f, "reason": "Win8+ API"})
        report["binaries"][str(b)] = {"imports": imports, "flags": flags, "known_gaps": sorted(known_gaps)}
        if flags:
            bad += len(flags)

    analyzer = Path(args.analyzer)
    if analyzer.exists():
        for b in [Path(args.engine)]:
            md = outdir / (b.name + ".win7.md")
            subprocess.run(
                [str(analyzer), str(b), "/Target:6.1.7600", "/IgnoreReady"],
                check=False,
                capture_output=True,
                text=True,
            )
            if md.exists():
                report.setdefault("analyzer", {})[str(b)] = md.read_text(encoding="utf-8", errors="replace")
                (outdir / md.name).write_text(md.read_text(encoding="utf-8", errors="replace"), encoding="utf-8")
    else:
        report["analyzer"] = "not found (optional in this audit)"

    (outdir / "win7_audit.json").write_text(json.dumps(report, indent=2), encoding="utf-8")
    print(json.dumps({"findings": bad, "report": str(outdir / "win7_audit.json")}, indent=2))
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
