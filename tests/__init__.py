"""Support dotted unittest names as well as discovery with tests as the start directory."""
from pathlib import Path
import sys

# Match the import path supplied by unittest discover -s tests and by direct scripts.
_directory = str(Path(__file__).resolve().parent)
if _directory not in sys.path:
    sys.path.insert(0, _directory)
