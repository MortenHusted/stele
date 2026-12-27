"""Print a pinned F# profile for an installed SDK. Reads files, runs nothing.

Usage: profile.py DOTNET_ROOT SDK_VERSION RUNTIME_VERSION HELPER_DIR
                  LANGUAGE_VERSION DEFINES SOURCE...
DEFINES is a comma list, empty for none. SOURCE is in compilation order.
"""
import hashlib
import json
import sys
from pathlib import Path

# What the .NET runtime loads from an arm64 Debian or Ubuntu system.
LINUX_LOADER = "/lib/ld-linux-aarch64.so.1"
LINUX_DIRECTORY = "/lib/aarch64-linux-gnu"
LINUX_LIBRARIES = [
    "libc.so.6", "libcrypto.so.3", "libdl.so.2", "libgcc_s.so.1", "libm.so.6",
    "libpthread.so.0", "librt.so.1", "libssl.so.3", "libstdc++.so.6",
]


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
    if sys.platform == "linux":
        paths = [Path(LINUX_LOADER), *(Path(LINUX_DIRECTORY, name) for name in LINUX_LIBRARIES)]
        profile["system"] = {str(p): digest(p) for p in sorted(p.resolve(strict=True) for p in paths)}
    json.dump(profile, sys.stdout, indent=1)


main()
