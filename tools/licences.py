"""Writes THIRD-PARTY-LICENSES.txt; with --check fails if the committed file is not what would be written.

Needs the crates fetched (`cargo fetch --locked`). Covers what ends up in FastNotes.exe:
  * normal dependencies for x86_64-pc-windows-msvc. Development and build dependencies are left out.
  * procedural macros: the code a macro writes is compiled into the program, so the macro crate
    itself is listed; what the macro only runs with while compiling (syn, quote, ...) is not.
  * the Rust standard library, from the notices that come with the toolchain.
"""
import html, json, re, subprocess, sys, tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OUTPUT = ROOT / "THIRD-PARTY-LICENSES.txt"
TARGET = "x86_64-pc-windows-msvc"
PROGRAM = "fastnotes-app"
# The first-party crates that are used out of one shared repository, whose licence file lies at its root.
SHARED = {"fast-log", "fast-look", "fast-ui"}
SHARED_SOURCE = "git+https://github.com/cct08311github/fast-common"
# Crates from crates.io inside the standard library of the Windows target: the ones that have
# a library file in that target's toolchain. A crate in neither list stops the run, so that a
# new toolchain is looked at again.
STD_LINKED = {"cfg-if", "hashbrown", "rustc-demangle"}
STD_ELSEWHERE = {
    "cc", "dlmalloc", "foldhash", "fortanix-sgx-abi", "getopts", "gimli", "hermit-abi", "libc", "moto-rt", "r-efi",
    "r-efi-alloc", "rand", "rand_core", "rand_xorshift", "rustc-literal-escaper", "shlex", "unwinding", "vex-sdk",
    "wasip1", "wasip2", "wasip3", "wit-bindgen",
}
# Licence files of a crate, by licence.
FILES = {
    "MIT": ["license-mit", "license-mit.txt", "license-mit.md"],
    # license_a2 is how blake3 names it; its README says so.
    "Apache-2.0": ["license-apache", "license-apache-2.0", "license-apache.txt", "license-apache.md", "license_a2"],
    "BSD-3-Clause": ["license-bsd", "license-bsd-3-clause"],
    "Unicode-3.0": ["license-unicode", "unicode-license"],
    "Unlicense": ["unlicense"],
}
# Accepted when a crate has one licence only.
SINGLE = ["license", "license.txt", "license.md"]


class Problem(Exception):
    pass


def clean(text):
    """One form for the same text, whatever its line ends."""
    lines = [line.rstrip() for line in text.replace("\r\n", "\n").replace("\r", "\n").lstrip("\ufeff").split("\n")]
    return "\n".join(lines).strip("\n")


def choose(expression, allowed):
    """The licences to comply with, taking the earliest allowed one of each choice; None if there is none."""
    tokens = re.findall(r"\(|\)|/|[^\s()/]+", expression)

    def either():
        options = [both()]
        while tokens and tokens[0] in ("OR", "/"):
            tokens.pop(0)
            options.append(both())
        usable = [o for o in options if o is not None]
        return min(usable, key=lambda o: sorted(map(allowed.index, o), reverse=True)) if usable else None

    def both():
        parts = [one()]
        while tokens and tokens[0] == "AND":
            tokens.pop(0)
            parts.append(one())
        return None if None in parts else list(dict.fromkeys(x for p in parts for x in p))

    def malformed():
        raise Problem(f"invalid licence expression: {expression!r}")

    def identifier():
        if not tokens or tokens[0] in ("(", ")", "/", "OR", "AND", "WITH"):
            malformed()
        return tokens.pop(0)

    def one():
        if tokens and tokens[0] == "(":
            tokens.pop(0)
            inner = either()
            if not tokens or tokens.pop(0) != ")":
                malformed()
            return inner
        t = identifier()
        if tokens and tokens[0] == "WITH":
            tokens.pop(0)
            identifier()
            return None
        return [t] if t in allowed else None

    result = either()
    if tokens:
        malformed()
    return result


