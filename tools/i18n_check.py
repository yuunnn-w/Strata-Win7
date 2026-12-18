#!/usr/bin/env python3
"""Check that the page's Chinese catalog covers every key the code and HTML ask for.

The English text lives in the code (`tr("key", "English")`, `data-i18n="key"`), and every other
language is a catalog under web/locales/.  Chinese is the default and the one this project keeps
complete, so a key without a zh entry is a bug: the page would show English in the middle of a
Chinese interface.  Other catalogs are allowed to be partial (i18n.js falls back to the code text).

Usage: python tools/i18n_check.py [--web web] [--locale zh] [--show-unused]
"""
from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path

TR_RE = re.compile(r'\btr\(\s*"([a-zA-Z0-9_.-]+)"')
ATTR_RE = re.compile(r'data-i18n(?:-(?:title|label|placeholder|aria))?\s*=\s*"([a-zA-Z0-9_.-]+)"')
PLURAL_RE = re.compile(r'\btr\(\s*"([a-zA-Z0-9_.-]+)"\s*,\s*\{')


PLURAL_FORMS = {"zero", "one", "two", "few", "many", "other"}


def flatten(catalog: object, prefix: str = "") -> set[str]:
    """Keys of a catalog. A plural entry (`{"one": …, "other": …}`) counts as its own key."""
    found: set[str] = set()
    if isinstance(catalog, dict):
        for key, value in catalog.items():
            if isinstance(value, dict) and not set(value) <= PLURAL_FORMS:
                found |= flatten(value, f"{prefix}{key}.")
            else:
                found.add(f"{prefix}{key}")
    return found


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--web", default="web")
    ap.add_argument("--locale", default="zh")
    ap.add_argument("--show-unused", action="store_true",
                    help="also list catalog entries no literal tr() call names (many keys are built "
                         "at runtime, so this is only a hint)")
    args = ap.parse_args()

    web = Path(args.web)
    used: set[str] = set()
    # i18n.js is the library: its tr(key, english) signature has variable keys, not real ones.
    sources = [s for s in list(web.glob("*.js")) + list(web.glob("*.html")) if s.name != "i18n.js"]
    for source in sources:
        text = source.read_text(encoding="utf-8", errors="replace")
        used |= set(TR_RE.findall(text)) | set(ATTR_RE.findall(text))

    catalog_path = web / "locales" / f"{args.locale}.json"
    if not catalog_path.is_file():
        print(f"missing catalog: {catalog_path}")
        return 1
    catalog = flatten(json.loads(catalog_path.read_text(encoding="utf-8")))

    missing = sorted(used - catalog)
    unused = sorted(catalog - used)
    print(f"{len(used)} keys used, {len(catalog)} in {args.locale}.json")
    for key in missing:
        print(f"missing from {args.locale}.json: {key}")
    if args.show_unused:
        for key in unused:
            print(f"in {args.locale}.json but no literal call: {key}")
    return 1 if missing else 0


if __name__ == "__main__":
    sys.exit(main())
