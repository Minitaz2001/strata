"""Install the Strata Check PyAddin into BIMCraft (https://github.com/IPedrax/BIMCraft).

    python integrations/bimcraft/install.py [--python PATH] [--pyaddins DIR]

Copies `Strata Check.py` into BIMCraft's PyAddins scripts folder with this checkout and a Python that has
ifcopenshell + shapely written in, and adds a "Strata Check" button on a "Strata" ribbon panel. BIMCraft's own
Python only runs the add-in; the check itself runs in `--python` (default: the interpreter running this installer).
"""
from __future__ import annotations

import argparse
import json
import os
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
STRATA = HERE.parents[1]


def default_pyaddins() -> Path:
    if os.environ.get("BIMCRAFT_PYADDINS"):
        return Path(os.environ["BIMCRAFT_PYADDINS"])
    if sys.platform == "win32":
        return Path(os.environ["APPDATA"]) / "BIMCraft" / "pyaddins"
    if sys.platform == "darwin":
        return Path.home() / "Library" / "Application Support" / "bimcraft" / "pyaddins"
    return Path(os.environ.get("XDG_CONFIG_HOME", Path.home() / ".config")) / "bimcraft" / "pyaddins"


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--python", default=sys.executable, help="interpreter with ifcopenshell and shapely")
    ap.add_argument("--pyaddins", type=Path, default=None, help="BIMCraft's PyAddins folder")
    a = ap.parse_args()
    try:
        import ifcopenshell  # noqa: F401
        import shapely  # noqa: F401
    except ImportError as e:
        if a.python == sys.executable:
            print(f"warning: {e}; pass --python with an interpreter that has ifcopenshell and shapely")
    folder = a.pyaddins or default_pyaddins()
    (folder / "scripts").mkdir(parents=True, exist_ok=True)
    code = (HERE / "Strata Check.py").read_text(encoding="utf-8")
    code = code.replace("@STRATA_HOME@", str(STRATA)).replace("@STRATA_PYTHON@", str(Path(a.python).resolve()))
    (folder / "scripts" / "Strata Check.py").write_text(code, encoding="utf-8")
    bfile = folder / "buttons.json"
    buttons = json.loads(bfile.read_text(encoding="utf-8")) if bfile.exists() else {}
    if not isinstance(buttons, dict):
        buttons = {}
    lst = buttons.setdefault("buttons", [])
    if not any(b.get("script") == "Strata Check" for b in lst):
        lst.append({"label": "Strata Check", "script": "Strata Check", "panel": "Strata",
                    "tip": "IBC 2021 egress check, certificates and issue gate with the Strata kernel", "inputs": {}})
    bfile.write_text(json.dumps(buttons, indent=1), encoding="utf-8")
    print(f"installed {folder / 'scripts' / 'Strata Check.py'} and a Strata > Strata Check button in {bfile}")
    if not (STRATA / "target" / "release").exists():
        print("note: build the kernel first: cargo build --release (in", STRATA, ")")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
