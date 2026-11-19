"""Minimal, dependency-free reader of .xlsx worksheets (shared strings + inline values), enough for the
World Bank Pink Sheet. Returns each sheet as a list of rows of cell values (str | float | None)."""

from __future__ import annotations

import re
import zipfile
import xml.etree.ElementTree as ET
from pathlib import Path

NS = {"m": "http://schemas.openxmlformats.org/spreadsheetml/2006/main",
      "r": "http://schemas.openxmlformats.org/officeDocument/2006/relationships"}
_COL = re.compile(r"([A-Z]+)(\d+)")


def _col_index(ref: str) -> int:
    letters = _COL.match(ref).group(1)  # type: ignore[union-attr]
    n = 0
    for ch in letters:
        n = n * 26 + (ord(ch) - 64)
    return n - 1


def sheet_names(path: Path) -> dict[str, str]:
    """Sheet name -> worksheet part path inside the zip."""
    with zipfile.ZipFile(path) as z:
        wb = ET.fromstring(z.read("xl/workbook.xml"))
        rels = ET.fromstring(z.read("xl/_rels/workbook.xml.rels"))
    target = {r.get("Id"): r.get("Target") for r in rels}
    out = {}
    for s in wb.find("m:sheets", NS):  # type: ignore[union-attr]
        rid = s.get(f"{{{NS['r']}}}id")
        t = target[rid].lstrip("/")
        out[s.get("name")] = t if t.startswith("xl/") else f"xl/{t}"
    return out


def read_sheet(path: Path, name: str) -> list[list[str | float | None]]:
    parts = sheet_names(path)
    with zipfile.ZipFile(path) as z:
        shared: list[str] = []
        if "xl/sharedStrings.xml" in z.namelist():
            for si in ET.fromstring(z.read("xl/sharedStrings.xml")).findall("m:si", NS):
                shared.append("".join(t.text or "" for t in si.iter(f"{{{NS['m']}}}t")))
        root = ET.fromstring(z.read(parts[name]))
    rows: list[list[str | float | None]] = []
    for row in root.iter(f"{{{NS['m']}}}row"):
        cells: dict[int, str | float | None] = {}
        for c in row.findall("m:c", NS):
            ref, typ = c.get("r"), c.get("t")
            v = c.find("m:v", NS)
            val: str | float | None
            if typ == "s" and v is not None:
                val = shared[int(v.text or 0)]
            elif typ == "inlineStr":
                val = "".join(t.text or "" for t in c.iter(f"{{{NS['m']}}}t"))
            elif v is not None and v.text is not None:
                try:
                    val = float(v.text)
                except ValueError:
                    val = v.text
            else:
                val = None
            cells[_col_index(ref)] = val  # type: ignore[arg-type]
        width = max(cells) + 1 if cells else 0
        rows.append([cells.get(i) for i in range(width)])
    return rows
