"""python3 -X utf8 -m unittest discover -s tools"""
import contextlib, hashlib, io, sys, tempfile, unittest, zipfile
from pathlib import Path
from unittest.mock import patch

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
import pack

# Scratch folders stay inside the project.
WORK = Path(__file__).resolve().parent.parent / ".work"
ZIP = "FastNotes-1.2.3-win-x64.zip"
NAMES = ["FastNotes/FastNotes.exe", "FastNotes/LICENSE.txt", "FastNotes/THIRD-PARTY-LICENSES.txt",
         "FastNotes/licenses/Unicode.txt"]


class Pack(unittest.TestCase):
    def setUp(self):
        WORK.mkdir(exist_ok=True)
        scratch = tempfile.TemporaryDirectory(dir=WORK)
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        (self.root / "tools").mkdir()
        (self.root / "licenses").mkdir()
        (self.root / "Cargo.toml").write_text('[workspace.package]\nversion = "1.2.3"\n', encoding="utf-8")
        for name in ["LICENSE", "THIRD-PARTY-LICENSES.txt", "licenses/Unicode.txt"]:
            (self.root / name).write_bytes(name.encode())
        self.program = self.root / "fastnotes-trial.exe"
        self.program.write_bytes(b"program")
        self.notes("## 尚未發佈\n\ntext\n")

    def notes(self, text):
        (self.root / "tools" / "release-notes.md").write_bytes(text.encode("utf-8"))

    def guide(self):
        (self.root / "tools" / "使用說明.txt").write_bytes(b"guide")

    def run_pack(self, to="release"):
        with patch.object(pack, "ROOT", self.root), contextlib.redirect_stdout(io.StringIO()):
            pack.main([str(self.program), str(self.root / to)])
        return self.root / to

    def refused(self, message):
        with self.assertRaisesRegex(SystemExit, message):
            self.run_pack()
        self.assertFalse((self.root / "release" / ZIP).exists())

    def test_the_download_holds_the_files_and_matches_its_hash(self):
        out = self.run_pack()
        self.assertEqual(sorted(p.name for p in out.iterdir()), [ZIP, ZIP + ".sha256", "release-notes.md", "version.txt"])
        data = (out / ZIP).read_bytes()
        with zipfile.ZipFile(out / ZIP) as archive:
            self.assertEqual(archive.namelist(), NAMES)
            self.assertEqual(archive.read("FastNotes/FastNotes.exe"), b"program")
            self.assertEqual({i.date_time for i in archive.infolist()}, {(2020, 1, 1, 0, 0, 0)})
        self.assertEqual((out / (ZIP + ".sha256")).read_bytes(), f"{hashlib.sha256(data).hexdigest()}  {ZIP}\n".encode())
        self.assertEqual((out / "version.txt").read_bytes(), b"1.2.3\n")
        self.assertEqual((out / "release-notes.md").read_bytes(), "## 尚未發佈\n\ntext\n".encode("utf-8"))
        self.assertEqual((self.run_pack("again") / ZIP).read_bytes(), data)

    def test_the_guide_goes_in_when_there_is_one(self):
        self.guide()
        with zipfile.ZipFile(self.run_pack() / ZIP) as archive:
            self.assertEqual(archive.read("FastNotes/使用說明.txt"), b"guide")

    def test_a_heading_with_the_version_with_or_without_a_title(self):
        self.guide()
        for number, text in enumerate(["## 1.2.3\n", "## 1.2.3\r\ntext\r\n", "## 1.2.3\u3000標題\n"]):
            with self.subTest(text=text):
                self.notes(text)
                self.assertTrue((self.run_pack(f"out{number}") / ZIP).is_file())

    def test_a_release_needs_the_guide(self):
        self.notes("## 1.2.3\n")
        self.refused("needs tools")

    def test_any_other_heading_is_refused(self):
        self.guide()
        for text in ["## 1.2.4\n", "## 1.2.30\n", "## 1.2.3 title\n", "\ufeff## 1.2.3\n", "## 尚未發佈 \n", "# 1.2.3\n", ""]:
            with self.subTest(text=text):
                self.notes(text)
                self.refused("release notes")

    def test_the_program_and_the_licences_must_be_there(self):
        self.program.unlink()
        self.refused("fastnotes-trial.exe")
        self.program.write_bytes(b"program")
        (self.root / "THIRD-PARTY-LICENSES.txt").unlink()
        self.refused("THIRD-PARTY-LICENSES.txt")

    def test_a_folder_among_the_licences_is_refused(self):
        (self.root / "licenses" / "extra").mkdir()
        self.refused("not a plain file")

    def test_a_used_output_folder_is_refused(self):
        out = self.root / "release"
        out.mkdir()
        (out / "old.zip").write_bytes(b"old")
        self.refused("output folder is in use")
        self.assertEqual([p.name for p in out.iterdir()], ["old.zip"])


if __name__ == "__main__":
    unittest.main()