def notices(name, expression, files, allowed):
    """(adopted licences, texts) of one crate. `files` maps file names to their text."""
    if not expression:
        raise Problem(f"{name}: no licence expression")
    adopted = choose(expression, allowed)
    if adopted is None:
        raise Problem(f"{name}: licence '{expression}' is not allowed by deny.toml")
    low = {f.lower(): t for f, t in files.items()}
    texts = []
    for licence in adopted:
        names = FILES.get(licence, [])
        if re.fullmatch(r"[\w.-]+", expression):
            names = names + SINGLE
        found = next((low[n] for n in names if n in low), None)
        if not found or not clean(found):
            raise Problem(f"{name}: no licence file for {licence}")
        texts.append(clean(found))
    texts += [clean(low[n]) for n in sorted(low) if n.split(".")[0] in ("copyright", "notice")]
    return adopted, texts


def render(sections):
    """`sections` is [(title, [(name, description, texts)])]; equal texts are written once."""
    numbers, users, listing = {}, [], []
    for title, entries in sections:
        listing += ["", f"## {title}", ""]
        for name, description, texts in sorted(entries, key=lambda e: e[0]):
            used = []
            for text in texts:
                if text not in numbers:
                    numbers[text] = len(numbers) + 1
                    users.append([])
                n = numbers[text]
                if name not in users[n - 1]:
                    users[n - 1].append(name)
                if n not in used:
                    used.append(n)
            refs = "".join(f"[{n}]" for n in used)
            listing.append(f"- {name}：{description}　全文 {refs}")
    out = [
        "FastNotes 第三方授權",
        "",
        "本檔由 tools/licences.py 產生，請勿手動修改。",
        "列出內含於 FastNotes.exe 的第三方元件。可選擇授權的元件，只附採用的那一份。",
        "FastNotes 本身採用 MIT 授權，見隨附的 LICENSE.txt。",
    ] + listing + ["", "## 授權全文"]
    for text, n in numbers.items():
        out += ["", "=" * 78, f"[{n}] {'、'.join(users[n - 1])}", "=" * 78, "", text]
    return "\n".join(out) + "\n"


def run(*args):
    return subprocess.run(args, cwd=ROOT, check=True, capture_output=True, encoding="utf-8").stdout


