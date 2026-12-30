"""Writes THIRD-PARTY-NOTICES.txt for the installer: Windows Terminal's
defaults (embedded in oxide.exe), 7-Zip's library (7z.dll) and every crate linked into it, with the
licence texts they come with.

    cargo metadata --format-version 1 | python installer/notices.py OUT
"""
import json
import pathlib
import sys

MIT_WT = """Windows Terminal (https://github.com/microsoft/terminal)
assets/terminal-defaults.json is taken from Windows Terminal's defaults.json.

MIT License

Copyright (c) Microsoft Corporation. All rights reserved.

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
"""


def linked(meta):
    """Packages reached from the root through normal (not build or dev) deps."""
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    seen, stack = set(), [meta["resolve"]["root"]]
    while stack:
        i = stack.pop()
        if i in seen:
            continue
        seen.add(i)
        for d in nodes[i]["deps"]:
            if any(k["kind"] is None for k in d["dep_kinds"]):
                stack.append(d["pkg"])
    seen.discard(meta["resolve"]["root"])
    pkgs = {p["id"]: p for p in meta["packages"]}
    return sorted((pkgs[i] for i in seen), key=lambda p: (p["name"], p["version"]))


def licence_files(p):
    d = pathlib.Path(p["manifest_path"]).parent
    names = ("LICENSE", "LICENCE", "COPYING", "UNLICENSE", "NOTICE")
    return sorted(f for f in d.iterdir() if f.is_file() and f.name.upper().startswith(names))


def main():
    meta = json.load(sys.stdin)
    out = [
        "Oxide includes the following third-party software.",
        "",
        "=" * 78,
        MIT_WT,
        "=" * 78,
        "7-Zip 26.00 (https://www.7-zip.org), as 7z.dll, unmodified.",
        "Its source code: https://github.com/ip7z/7zip",
        "",
        (pathlib.Path(__file__).parent.parent / "assets" / "7z-license.txt").read_text(encoding="utf-8"),
    ]
    for p in linked(meta):
        out += ["=" * 78, f"{p['name']} {p['version']}  ({p.get('license') or 'see below'})"]
        if p.get("repository"):
            out.append(p["repository"])
        out.append("")
        files = licence_files(p)
        for f in files:
            out += [f"--- {f.name} ---", f.read_text(encoding="utf-8", errors="replace").strip(), ""]
        if not files:
            out += ["(No licence file is shipped with this crate; licence: " + (p.get("license") or "unknown") + ")", ""]
    pathlib.Path(sys.argv[1]).write_text("\n".join(out) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
