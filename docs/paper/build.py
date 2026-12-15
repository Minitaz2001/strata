"""Build the Strata technical report: python build.py  (needs the `typst` Python package)."""
import sys
from pathlib import Path

here = Path(__file__).resolve().parent
try:
    import typst
except ImportError:
    sys.exit("pip install typst")
out = here / "strata_report.pdf"
out.write_bytes(typst.compile(str(here / "strata_report.typ"), root=str(here)))
print(out, out.stat().st_size)