def linked_packages(meta):
    packages = {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    start = [i for i in meta["workspace_members"] if packages[i]["name"] == PROGRAM]
    if len(start) != 1:
        raise Problem(f"expected one workspace package named {PROGRAM}")
    seen, todo = set(), list(start)
    while todo:
        i = todo.pop()
        if i in seen:
            continue
        seen.add(i)
        if any("proc-macro" in t["kind"] for t in packages[i]["targets"]):
            continue
        todo += [d["pkg"] for d in nodes[i]["deps"] if any(k["kind"] is None for k in d["dep_kinds"])]
    return [packages[i] for i in seen - set(meta["workspace_members"])]


def licence_dir(package, folder):
    """Only the pinned, first-party shared crates inherit their repository's licence."""
    name = package["name"]
    if name not in SHARED:
        return folder
    pinned = re.escape(SHARED_SOURCE) + r"\?rev=([0-9a-f]{40})#\1"
    if not re.fullmatch(pinned, package["source"] or "") or package["license"] != "MIT":
        raise Problem(f"{name}: expected the shared repository at a pinned revision, under MIT")
    root = next((up for up in list(folder.parents)[:2] if (up / "LICENSE").is_file()), None)
    if root is None:
        raise Problem(f"{name}: no LICENSE at the root of the shared repository")
    return root


def crates(allowed):
    meta = json.loads(run("cargo", "metadata", "--locked", "--offline", "--format-version", "1", "--filter-platform", TARGET))
    entries = []
    for p in linked_packages(meta):
        folder = Path(p["manifest_path"]).parent
        files = {
            f.name: f.read_text(encoding="utf-8")
            for f in licence_dir(p, folder).iterdir()
            if f.is_file() and f.name.lower().startswith(("licen", "copyright", "notice", "unlicen", "unicode"))
        }
        name = f"{p['name']} {p['version']}"
        adopted, texts = notices(name, p["license"], files, allowed)
        macro = "（程序巨集）" if any("proc-macro" in t["kind"] for t in p["targets"]) else ""
        entries.append((name, f"授權標示 {p['license']}，採用 {' 與 '.join(adopted)}{macro}", texts))
    return entries


def standard_library(allowed):
    docs = Path(run("rustc", "--print", "sysroot").strip()) / "share" / "doc" / "rust"
    try:
        page = (docs / "COPYRIGHT-library.html").read_text(encoding="utf-8")
        inside, outside = page.split('<h2 id="out-of-tree-dependencies">')
    except (OSError, ValueError) as e:
        raise Problem(f"standard library: the toolchain's notices cannot be read ({e})")
    # Apache-2.0 first: the toolchain's MIT text is a blank form without a copyright line.
    order = sorted(allowed, key=lambda x: x != "Apache-2.0")
    entries = []
    for block in inside.split("<b>File/Directory:</b>")[1:]:
        path = html.unescape(re.search(r"<code>(.*?)</code>", block, re.S).group(1))
        if "fuchsia" in path:  # not compiled for Windows
            continue
        expression = html.unescape(re.search(r"<b>License:</b>\s*(.*?)</p>", block, re.S).group(1))
        owners = [html.unescape(o) for o in re.findall(r"<b>Copyright:</b>\s*(.*?)</p>", block, re.S)]
        adopted = choose(expression, order)
        if adopted is None:
            raise Problem(f"standard library {path}: licence '{expression}' is not allowed by deny.toml")
        texts = [clean((docs / "licenses" / f"{x}.txt").read_text(encoding="utf-8")) for x in adopted]
        name = "Rust 標準函式庫" if path == "." else f"Rust 標準函式庫 {path}"
        description = f"授權標示 {expression}，採用 {' 與 '.join(adopted)}；Copyright {'; '.join(owners)}"
        entries.append((name, description, texts))
    missing = set(STD_LINKED)
    for block in outside.split("<h3>")[1:]:
        title = re.search(r"📦\s*(.*?)</h3>", block).group(1)
        crate, version = re.fullmatch(r"(.+?)-(\d+\.\d+\..*)", title).groups()
        if crate in STD_ELSEWHERE:
            continue
        if crate not in STD_LINKED:
            raise Problem(f"standard library: unknown crate {title}; add it to STD_LINKED or STD_ELSEWHERE")
        missing.discard(crate)
        expression = html.unescape(re.search(r"<b>License:</b>\s*(.*?)</p>", block).group(1))
        files = {f: html.unescape(t) for f, t in re.findall(r"<summary><code>(.*?)</code></summary>\s*<pre>(.*?)</pre>", block, re.S)}
        name = f"{crate} {version}（標準函式庫）"
        adopted, texts = notices(name, expression, files, allowed)
        entries.append((name, f"授權標示 {expression}，採用 {' 與 '.join(adopted)}", texts))
    if missing or not entries:
        raise Problem(f"standard library: expected notices are missing {sorted(missing)}")
    return entries


def generate():
    allowed = tomllib.loads((ROOT / "deny.toml").read_text(encoding="utf-8"))["licenses"]["allow"]
    sections = [("Rust 套件", crates(allowed)), ("Rust 標準函式庫", standard_library(allowed))]
    return render(sections).encode("utf-8")


def main(argv):
    try:
        text = generate()
    except Problem as e:
        sys.exit(f"licences: {e}")
    except subprocess.CalledProcessError as e:
        sys.exit(f"licences: {' '.join(e.cmd)} failed\n{e.stderr}")
    if "--check" in argv:
        if not OUTPUT.is_file() or OUTPUT.read_bytes() != text:
            sys.exit(f"licences: {OUTPUT.name} is out of date; run python3 tools/licences.py and commit it")
        print("ok     ", OUTPUT.name, len(text), "bytes")
    else:
        OUTPUT.write_bytes(text)
        print("wrote  ", OUTPUT.name, len(text), "bytes")


if __name__ == "__main__":
    main(sys.argv[1:])
