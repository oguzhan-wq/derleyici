"""Sarf Defteri: a small, local Tk and SQLite example for Tezgâh."""

import argparse
from contextlib import closing
import json
import os
from pathlib import Path
import sqlite3
import tempfile
import tkinter as tk
from tkinter import ttk


class Ledger:
    def __init__(self, file: Path):
        self.db = sqlite3.connect(file)
        try:
            with self.db:
                self.db.execute(
                    """
                    CREATE TABLE IF NOT EXISTS stock (
                        id INTEGER PRIMARY KEY,
                        item TEXT NOT NULL CHECK(length(item) BETWEEN 1 AND 64),
                        quantity INTEGER NOT NULL CHECK(quantity BETWEEN 1 AND 99999)
                    )
                    """
                )
        except BaseException:
            self.close()
            raise

    def close(self):
        self.db.close()

    def rows(self):
        return self.db.execute("SELECT id, item, quantity FROM stock ORDER BY id").fetchall()

    def add(self, item: str, quantity: str):
        item = item.strip()
        if not item or len(item) > 64 or not item.isprintable():
            raise ValueError("Malzeme adı 1–64 karakter olmalı.")
        quantity = quantity.strip()
        if not 1 <= len(quantity) <= 5 or not quantity.isdecimal() or int(quantity) < 1:
            raise ValueError("Adet için 1 ile 99.999 arasında bir sayı yazın.")
        with self.db:
            self.db.execute("INSERT INTO stock(item, quantity) VALUES (?, ?)", (item, int(quantity)))

    def remove(self, key: int):
        with self.db:
            self.db.execute("DELETE FROM stock WHERE id = ?", (key,))


class Desk:
    def __init__(self, root: tk.Tk, ledger: Ledger):
        self.ledger = ledger
        self.item = tk.StringVar(root)
        self.quantity = tk.StringVar(root, "1")
        self.status = tk.StringVar(root, "Bir malzeme ekleyin.")
        root.title("Sarf Defteri")
        root.geometry("640x440")
        root.minsize(520, 365)

        header = tk.Frame(root, background="#183630", padx=22, pady=16)
        header.pack(fill="x")
        tk.Label(
            header, text="Sarf Defteri", anchor="w", font=("TkDefaultFont", 19, "bold"),
            foreground="#ffffff", background="#183630",
        ).pack(fill="x")
        tk.Label(
            header, text="Atölye malzemelerini not alın.", anchor="w",
            foreground="#e4ede5", background="#183630",
        ).pack(fill="x", pady=(3, 0))

        body = ttk.Frame(root, padding=(20, 14, 20, 12))
        body.pack(fill="both", expand=True)
        body.columnconfigure(0, weight=1)
        body.rowconfigure(2, weight=1)
        ttk.Label(body, text="Malzeme").grid(row=0, column=0, sticky="w")
        ttk.Label(body, text="Adet").grid(row=0, column=1, sticky="w", padx=(10, 0))
        self.name_entry = ttk.Entry(body, textvariable=self.item)
        self.name_entry.grid(row=1, column=0, sticky="ew", pady=(3, 12))
        quantity_entry = ttk.Entry(body, textvariable=self.quantity, width=10)
        quantity_entry.grid(row=1, column=1, padx=10, pady=(3, 12), sticky="ew")
        self.add_button = ttk.Button(body, text="Kaydet", command=self.add)
        self.add_button.grid(row=1, column=2, sticky="ew", pady=(3, 12))
        for control in (self.name_entry, quantity_entry):
            control.bind("<Return>", lambda _event: self.add())

        self.table = ttk.Treeview(
            body, columns=("item", "quantity"), show="headings", selectmode="browse",
        )
        self.table.heading("item", text="Malzeme")
        self.table.heading("quantity", text="Adet")
        self.table.column("item", width=340, minwidth=180)
        self.table.column("quantity", width=90, minwidth=60, stretch=False, anchor="e")
        self.table.grid(row=2, column=0, columnspan=3, sticky="nsew")
        scroll = ttk.Scrollbar(body, orient="vertical", command=self.table.yview)
        self.table.configure(yscrollcommand=scroll.set)
        scroll.grid(row=2, column=3, sticky="ns")
        self.table.bind("<Delete>", lambda _event: self.remove())
        self.delete_button = ttk.Button(body, text="Seçileni sil", command=self.remove)
        self.delete_button.grid(row=3, column=2, sticky="e", pady=(12, 0))
        ttk.Label(body, textvariable=self.status).grid(
            row=3, column=0, columnspan=2, sticky="w", pady=(12, 0),
        )
        self.refresh()
        self.name_entry.focus_set()

    def refresh(self):
        self.table.delete(*self.table.get_children())
        for key, item, quantity in self.ledger.rows():
            self.table.insert("", "end", iid=str(key), values=(item, quantity))

    def add(self):
        try:
            self.ledger.add(self.item.get(), self.quantity.get())
        except ValueError as error:
            self.status.set(str(error))
            return
        except sqlite3.Error:
            self.status.set("Kayıt yazılamadı. Veritabanını kontrol edin.")
            return
        self.refresh()
        self.item.set("")
        self.quantity.set("1")
        self.status.set("Malzeme kaydedildi.")
        self.name_entry.focus_set()

    def remove(self):
        chosen = self.table.selection()
        if not chosen:
            self.status.set("Önce listeden bir malzeme seçin.")
            return
        try:
            self.ledger.remove(int(chosen[0]))
        except sqlite3.Error:
            self.status.set("Kayıt silinemedi. Veritabanını kontrol edin.")
            return
        self.refresh()
        self.status.set("Malzeme silindi.")


