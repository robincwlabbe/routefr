#!/usr/bin/env bash
# Creates the Python environment of the module and the examples in
# data/tools/py (with uv): numpy, maturin, and PyVRP for the routing
# examples. About 43 MB downloaded from PyPI.
set -euo pipefail
cd "$(dirname "$0")/.."

uv venv -q --python "${PYTHON:-python3}" data/tools/py
VIRTUAL_ENV=data/tools/py uv pip install -q -r scripts/requirements-py.txt
data/tools/py/bin/python -I -c "import numpy, pyvrp; print('numpy', numpy.__version__, '- pyvrp ok')"
