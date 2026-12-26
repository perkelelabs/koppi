"""Tests of koppi-sync with two computers in two directories: python3 -B sync/test.py"""
import importlib.machinery, importlib.util, os, pathlib, shutil, sqlite3, subprocess, sys, tempfile, unittest

PROGRAM = str(pathlib.Path(__file__).with_name("koppi-sync"))
# Holds a conversation open until its input ends.
OPEN = """
import sqlite3, sys
db = sqlite3.connect(sys.argv[1], isolation_level=None)
db.execute("pragma journal_mode = wal")
db.execute("update steps set status = 3 where idx = 99")
print("open", flush=True)
sys.stdin.read()
"""


def steps(first, end, word="x"):
    return [(n, n % 3, 3, f"{word}{n} " * 20) for n in range(first, end)]


class Computer:
    def __init__(self, top, name):
        self.home = f"{top}/{name}"
        os.makedirs(f"{self.home}/.gemini/antigravity-cli/conversations")
        os.makedirs(f"{self.home}/.local/state/koppi-sync")
        pathlib.Path(f"{self.home}/.local/state/koppi-sync/name").write_text(name)
        before, os.environ["HOME"] = os.environ.get("HOME", "/"), self.home
        loader = importlib.machinery.SourceFileLoader(f"sync_{name}", PROGRAM)
        self.program = importlib.util.module_from_spec(importlib.util.spec_from_loader(loader.name, loader))
        loader.exec_module(self.program)
        os.environ["HOME"] = before
        self.shared = self.program.SHARED
        self.path = f"{self.program.AGY}/conversations/one.db"

    def put(self, rows):
        with sqlite3.connect(self.path) as db:
            db.execute("create table if not exists steps (idx integer primary key, step_type, status, payload)")
            db.execute("delete from steps")
            db.executemany("insert into steps values (?, ?, ?, ?)", rows)
        db.close()

    def rows(self):
        db = sqlite3.connect(self.path)
        try:
            return db.execute("select * from steps order by idx").fetchall()
        finally:
            db.close()

    def versions(self):
        top = f"{self.program.VERSIONS}/agy"
        return sorted(os.listdir(top)) if os.path.exists(top) else []


class Agy(unittest.TestCase):
    def setUp(self):
        self.top = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, self.top)
        self.a, self.b = Computer(self.top, "a"), Computer(self.top, "b")

    def run_all(self):
        """What the services and osmosis do."""
        for one, other in ((self.a, self.b), (self.b, self.a), (self.a, self.b)):
            one.program.agy()
            os.makedirs(other.shared, exist_ok=True)
            for file in os.listdir(one.shared):
                if f"@{os.path.basename(one.home)}." in file:
                    shutil.copy2(f"{one.shared}/{file}", other.shared)

    def test_a_conversation_goes_on_on_the_other_computer_and_leaves_no_copies(self):
        for end in range(100, 160, 7):
            one = self.a if end % 2 else self.b
            one.put(steps(0, end))
            self.run_all()
            self.assertEqual(self.a.rows(), steps(0, end))
            self.assertEqual(self.b.rows(), steps(0, end))
        self.assertEqual(self.a.versions() + self.b.versions(), [])

    def test_agy_shortens_old_steps_of_a_conversation_that_goes_on(self):
        for end in range(100, 160, 7):
            rows = [(n, n % 3, 3, "short") for n in range(end - 60)] + steps(end - 60, end)
            self.a.put(rows)
            self.run_all()
            self.assertEqual(self.b.rows(), rows)
        self.assertEqual(self.b.versions(), [])

    def test_after_a_fork_the_shorter_one_is_kept(self):
        for fork in (50, 85):
            self.a.put(steps(0, 90))
            self.run_all()
            self.a.put(steps(0, fork) + steps(fork, 120, "a"))
            self.b.put(steps(0, fork) + steps(fork, 100, "b"))
            before = len(self.b.versions())
            self.run_all()
            self.assertEqual(self.b.rows(), self.a.rows())
            self.assertEqual(len(self.b.versions()), before + 1)
            db = sqlite3.connect(f"{self.b.program.VERSIONS}/agy/{self.b.versions()[-1]}")
            self.assertEqual(db.execute("select payload from steps where idx = 99").fetchone()[0], "b99 " * 20)
            db.close()
            for computer in (self.a, self.b):
                os.remove(computer.path)

    def test_the_end_of_the_last_step_arrives(self):
        self.a.put(steps(0, 100))
        self.run_all()
        self.a.put(steps(0, 99) + [(99, 0, 4, "done")])
        self.run_all()
        self.assertEqual(self.b.rows()[-1], (99, 0, 4, "done"))
        self.assertEqual(self.a.rows(), self.b.rows())

    def test_an_open_conversation_waits_and_leaves_no_copies(self):
        self.a.put(steps(0, 100))
        self.run_all()
        # Another process, as agy is: a process does not see its own locks.
        agy = subprocess.Popen([sys.executable, "-c", OPEN, self.b.path], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        self.addCleanup(agy.communicate)
        agy.stdout.readline()
        # Also when it opens just after the look.
        look, self.b.program.is_open = self.b.program.is_open, lambda path: False
        # A fork, so that a copy would have to stay.
        self.a.put(steps(0, 50) + steps(50, 120, "a"))
        for _ in range(3):
            self.run_all()
        self.assertEqual(self.b.versions(), [])
        self.assertEqual(len(self.b.rows()), 100)
        self.b.program.is_open = look
        self.assertTrue(look(self.b.path))
        self.run_all()
        self.assertEqual(self.b.versions(), [])
        agy.communicate()
        self.run_all()
        self.assertEqual(self.b.rows(), self.a.rows())
        self.assertEqual(len(self.b.versions()), 1)

    def test_nothing_is_written_when_nothing_changed(self):
        self.a.put(steps(0, 100))
        self.run_all()
        look = lambda: {p: p.stat().st_mtime_ns for p in pathlib.Path(self.top).rglob("*.db")}
        before = look()
        self.run_all()
        self.assertEqual(look(), before)


    def test_only_a_few_copies_of_one_conversation_stay(self):
        self.a.put(steps(0, 100))
        self.run_all()
        db = sqlite3.connect(self.a.path)
        for _ in range(25):
            self.a.program.keep(db, "one.db")
        db.close()
        self.assertEqual(len(self.a.versions()), self.a.program.KEPT)


if __name__ == "__main__":
    unittest.main(warnings="ignore")
