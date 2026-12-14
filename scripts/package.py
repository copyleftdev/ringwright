#!/usr/bin/env python3
"""Packs a built `ringwright` binary with its notices and dependency licenses.

usage: scripts/package.py <target triple> <version> <binary> <output directory>
"""
import json
import pathlib
import shutil
import subprocess
import sys
import tarfile

ROOT = pathlib.Path(__file__).resolve().parent.parent
FILES = ["README.md", "LICENSE-MIT", "LICENSE-APACHE", "THIRD_PARTY_NOTICES.md",
         "examples/widen-plate.json"]
LICENSE_NAMES = ("license", "licence", "copying", "notice", "copyright", "unlicense")


OCCT_NOTICE = """This program uses Open CASCADE Technology {version} and is based on facilities
it provides. Open CASCADE Technology is linked statically and is licensed under
the GNU LGPL version 2.1 with the Open CASCADE exception 1.0. Both texts are in
this folder: LICENSE_LGPL_21.txt and OCCT_LGPL_EXCEPTION.txt.

Source of the version built into this binary, with the patches used to build it:
https://crates.io/crates/occt-sys/{version}

To use your own build of Open CASCADE, rebuild Ringwright from its source with
RINGWRIGHT_OCCT_ROOT set to your installation:
https://github.com/copyleftdev/ringwright
"""


def metadata(target):
    out = subprocess.run(
        ["cargo", "metadata", "--format-version", "1", "--locked",
         "--features", "ringwright/occt", "--filter-platform", target],
        cwd=ROOT, check=True, capture_output=True, text=True).stdout
    return json.loads(out)


def add_occt(meta, stage):
    """`occt-sys` is a build dependency, but what it builds ends up in the binary."""
    found = [p for p in meta["packages"] if p["name"] == "occt-sys"]
    if len(found) != 1:
        sys.exit(f"expected one occt-sys package, found {len(found)}")
    source = pathlib.Path(found[0]["manifest_path"]).parent / "OCCT"
    for name in ("LICENSE_LGPL_21.txt", "OCCT_LGPL_EXCEPTION.txt"):
        shutil.copy(source / name, stage / name)
    (stage / "OPEN_CASCADE.txt").write_text(OCCT_NOTICE.format(version=found[0]["version"]))


def linked_packages(meta):
    """Every package built into the CLI, leaving out dev and build ones."""
    packages = {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    todo = [i for i in meta["workspace_members"] if packages[i]["name"] == "ringwright"]
    seen = set()
    while todo:
        current = todo.pop()
        if current in seen:
            continue
        seen.add(current)
        for dep in nodes[current]["deps"]:
            if any(kind["kind"] is None for kind in dep["dep_kinds"]):
                todo.append(dep["pkg"])
    others = [packages[i] for i in seen if packages[i]["source"]]
    return sorted(others, key=lambda p: (p["name"], p["version"]))


def licenses(meta):
    parts = ["Licenses of the third-party crates built into this binary.\n"]
    for package in linked_packages(meta):
        parts.append(f"\n{'=' * 72}\n{package['name']} {package['version']}"
                     f" ({package['license'] or 'see files below'})\n{'=' * 72}\n")
        source = pathlib.Path(package["manifest_path"]).parent
        texts = [f for f in sorted(source.iterdir())
                 if f.is_file() and f.name.lower().startswith(LICENSE_NAMES)]
        if not texts:
            parts.append(f"The crate ships no license file. Source: "
                         f"{package['repository'] or 'crates.io'}\n")
        for text in texts:
            parts.append(f"\n--- {text.name}\n{text.read_text(errors='replace')}\n")
    return "".join(parts)


def main():
    target, version, binary, out = sys.argv[1:]
    name = f"ringwright-{version}-{target}"
    out = pathlib.Path(out)
    stage = out / name
    shutil.rmtree(stage, ignore_errors=True)
    stage.mkdir(parents=True)
    shutil.copy(binary, stage / "ringwright")
    for file in FILES:
        shutil.copy(ROOT / file, stage / pathlib.Path(file).name)
    meta = metadata(target)
    (stage / "THIRD_PARTY_LICENSES.txt").write_text(licenses(meta))
    add_occt(meta, stage)
    with tarfile.open(out / f"{name}.tar.gz", "w:gz") as archive:
        archive.add(stage, arcname=name)
    print(out / f"{name}.tar.gz")


if __name__ == "__main__":
    main()
