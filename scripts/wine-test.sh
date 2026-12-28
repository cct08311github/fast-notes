#!/bin/bash
# Runs the tests of the main window on Linux, under Wine, in seconds. It does not
# replace the check on Windows: Wine cannot draw tasks and links in a note (that part
# stays black) nor Chinese in the system's edit controls.
#
#   scripts/wine-test.sh [name of a test file] [options for the test program]
#
# Needs wine, xvfb, gcc-mingw-w64-x86-64, python3-fonttools, fonts-noto-cjk,
# fonts-liberation, fonts-dejavu, and `rustup target add x86_64-pc-windows-gnu`.
# Everything it makes is below .work/, the pictures of the screens in .work/pics.
set -euo pipefail
cd "$(dirname "$0")/.."
work=$PWD/.work target=x86_64-pc-windows-gnu
mkdir -p "$work/pics"
# Files have Chinese names.
export LC_ALL=C.UTF-8
export WINEPREFIX=$work/wine WINEDEBUG=-all WINEDLLOVERRIDES="mscoree,mshtml="
# The server of Wine crashes without it.
mkdir -p "${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"

if [ ! -e "$WINEPREFIX/drive_c/windows/Fonts/msjh.otf" ]; then
    wineboot -i
    python3 - "$WINEPREFIX/drive_c/windows/Fonts" <<'PY'
# The fonts the program asks for by name, from free ones.
import subprocess, sys
from fontTools.ttLib import TTCollection, TTFont

def path(name):
    out = subprocess.check_output(["fc-match", "-f", "%{file}\n%{index}", name], text=True)
    return out.split("\n")

for name, wanted, file in [
    ("Liberation Sans", "Segoe UI", "segoeui.ttf"),
    ("DejaVu Sans Mono", "Consolas", "consola.ttf"),
    ("Noto Sans CJK TC", "Microsoft JhengHei UI", "msjh.otf"),
]:
    source, index = path(name)
    is_ttc = source.endswith(".ttc")
    font = TTCollection(source).fonts[int(index)] if is_ttc else TTFont(source)
    for record in font["name"].names:
        if record.nameID in (1, 4, 16):
            record.string = wanted
    font.save(f"{sys.argv[1]}/{file}")
    key = r"HKLM\Software\Microsoft\Windows NT\CurrentVersion\Fonts"
    subprocess.check_call(["wine", "reg", "add", key, "/v", f"{wanted} (TrueType)", "/d", file, "/f"])
PY
fi

# Wine lacks a function that the windows crate calls when it makes an error, so the
# program gets another library in its place, under a name of the same length.
stub=zpi-ms-win-core-winrt-error-l1-1-0
if [ ! -e "$work/$stub.dll" ]; then
    echo '#include <windows.h>
__declspec(dllexport) BOOL RoOriginateErrorW(HRESULT e, UINT n, PCWSTR m) { return TRUE; }
__declspec(dllexport) BOOL RoOriginateError(HRESULT e, void *m) { return TRUE; }' >"$work/stub.c"
    x86_64-w64-mingw32-gcc -shared -o "$work/$stub.dll" "$work/stub.c"
fi

name=${1:-frame}
shift || true
exe=$(cargo test --locked -p fastnotes-app --test "$name" --target $target --no-run 2>&1 |
    tee /dev/stderr | grep -o 'target/[^)]*\.exe')
sed "s/api-${stub#zpi-}/$stub/g" "$exe" >"$work/run.exe"
rm -f "$work"/pics/*
FASTNOTES_PICTURES="Z:$work/pics" timeout 500 \
    xvfb-run -a -s "-screen 0 1400x1000x24" wine "$work/run.exe" --test-threads=1 "$@"
