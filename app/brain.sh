set -eu
if [ "$1" = "~" ]; then cd "$HOME/.skyagent"; else cd "$1"; fi
shift
case "$1" in
brain)
    shift
    : "${FREEFALL_OWNER_TOKEN:?}"
    if [ -z "${FREEFALL_CODEX_BIN:-}" ]; then
        FREEFALL_CODEX_BIN=$(command -v codex || true)
        if [ -z "$FREEFALL_CODEX_BIN" ]; then
            for candidate in ~/.vscode-server/extensions/openai.chatgpt-*/bin/linux-x86_64/codex; do
                if [ -x "$candidate" ]; then FREEFALL_CODEX_BIN=$candidate; fi
            done
        fi
    fi
    [ -n "$FREEFALL_CODEX_BIN" ] || unset FREEFALL_CODEX_BIN
    [ -z "${FREEFALL_CODEX_BIN:-}" ] || export FREEFALL_CODEX_BIN
    # Test version: fast checks on, the safety look off. A file test.env next to
    # the logs can say otherwise (SKYAGENT_FAST_CHECK=0, SKYAGENT_SAFETY=1,
    # SKYAGENT_WRITE_FIRST=0: the planner may explain itself again).
    [ ! -f test.env ] || . ./test.env
    export SKYAGENT_FAST_CHECK="${SKYAGENT_FAST_CHECK:-1}" SKYAGENT_SAFETY="${SKYAGENT_SAFETY:-0}"
    export SKYAGENT_WRITE_FIRST="${SKYAGENT_WRITE_FIRST:-1}"
    export SKYAGENT_WARM=1 SKYAGENT_JUDGE=1 SKYAGENT_STREAM=1
    # The ChatGPT brain; "planner": "claude" in config.json picks the Claude one.
    export SKYAGENT_CLAUDE=claude-code:sonnet SKYAGENT_CLAUDE_STRONG=claude-code:opus
    export SKYAGENT_CHATGPT_TIER=priority
    # Planner models: set SKYAGENT_CHATGPT / SKYAGENT_STRONG to change them.
    export SKYAGENT_CHATGPT="${SKYAGENT_CHATGPT:-chatgpt:gpt-6.3-astra}"
    export SKYAGENT_STRONG="${SKYAGENT_STRONG:-chatgpt:gpt-6.3-astra}" SKYAGENT_LOGS="$PWD/logs"
    export SKYAGENT_LEARNER="${SKYAGENT_LEARNER:-chatgpt:gpt-6-luna}"
    export FREEFALL_MAX_SECONDS=600 FREEFALL_MAX_TURNS=40
    export TMPDIR="$PWD/brain-venv/tmp" PYTHONDONTWRITEBYTECODE=1
    export FREEFALL_DATA_DIR="$PWD/brain-venv/data" SKYAGENT_CONTROL_DIR="$PWD/brain-venv/control"
    mkdir -p "$TMPDIR"
    set -- brain-venv/bin/freefall serve --host 127.0.0.1 --port 8765 --provider "$SKYAGENT_CHATGPT" --pointer dexter:ws://127.0.0.1:8766/ws
    log=brain.log
    ;;
speech)
    : "${FREEFALL_OWNER_TOKEN:?}"
    export PYTHONDONTWRITEBYTECODE=1 FREEFALL_DATA_DIR="$PWD/brain-venv/data"
    set -- brain-venv/bin/python -m freefall.audio.live_relay
    log=speech.log
    ;;
dexter)
    shift
    log=dexter.log
    if [ "$#" -eq 0 ]; then
        set -- dexter/src/server/.venv/bin/dexter-server serve --host 127.0.0.1 --port 8766 --device cuda:0 --keep-running
    fi
    ;;
esac
setsid "$@" </dev/null >>"$log" 2>&1 &
pid=$!
cleanup() {
    kill -TERM -- "-$pid" 2>/dev/null || true
    for _ in {1..20}; do
        kill -0 -- "-$pid" 2>/dev/null || break
        sleep .1
    done
    kill -KILL -- "-$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
}
trap cleanup EXIT
trap 'exit 0' TERM HUP INT
while kill -0 "$pid" 2>/dev/null; do
    if read -r -t 0.25 ignored; then break; else
        status=$?
        if [ "$status" -eq 1 ]; then break; fi
    fi
done
