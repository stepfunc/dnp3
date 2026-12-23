#!/usr/bin/env python3
# Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
# No use to design, develop, specify, test, validate, or improve Other Implementations,
# subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
# Text and data mining rights, including for AI training, are reserved under
# Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.
"""List the public paths through which a crate re-exports items of another crate.

usage: core-reexports.py <rustdoc JSON of the re-exporting crate> <name of the re-exported crate>

cargo-semver-checks can't follow a re-export into another crate, so it doesn't see one removed.
This walks the crate's public modules from its root, skipping hidden ones, and prints, sorted,
each public path that re-exports an item of the other crate, or for a glob, the path and the module
it re-exports (`path::* of module`). An item counts only by its path: the other crate may move it.
CI compares the paths of the base revision with those of the change: a missing one is a removed
re-export. What the re-exported items contain is the other crate's own semver check.
"""

import json
import sys


def hidden(item):
    return any("#[doc(hidden)]" in str(attr) for attr in item.get("attrs", []))


def walk(index, module_id, path, source_prefix, out, followed):
    for child_id in index[module_id]["inner"]["module"]["items"]:
        item = index.get(str(child_id))
        if item is None or item["visibility"] != "public" or hidden(item):
            continue
        # a module is listed at every path that reaches it, but a path follows each item once, so
        # a module that re-exports itself or a parent ends
        if child_id in followed:
            continue
        followed_here = followed | {child_id}
        inner = item["inner"]
        if "module" in inner:
            walk(index, str(child_id), f"{path}::{item['name']}", source_prefix, out, followed_here)
        elif "use" in inner:
            use = inner["use"]
            target = index.get(str(use["id"])) if use["id"] is not None else None
            if use["source"].split("::")[0] == source_prefix:
                name = f"* of {use['source']}" if use["is_glob"] else use["name"]
                out.add(f"{path}::{name}")
            elif target is not None and "module" in target["inner"]:
                # a local module re-exported, or its items by a glob
                inner_path = path if use["is_glob"] else f"{path}::{use['name']}"
                walk(index, str(use["id"]), inner_path, source_prefix, out, followed_here)


def main():
    doc_path, source_crate = sys.argv[1], sys.argv[2]
    with open(doc_path) as f:
        doc = json.load(f)
    index = doc["index"]
    root = str(doc["root"])
    out = set()
    walk(index, root, index[root]["name"], source_crate, out, frozenset())
    for line in sorted(out):
        print(line)


if __name__ == "__main__":
    main()
