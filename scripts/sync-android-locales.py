#!/usr/bin/env python3
"""Sync locales/*.json into Android phone and Wear OS strings.xml files.

Usage:
  python3 scripts/sync-android-locales.py          # generate/update XML files
  python3 scripts/sync-android-locales.py --check  # verify XML files are up to date
"""

from __future__ import annotations

import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
LOCALES_DIR = ROOT / "locales"
TARGETS = {
    "phone": (ROOT / "android/phone/src/main/res", ("app.", "android.")),
    "watch": (ROOT / "android/watch/src/main/res", ("app.", "watch.")),
}


def xml_escape(value: str) -> str:
    value = value.replace("&", "&amp;")
    value = value.replace("<", "&lt;")
    value = value.replace(">", "&gt;")
    value = value.replace('"', '\\"')
    value = value.replace("'", "\\'")
    value = value.replace("\n", "\\n")
    # Convert simple {placeholder} into %1$s for Android string formatting if present.
    if "{url}" in value:
        value = value.replace("{url}", "%1$s")
    return value


def key_to_android_name(key: str) -> str:
    return key.replace(".", "_")


def render_xml(entries: dict[str, str], prefixes: tuple[str, ...]) -> str:
    lines = [
        '<?xml version="1.0" encoding="utf-8"?>',
        "<!-- Auto-generated from locales/*.json by scripts/sync-android-locales.py -->",
        "<resources>",
    ]
    for key in sorted(entries):
        if key.startswith("_meta."):
            continue
        if not key.startswith(prefixes):
            continue
        name = key_to_android_name(key)
        text = xml_escape(entries[key])
        lines.append(f'    <string name="{name}">{text}</string>')
    lines.append("</resources>")
    lines.append("")
    return "\n".join(lines)


def main() -> int:
    check_only = "--check" in sys.argv[1:]
    locale_files = sorted(LOCALES_DIR.glob("*.json"))
    if not locale_files:
        print("No locale JSON files found in locales/", file=sys.stderr)
        return 1

    base = json.loads((LOCALES_DIR / "en.json").read_text(encoding="utf-8"))
    out_of_sync: list[Path] = []

    for locale_file in locale_files:
        code = locale_file.stem.lower()
        data = json.loads(locale_file.read_text(encoding="utf-8"))
        merged = {**base, **data}
        values_dir_name = "values" if code == "en" else f"values-{code}"

        for _, (res_dir, prefixes) in TARGETS.items():
            target_path = res_dir / values_dir_name / "strings.xml"
            rendered = render_xml(merged, prefixes)
            if check_only:
                if not target_path.exists() or target_path.read_text(encoding="utf-8") != rendered:
                    out_of_sync.append(target_path)
            else:
                target_path.parent.mkdir(parents=True, exist_ok=True)
                target_path.write_text(rendered, encoding="utf-8")
                print(f"Wrote {target_path.relative_to(ROOT)}")

    if check_only:
        if out_of_sync:
            for path in out_of_sync:
                print(f"Out of sync: {path.relative_to(ROOT)}", file=sys.stderr)
            return 1
        print("Android/Wear OS strings.xml files are in sync with locales/*.json")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
