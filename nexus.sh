#!/usr/bin/env bash
set -eo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$SCRIPT_DIR"

# --- 1. Target & Profile Configuration ---
BUILD_PROFILE="debug"
BUILD_PID=""
DAEMON_PID=""
_CLEANUP_DONE=0
CARGO_TOOLCHAIN="+nightly"
RELEASE_FLAG=""
TARGET_DIR="./target/debug"
FORCE=0
VITALS_URL="http://127.0.0.1:3000/api/vitals"

for arg in "$@"; do
    case "$arg" in
        --release|-r)
            BUILD_PROFILE="release"
            CARGO_TOOLCHAIN="+stable"
            RELEASE_FLAG="--release"
            TARGET_DIR="./target/release"
            ;;
        --force|-f)
            FORCE=1
            ;;
    esac
done

echo "=================================================="
echo ">> Booting AthenaFusionX Distributed Architecture"
echo ">> Toolchain: ${CARGO_TOOLCHAIN} | Profile: ${BUILD_PROFILE^^}"
echo "=================================================="

# --- 2. Environment & Linker Settings ---
if [ -f .env ]; then
    set -a
    source .env
    set +a
fi

export OPENSSL_NO_VENDOR=1
export CARGO_UNSTABLE_CARGO_LINTS=true

# Defensive: clear any RUSTFLAGS inherited from the calling shell.
unset RUSTFLAGS

# --- 3. Exclusive Launcher Ownership ---
# Prevent concurrent launcher invocations.
# The lock file is intentionally persistent; never delete it.
mkdir -p target
LOCK_FILE="target/.nexus-launcher.lock"
exec 9>"$LOCK_FILE"

if ! flock -n 9; then
    echo "[FATAL] Another AthenaFusionX launcher owns the launcher lock."
    exit 1
fi

# --- 3b. Stale Daemon Guard (runs BEFORE the compile) ---
# Anchored on the path tail so it never matches `cargo build --bin
# nexus-ide-backend` or an editor/tail process that merely mentions the name.
stale_daemon_pids() { pgrep -f '/nexus-ide-backend$' 2>/dev/null || true; }
stale_daemon_present() {
    curl -s -o /dev/null --max-time 1 "$VITALS_URL" && return 0
    [ -n "$(stale_daemon_pids)" ]
}

if stale_daemon_present; then
    if [ "$FORCE" -eq 1 ]; then
        echo -e "\x1b[33m>> [GUARD] --force: stopping stale daemon...\x1b[0m"
        pids="$(stale_daemon_pids)"
        [ -n "$pids" ] && kill -TERM $pids 2>/dev/null || true
        for _ in $(seq 1 10); do
            stale_daemon_present || break
            sleep 0.5
        done
        if stale_daemon_present; then
            pids="$(stale_daemon_pids)"
            [ -n "$pids" ] && kill -KILL $pids 2>/dev/null || true
            sleep 0.5
        fi
    fi
    if stale_daemon_present; then
        echo -e "\x1b[31m>> [FATAL] Stale daemon on port 3000 (or a leftover nexus-ide-backend process). Re-run with --force.\x1b[0m"
        exit 1
    fi
fi

# --- 4. Cleanup & Smooth Spinner ---
cleanup() {
    [ "${_CLEANUP_DONE:-}" = "1" ] && return
    _CLEANUP_DONE=1
    tput cnorm 2>/dev/null || true

    if [ -n "${BUILD_PID:-}" ] && kill -0 "$BUILD_PID" 2>/dev/null; then
        kill -TERM "$BUILD_PID" 2>/dev/null || true
    fi

    if [ -n "${DAEMON_PID:-}" ]; then
        echo -e "\n\x1b[31m>> Shutting down Background Daemon (PID: $DAEMON_PID)...\x1b[0m"
        pkill -f '/nexus-cli$' 2>/dev/null || true
        if kill -0 "$DAEMON_PID" 2>/dev/null; then
            kill -TERM "$DAEMON_PID" 2>/dev/null || true
            # Bounded graceful wait (~5s), then SIGKILL so a daemon that ignores
            # TERM can't hang the launcher or survive as the next run's "stale" one.
            for _ in $(seq 1 20); do
                kill -0 "$DAEMON_PID" 2>/dev/null || break
                sleep 0.25
            done
            kill -0 "$DAEMON_PID" 2>/dev/null && kill -KILL "$DAEMON_PID" 2>/dev/null || true
            wait "$DAEMON_PID" 2>/dev/null || true
        fi
    fi
}
# Register traps before compile so Ctrl-C during build restores the cursor and
# stops BUILD_PID cleanly. Signals exit explicitly so EXIT runs cleanup once.
trap cleanup EXIT
trap 'exit 130' SIGINT
trap 'exit 143' SIGTERM
trap 'exit 129' SIGHUP

