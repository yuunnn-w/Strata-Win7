#!/usr/bin/env python3
"""Apply the patch series to a clean upstream checkout and check its shape.

This is deliberately strict: it rejects fuzz, missing headers and missing guards,
because a fuzzy patch is how a release silently changes behavior.
"""
from __future__ import annotations

import argparse
import re
import subprocess
import sys
import tomllib
from pathlib import Path

REQUIRED_HEADER = ("Subject:", "Upstream-Area:", "Guard:", "Why:", "Remove-When:")
GUARD_MARKERS = {
    "0001-cuda11-api-compat.patch": ["CUDART_VERSION >= 12000", "cudaLaunchKernelEx", "cudaGraphInstantiateWithFlags"],
    "0002-cxx17-compat.patch": ["s26_expand", "enum : bool"],
    "0003-gdn-movmatrix-fallback.patch": ["__shfl_sync", "movmatrix"],
    "0004-dflash2-enable.patch": ["df2_attn_tc_env_read", "STRATA_WIN7_NO_DFLASH2"],
    "0005-win7-cpu-sets.patch": ["STRATA_WIN7_CPU_AFFINITY", "GetProcAddress", "GetThreadGroupAffinity"],
    "0006-q4lite-cuda11.patch": ["Q4LITE_WIN7_COMPAT", "fp8_soft"],
    "0007-unbuffered-engine-stderr.patch": ["setvbuf(stderr", "_IONBF"],
    "0008-layer-major-stage-guard.patch": ["staged <= u", "device_slot(rslot)", "stage_one(u)"],
}


def run(cmd: list[str], cwd: Path, check: bool = True) -> subprocess.CompletedProcess:
    return subprocess.run(cmd, cwd=cwd, text=True, capture_output=True, check=check)


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--check", action="store_true")
    ap.add_argument("--workdir", default=".upstream")
    ap.add_argument("--lock", default="UPSTREAM.lock")
    ap.add_argument("--series", default="patches/series")
    args = ap.parse_args()

    root = Path(__file__).resolve().parents[1]
    lock_path = root / args.lock
    series_path = root / args.series
    work = root / args.workdir
    log_lines: list[str] = []

    def log(msg: str) -> None:
        print(msg)
        log_lines.append(msg)

    with lock_path.open("rb") as f:
        lock = tomllib.load(f)

    if not work.exists():
        log(f"cloning {lock['repo']} -> {work}")
        work.parent.mkdir(parents=True, exist_ok=True)
        run(["git", "clone", "--filter=blob:none", lock["repo"], str(work)], root)
    run(["git", "fetch", "--tags", "--quiet"], work)
    # reset --hard to the locked commit directly: a plain checkout would refuse when the
    # previous run left the series applied in this workdir.
    run(["git", "reset", "--hard", "--quiet", lock["commit"]], work)
    run(["git", "clean", "-fdx", "-q"], work)

    patches = [line.strip() for line in series_path.read_text(encoding="utf-8").splitlines() if line.strip()]
    failures = 0
    for name in patches:
        p = root / "patches" / name
        if not p.exists():
            log(f"MISSING {name}")
            failures += 1
            continue
        text = p.read_text(encoding="utf-8", errors="replace")
        missing = [h for h in REQUIRED_HEADER if h not in text]
        if missing:
            log(f"HEADER {name}: missing {', '.join(missing)}")
            failures += 1
        markers = GUARD_MARKERS.get(name, [])
        absent = [m for m in markers if m not in text]
        if absent:
            log(f"GUARD {name}: missing markers {', '.join(absent)}")
            failures += 1
        chk = run(["git", "apply", "--check", str(p)], work, check=False)
        if chk.returncode != 0:
            log(f"APPLY-CHECK {name}: {chk.stderr.strip()}")
            failures += 1
            continue
        app = run(["git", "apply", str(p)], work, check=False)
        if app.returncode != 0:
            log(f"APPLY {name}: {app.stderr.strip()}")
            failures += 1
        else:
            log(f"OK {name}")

    diff_check = run(["git", "diff", "--check"], work, check=False)
    if diff_check.returncode != 0:
        log(f"DIFF-CHECK: {diff_check.stdout.strip()}")
        failures += 1

    report = work / "patch_doctor.log"
    report.write_text("\n".join(log_lines) + "\n", encoding="utf-8")
    log(f"report: {report}")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
