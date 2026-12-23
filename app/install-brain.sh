set -euo pipefail
venv="$1/brain-venv"
source="$2"
mkdir -p "$venv/tmp"
export TMPDIR="$venv/tmp" UV_CACHE_DIR="$venv/cache" PIP_CACHE_DIR="$venv/cache"
export PATH="$HOME/.local/bin:$PATH"
if [ ! -x "$venv/bin/python" ]; then
    if command -v uv >/dev/null; then
        uv venv --allow-existing --no-python-downloads --python '>=3.11' "$venv"
    else
        python3 -m venv "$venv"
    fi
fi
stage=$(mktemp -d)
trap 'rm -rf -- "$stage"' EXIT
tar -C "$source" --exclude=target --exclude=.venv --exclude=__pycache__ -cf - . | tar -C "$stage" -xf -
if "$venv/bin/python" -m pip --version >/dev/null 2>&1; then
    "$venv/bin/python" -m pip install --upgrade --force-reinstall "$stage"
else
    uv pip install --python "$venv/bin/python" --reinstall-package freefall "$stage"
fi
