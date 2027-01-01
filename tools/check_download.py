"""Windows CI checks the exact bytes in the download before offering it for release."""
import os
from pathlib import Path
import subprocess
import tempfile
import zipfile


def check(root):
    archive, = (root / "release").glob("FastNotes-*-win-x64.zip")
    with zipfile.ZipFile(archive) as bundle:
        program = bundle.read("FastNotes/FastNotes.exe")
    built = root / "target" / "release"
    if program != (built / "fastnotes.exe").read_bytes() or program == (built / "fastnotes-trial.exe").read_bytes():
        raise SystemExit("unexpected program in download")

    work = root / ".work"
    work.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(dir=work) as folder:
        exe = Path(folder) / "FastNotes.exe"
        exe.write_bytes(program)
        env = dict(os.environ, LOCALAPPDATA=folder)
        for option, value in [("--trial", "yes"), ("--png", "note.png"),
                              ("--measure", "times.txt"), ("--first-frame", "sample")]:
            run = subprocess.run([exe, option, value], cwd=folder, env=env, timeout=15)
            if run.returncode != 2 or list(Path(folder).iterdir()) != [exe]:
                raise SystemExit(f"download did not reject {option} cleanly")
    print("download refused all trial arguments")


if __name__ == "__main__":
    check(Path(__file__).resolve().parent.parent)
