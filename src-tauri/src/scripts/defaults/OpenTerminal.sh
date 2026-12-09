#!/usr/bin/env sh
set -eu

TARGET_DIR="${GITQUAY_PROJECT_PATH:-${GITQUAY_REPO_PATH:-$PWD}}"
echo "Opening terminal in \"$TARGET_DIR\"..."

OS_NAME="$(uname -s 2>/dev/null || echo unknown)"
if [ "$OS_NAME" = "Darwin" ]; then
    open -a Terminal "$TARGET_DIR"
    exit 0
fi

cd "$TARGET_DIR"

if [ -n "${TERMINAL:-}" ] && command -v "$TERMINAL" >/dev/null 2>&1; then
    nohup "$TERMINAL" >/dev/null 2>&1 &
    exit 0
fi

for term in x-terminal-emulator gnome-terminal konsole xfce4-terminal alacritty kitty xterm; do
    if command -v "$term" >/dev/null 2>&1; then
        case "$term" in
            konsole)
                nohup konsole --workdir "$TARGET_DIR" >/dev/null 2>&1 &
                ;;
            gnome-terminal|xfce4-terminal|alacritty)
                nohup "$term" --working-directory="$TARGET_DIR" >/dev/null 2>&1 &
                ;;
            kitty)
                nohup kitty --directory "$TARGET_DIR" >/dev/null 2>&1 &
                ;;
            *)
                nohup "$term" >/dev/null 2>&1 &
                ;;
        esac
        exit 0
    fi
done

echo "No supported terminal emulator found; set TERMINAL or install a terminal emulator." >&2
exit 1