spinner() {
    local pid=$1
    local msg="$2"
    local spin_chars=('⠋' '⠙' '⠹' '⠸' '⠼' '⠴' '⠦' '⠧' '⠇' '⠏')
    local i=0

    tput civis 2>/dev/null || true

    while kill -0 "$pid" 2>/dev/null; do
        printf "\r\x1b[36m[%s]\x1b[0m %s... " "${spin_chars[$i]}" "$msg"
        i=$(( (i + 1) % ${#spin_chars[@]} ))
        sleep 0.08
    done

    tput cnorm 2>/dev/null || true
    printf "\r\x1b[K"
}

# --- 5. Quiet Compilation with Live Animation ---
echo -e "\x1b[36m[1/3] Compiling binaries (${BUILD_PROFILE})...\x1b[0m"

cargo ${CARGO_TOOLCHAIN} build ${RELEASE_FLAG} --bin nexus-ide-backend --bin nexus-cli > /tmp/nexus_build.log 2>&1 9>&- &
BUILD_PID=$!

spinner $BUILD_PID "Verifying & building backend and CLI"

BUILD_STATUS=0
wait $BUILD_PID || BUILD_STATUS=$?
BUILD_PID=""
if [[ ${BUILD_STATUS:-0} -ne 0 ]]; then
    echo -e "\x1b[31m[✗] Build FAILED. Compiler error log:\x1b[0m"
    cat /tmp/nexus_build.log
    exit 1
fi

echo -e "\x1b[32m[✓] Binaries compiled successfully (${BUILD_PROFILE}).\x1b[0m"

if [[ ! -f "${TARGET_DIR}/nexus-ide-backend" || ! -f "${TARGET_DIR}/nexus-cli" ]]; then
    echo -e "\x1b[31m>> [FATAL] Expected binaries not found in ${TARGET_DIR}.\x1b[0m"
    exit 1
fi

# --- 6. Start Background Daemon ---
echo -e "\x1b[36m[2/3] Initializing Background Daemon (Port 3000)...\x1b[0m"
ls -lh --time-style=full-iso "${TARGET_DIR}/nexus-ide-backend" "${TARGET_DIR}/nexus-cli"
sha256sum "${TARGET_DIR}/nexus-ide-backend" "${TARGET_DIR}/nexus-cli"
if [ -f daemon.log ]; then mv daemon.log "daemon.$(date +%s).log"; fi
ls -1t daemon.[0-9]*.log 2>/dev/null | tail -n +6 | xargs -r rm -f || true
stdbuf -oL -eL "${TARGET_DIR}/nexus-ide-backend" 9>&- > daemon.log 2>&1 &
DAEMON_PID=$!

# --- 7. Daemon Health Check Animation ---
printf "\x1b[33m[~] Connecting to Daemon vitals\x1b[0m"
READY=0
for i in $(seq 1 300); do
    if ! kill -0 "$DAEMON_PID" 2>/dev/null; then
        echo -e "\n\x1b[31m>> [FATAL] Daemon (PID $DAEMON_PID) exited before becoming ready. daemon.log:\x1b[0m"
        tail -n 30 daemon.log
        exit 1
    fi
    if curl -s -o /dev/null --max-time 1 "$VITALS_URL"; then
        printf "\r\x1b[K\x1b[32m[✓] Daemon online and verified ready after ${i}s.\x1b[0m\n"
        READY=1
        break
    fi
    printf "."
    sleep 1
done

if [ "$READY" -eq 0 ]; then
    echo -e "\n\x1b[31m>> [FATAL] Daemon did not respond within 300s. Checking daemon.log:\x1b[0m"
    tail -n 25 daemon.log
    exit 1
fi

# --- 8. Launch Interactive CLI Client ---
echo -e "\x1b[36m[3/3] Launching Interactive CLI Client...\x1b[0m"
if [ -f mission.log ] && [ "$(wc -c < mission.log)" -gt 10485760 ]; then
    mv -f mission.log mission.prev.log
fi
"${TARGET_DIR}/nexus-cli" 9>&- | tee -a mission.log
