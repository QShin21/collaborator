"""Build a self-contained local marketplace from the current Banxing source."""
from __future__ import annotations

import argparse
import shutil
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]


def build(output):
    output = Path(output).resolve()
    if output.exists():
        raise FileExistsError(output)
    output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=output.parent, prefix="banxing-plugin-") as run:
        marketplace = Path(run) / "marketplace"
        shutil.copytree(HERE / "marketplace", marketplace)
        plugin = marketplace / "plugins" / "banxing"
        shutil.copytree(ROOT / "banxing", plugin / "banxing",
                        ignore=shutil.ignore_patterns("__pycache__", "*.pyc"))
        shutil.copy2(ROOT / "run.py", plugin / "run.py")
        marketplace.rename(output)
    return output


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, default=ROOT / "dist" / "chatgpt-marketplace")
    args = parser.parse_args()
    print(build(args.output))
