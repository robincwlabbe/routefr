#!/usr/bin/env bash
# Builds the Python module, installs it in data/tools/py and runs its tests
# (on data/graphs/monaco-latest.graph and data/ban/alpes-maritimes.geocode
# when they exist). The environment comes from scripts/setup_py.sh.
set -euo pipefail
cd "$(dirname "$0")/.."

PY=data/tools/py/bin/python
if [[ ! -x $PY ]]; then
    echo "no $PY: run scripts/setup_py.sh first" >&2
    exit 1
fi
rm -f target/wheels/routefr-*.whl
(cd crates/routefr-py && ../../data/tools/py/bin/maturin build --release -q -i ../../$PY)
VIRTUAL_ENV=data/tools/py uv pip install -q --reinstall target/wheels/routefr-*.whl
$PY -I -m unittest discover -s crates/routefr-py/tests -v
