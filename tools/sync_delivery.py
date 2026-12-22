#!/usr/bin/env python3
"""Refresh the local delivery folder from the build outputs and this repository.

The delivery folder is what gets copied onto a production machine, so it is assembled from the
same parts tools/package.ps1 stages for a release zip. Model files are never touched: they live in
the folder and are the only thing here that does not come from a build.

Only files whose bytes differ are rewritten, so the folder keeps its timestamps and a run says
what actually changed.
"""
from __future__ import annotations

import argparse
import hashlib
import shutil
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DEFAULT_DELIVERY = ROOT.parent / "交付包"
DEFAULT_CUDA = r"C:\Program Files\NVIDIA GPU Computing Toolkit\CUDA\v11.4\bin"

DELIVERY = DEFAULT_DELIVERY
DRY = False

# The manifest covers everything the folder ships, not what a running service leaves behind.
SKIP_DIRS = {"logs", "profiles/.agent-backups"}
SKIP_NAMES = {"SHA256SUMS"}
SKIP_SUFFIXES = (".last-good",)
SESSIONS_KEEP = "sessions/README.txt"


def digest(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def put(src: Path, dst: Path, changes: list[str]) -> None:
    if not src.exists():
        raise SystemExit(f"missing source: {src}")
    if dst.exists() and digest(src) == digest(dst):
        return
    changes.append(f"{dst.relative_to(DELIVERY)}  <- {src.relative_to(ROOT) if src.is_relative_to(ROOT) else src}")
    if DRY:
        return
    dst.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(src, dst)


def put_text(text: str, dst: Path, changes: list[str]) -> None:
    data = text.replace("\r\n", "\n").encode("utf-8")
    if dst.exists() and digest(dst) == hashlib.sha256(data).hexdigest():
        return
    changes.append(f"{dst.relative_to(DELIVERY)}  <- generated")
    if DRY:
        return
    dst.parent.mkdir(parents=True, exist_ok=True)
    dst.write_bytes(data)


def mirror_dir(src: Path, dst: Path, changes: list[str], skip: set[str]) -> None:
    if not src.is_dir():
        raise SystemExit(f"missing source directory: {src}")
    want = {p.relative_to(src) for p in src.rglob("*") if p.is_file() and p.name not in skip}
    have = {p.relative_to(dst) for p in dst.rglob("*") if p.is_file()} if dst.is_dir() else set()
    for rel in sorted(have - want):
        changes.append(f"{(dst / rel).relative_to(DELIVERY)}  <- removed")
        if not DRY:
            (dst / rel).unlink()
    for rel in sorted(want):
        put(src / rel, dst / rel, changes)


def root_config(profile: Path) -> str:
    """profiles/strata-16g.toml, rewritten for the delivery root: the profile resolves through ../
    because it sits in profiles/, the root file does not."""
    text = profile.read_text(encoding="utf-8")
    note = "# 权重/配置相对本文件目录解析；这是交付包根目录的默认 16GB 配置（等同 profiles/strata-16g.toml）。"
    lines = text.splitlines()
    if len(lines) < 2 or not lines[1].startswith("# 权重/配置相对本文件目录解析"):
        raise SystemExit(f"{profile}: the header this tool rewrites is not there")
    lines[1] = note
    return "\n".join(lines).replace("../", "") + "\n"


def manifest() -> list[str]:
    found: list[tuple[str, Path]] = []
    for path in DELIVERY.rglob("*"):
        if not path.is_file():
            continue
        rel = path.relative_to(DELIVERY).as_posix()
        if path.name in SKIP_NAMES or path.name.endswith(SKIP_SUFFIXES):
            continue
        if any(rel.startswith(d + "/") for d in SKIP_DIRS):
            continue
        if rel.startswith("sessions/") and rel != SESSIONS_KEEP:
            continue
        found.append((rel, path))
    # Sorted by the manifest's own path strings in byte order, so the file is the same on every machine.
    return [f"{digest(path)} *./{rel}" for rel, path in sorted(found, key=lambda item: item[0].encode("utf-8"))]


def main() -> int:
    global DELIVERY, DRY
    ap = argparse.ArgumentParser()
    ap.add_argument("--delivery", default=str(DEFAULT_DELIVERY))
    ap.add_argument("--engine-build", default="build/engine")
    ap.add_argument("--shell-exe", default="shell/target/x86_64-win7-windows-msvc/release/strata-server.exe")
    ap.add_argument("--vision-exe", default="build/vision/bin/strata-vision.exe")
    ap.add_argument("--cuda-bin", default=DEFAULT_CUDA)
    ap.add_argument("--dry-run", action="store_true", help="print what would change, write nothing")
    args = ap.parse_args()
    DRY = args.dry_run

    DELIVERY = Path(args.delivery).resolve()
    if not DELIVERY.is_dir():
        raise SystemExit(f"delivery folder not found: {DELIVERY}")

    eng = Path(args.engine_build)
    if not eng.is_absolute():
        eng = ROOT / eng
    cuda = Path(args.cuda_bin)

    changes: list[str] = []

    # Programs and the CUDA runtime: the four exes come from the three build scripts.
    for name, src in (
        ("strata-engine.exe", eng / "strata.exe"),
        ("strata-device.exe", eng / "strata-device.exe"),
        ("strata-server.exe", ROOT / args.shell_exe),
        ("strata-vision.exe", ROOT / args.vision_exe),
    ):
        put(src, DELIVERY / name, changes)
    for dll in ("cudart64_110.dll", "cublas64_11.dll", "cublasLt64_11.dll"):
        put(cuda / dll, DELIVERY / dll, changes)

    # The page, the four profiles, the launchers, the license and the notes.
    mirror_dir(ROOT / "web", DELIVERY / "web", changes, skip={"UPSTREAM.md"})
    for profile in sorted((ROOT / "profiles").glob("strata-*.toml")):
        put(profile, DELIVERY / "profiles" / profile.name, changes)
    put_text(root_config(ROOT / "profiles" / "strata-16g.toml"), DELIVERY / "strata.toml", changes)
    for bat in sorted(ROOT.glob("start*.bat")):
        put(bat, DELIVERY / bat.name, changes)
    put_text((ROOT / "VERSION").read_text(encoding="utf-8"), DELIVERY / "VERSION", changes)
    for src, dst in (
        ("LICENSE", "LICENSE"),
        ("NOTICE", "NOTICE"),
        ("docs/MODEL.txt", "MODEL.txt"),
        ("docs/WIN7-README.txt", "WIN7-README.txt"),
        ("docs/AGENT_GUIDE.md", "AGENT_GUIDE.md"),
        ("docs/AGENT_GUIDE.md", "AGENTS.md"),
        ("docs/sessions-README.txt", "sessions/README.txt"),
    ):
        put(ROOT / src, DELIVERY / dst, changes)

    if DRY:
        for rel in changes:
            print(f"would write {rel}")
        if changes:
            print(f"{len(changes)} file(s) would change and SHA256SUMS would be rewritten; nothing written.")
        else:
            print(f"{DELIVERY} is already current ({len(manifest())} files).")
        return 0

    lines = manifest()
    body = "\n".join(lines) + "\n"
    if (DELIVERY / "SHA256SUMS").exists():
        current = (DELIVERY / "SHA256SUMS").read_text(encoding="utf-8")
    else:
        current = None
    if current != body:
        (DELIVERY / "SHA256SUMS").write_text(body, encoding="utf-8", newline="\n")

    for rel in changes:
        print(f"updated {rel}")
    if not changes and current is not None:
        print(f"{DELIVERY} is already current ({len(lines)} files).")
    else:
        print(f"{len(changes)} file(s) written, {len(lines)} manifest entries.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
