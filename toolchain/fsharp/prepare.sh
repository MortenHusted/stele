#!/bin/sh
# Compiles the helper with the compiler inside an installed SDK. No MSBuild,
# no restore, no network.
# Usage: prepare.sh DOTNET_ROOT SDK_VERSION RUNTIME_VERSION OUT_DIR
set -eu
unset CDPATH
root=$(cd "$1" && pwd) sdk=$2 runtime=$3 out=$4
here=$(cd "$(dirname "$0")" && /bin/pwd -P)
case $here in
  *[,=\;]*) echo "prepare.sh: its path must not contain , ; or =" >&2; exit 1 ;;
esac
case $root in
  *=*) echo "prepare.sh: the .NET path must not contain =" >&2; exit 1 ;;
esac
fsharp=$root/sdk/$sdk/FSharp
framework=net${runtime%.*}
mkdir "$out"
out=$(cd "$out" && pwd)
cd "$here"
set --
for reference in "$root/packs/Microsoft.NETCore.App.Ref/$runtime/ref/$framework"/*.dll; do
  set -- "$@" "-r:$reference"
done
env -i HOME="$out" DOTNET_CLI_TELEMETRY_OPTOUT=1 \
  "$root/dotnet" "$fsharp/fsc.dll" --nologo --noframework --simpleresolution \
  --targetprofile:netcore --target:exe --deterministic+ --debug- --optimize+ \
  --pathmap:"$here=/_" --out:"$out/collect.dll" "$@" \
  -r:"$fsharp/FSharp.Core.dll" -r:"$fsharp/FSharp.Compiler.Service.dll" \
  Collect.fs
cp "$fsharp/FSharp.Core.dll" "$fsharp/FSharp.Compiler.Service.dll" "$out/"
printf '{"runtimeOptions":{"tfm":"%s","rollForward":"Disable","framework":{"name":"Microsoft.NETCore.App","version":"%s"}}}\n' \
  "$framework" "$runtime" > "$out/collect.runtimeconfig.json"
