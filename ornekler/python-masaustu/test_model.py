"""Headless SQLite and validation tests; GUI proof lives in verify_package.py."""

from contextlib import closing
from pathlib import Path
import sqlite3
from tempfile import TemporaryDirectory
import unittest

from main import Ledger


class LedgerTest(unittest.TestCase):
    def test_persist_edit_and_preserve_punctuation(self):
        with TemporaryDirectory() as tmp:
            path = Path(tmp) / "Sarf.sqlite3"
            with closing(Ledger(path)) as ledger:
                ledger.add("Eğe, düz", "3")
                ledger.add("  Metre (2') ", "15")
                key = ledger.rows()[0][0]
                ledger.remove(key)
            with closing(Ledger(path)) as reopened:
                self.assertEqual([(row[1], row[2]) for row in reopened.rows()], [("Metre (2')", 15)])
                self.assertEqual(reopened.db.execute("PRAGMA integrity_check").fetchone(), ("ok",))

    def test_invalid_input_leaves_database_empty(self):
        with closing(Ledger(Path(":memory:"))) as ledger:
            for name, quantity in (
                ("", "3"), ("S" * 65, "3"), ("Kalem\nUcu", "3"), ("Kalem", ""),
                ("Kalem", "-1"), ("Kalem", "0"), ("Kalem", "100000"), ("Kalem", "2.5"),
                ("Kalem", "1" * 10000),
            ):
                with self.subTest(name=name, quantity=quantity[:10]), self.assertRaises(ValueError):
                    ledger.add(name, quantity)
            self.assertEqual(ledger.rows(), [])

    def test_constraints_apply_even_without_the_widget(self):
        with closing(Ledger(Path(":memory:"))) as ledger:
            with self.assertRaises(sqlite3.IntegrityError), ledger.db:
                ledger.db.execute("INSERT INTO stock(item, quantity) VALUES ('Kağıt', 0)")
            self.assertEqual(ledger.rows(), [])


if __name__ == "__main__":
    unittest.main()