def need(condition: bool, message: str):
    if not condition:
        raise RuntimeError(message)


def smoke(report: Path):
    """Use real widgets and a new file DB; unrelated local data is never opened."""
    with tempfile.TemporaryDirectory(prefix="SarfDefteri-Smoke-") as tmp:
        db = Path(tmp) / "sarf.sqlite3"
        root = tk.Tk()
        ledger = Ledger(db)
        desk = Desk(root, ledger)
        outcome = []

        def exercise():
            try:
                root.update_idletasks()
                need(bool(root.winfo_ismapped() and desk.table.winfo_ismapped()), "Pencere görünmedi.")
                need(root.title() == "Sarf Defteri", "Tk pencere başlığı hatalı.")
                desk.item.set("Alyan anahtar")
                desk.quantity.set("4")
                desk.add_button.invoke()
                need(desk.status.get() == "Malzeme kaydedildi.", "Kaydet düğmesi çalışmadı.")
                desk.item.set("Ölçü şeridi")
                desk.quantity.set("2")
                desk.add_button.invoke()
                desk.item.set("Hatalı kayıt")
                desk.quantity.set("0")
                desk.add_button.invoke()
                need("1 ile 99.999" in desk.status.get(), "Geçersiz adet kabul edildi.")
                keys = desk.table.get_children()
                need(len(keys) == 2, "Tk tablosunda iki kayıt olmalı.")
                desk.table.selection_set(keys[0])
                desk.delete_button.invoke()
                need(desk.status.get() == "Malzeme silindi.", "Sil düğmesi çalışmadı.")
                shown = [
                    [desk.table.set(key, "item"), int(desk.table.set(key, "quantity"))]
                    for key in desk.table.get_children()
                ]
                need(shown == [["Ölçü şeridi", 2]], "Tk tablosu beklenen satırı göstermiyor.")
                outcome.append(shown)
            except Exception as error:
                outcome.append(error)
            finally:
                root.destroy()

        try:
            root.after(120, exercise)
            root.mainloop()
        finally:
            ledger.close()
        need(len(outcome) == 1, "Tk olayı çalışmadan pencere kapandı.")
        if isinstance(outcome[0], Exception):
            raise outcome[0]
        with closing(sqlite3.connect(db)) as check:
            persisted = [list(x) for x in check.execute("SELECT item, quantity FROM stock ORDER BY id")]
            need(persisted == outcome[0], "SQLite yeniden açıldığında satırlar farklı.")
            need(check.execute("PRAGMA integrity_check").fetchone() == ("ok",), "SQLite bozuk.")
        with report.open("x", encoding="utf-8") as file:
            json.dump(
                {"pencere": "Sarf Defteri", "dugmeler": ["kaydet", "sil"],
                 "gecersiz_adet_reddedildi": True, "tablo": outcome[0],
                 "sqlite_tekrar_acildi": persisted, "sqlite_butunluk": "ok"},
                file, ensure_ascii=False, sort_keys=True,
            )
            file.write("\n")


def main():
    parser = argparse.ArgumentParser(description="Sarf Defteri")
    parser.add_argument("--smoke", type=Path, metavar="YENİ_RAPOR.json")
    args = parser.parse_args()
    if args.smoke is not None:
        smoke(args.smoke)
        return
    if os.name == "nt":
        base = Path(os.environ.get("LOCALAPPDATA", Path.home() / "AppData" / "Local"))
    else:
        base = Path(os.environ.get("XDG_DATA_HOME", Path.home() / ".local" / "share"))
    folder = base / "SarfDefteri"
    folder.mkdir(parents=True, exist_ok=True)
    root = tk.Tk()
    ledger = Ledger(folder / "sarf.sqlite3")
    try:
        Desk(root, ledger)
        root.mainloop()
    finally:
        ledger.close()


if __name__ == "__main__":
    main()
