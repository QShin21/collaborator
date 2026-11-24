"""Local ChatGPT panel and the separate window for entering model credentials."""
from pathlib import Path
import sys

from banxing.companion_panel import run


if __name__ == "__main__":
    run(Path(__file__).resolve(), sys.argv[1:])
