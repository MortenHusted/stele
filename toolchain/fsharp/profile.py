"""Print a pinned F# profile for an installed SDK. Reads files, runs nothing.

Usage: profile.py DOTNET_ROOT SDK_VERSION RUNTIME_VERSION HELPER_DIR
                  LANGUAGE_VERSION DEFINES SOURCE...
DEFINES is a comma list, empty for none. SOURCE is in compilation order.
"""
import hashlib
import json
import sys
from pathlib import Path


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def pinned(directory, files):
    return {
        "directory": str(directory),
        "files": {p.relative_to(directory).as_posix(): digest(p) for p in sorted(files)},
    }


def main():
    root, sdk, runtime, helper, language, defines, *sources = sys.argv[1:]
    root, helper = Path(root).resolve(), Path(helper).resolve()
    framework = "net" + runtime.rsplit(".", 1)[0]
    pack = root / "packs/Microsoft.NETCore.App.Ref" / runtime / "ref" / framework
    references = [*sorted(pack.glob("*.dll")), root / "sdk" / sdk / "FSharp/FSharp.Core.dll"]
    loaded = [root / "dotnet"]
    for directory in ("host/fxr", "shared/Microsoft.NETCore.App"):
        loaded += (p for p in (root / directory / runtime).iterdir() if p.is_file())
    profile = {
        "schema": "fsharp-profile/1",
        "target_framework": framework,
        "language_version": language,
        "runtime_version": runtime,
        "defines": sorted(filter(None, defines.split(","))),
        "sources": sources,
        "references": [
            {"path": p.name, "physical": str(p), "sha256": digest(p)} for p in references
        ],
        "runtime": pinned(root, loaded),
        "helper": pinned(helper, helper.iterdir()),
    }
    json.dump(profile, sys.stdout, indent=1)


main()
