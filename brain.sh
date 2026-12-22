set -eu
export FREEFALL_CODEX_BIN=$(ls -1v ~/.vscode-server/extensions/openai.chatgpt-*/bin/linux-x86_64/codex | tail -1)
test -x "$FREEFALL_CODEX_BIN"
test -n "$FREEFALL_OWNER_TOKEN"
brain-venv/bin/freefall serve --host 127.0.0.1 --port 8765 --provider chatgpt:gpt-6-luna --pointer dexter:ws://127.0.0.1:8766/ws &
brain=$!
trap 'kill -TERM "$brain" 2>/dev/null || true; wait "$brain" || true' EXIT
read -r ignored || true
