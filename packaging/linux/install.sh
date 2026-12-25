#!/usr/bin/env bash
# Installs Zalỏ for the current user (no root): binary, icons and app launcher entry.
#   packaging/linux/install.sh [path/to/zalom3ui-windows]     install
#   packaging/linux/install.sh --uninstall                    remove (keeps your data)
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo="$(cd "$here/../.." && pwd)"
bin_dir="${XDG_BIN_HOME:-$HOME/.local/bin}"
data_dir="${XDG_DATA_HOME:-$HOME/.local/share}"
apps_dir="$data_dir/applications"
icons_dir="$data_dir/icons/hicolor"

if [[ "${1:-}" == "--uninstall" ]]; then
    "$bin_dir/zalom3ui" --quit-daemon 2>/dev/null || true
    rm -f "$bin_dir/zalom3ui" "$apps_dir/zalom3ui.desktop" \
        "$icons_dir/32x32/apps/zalom3ui.png" "$icons_dir/128x128/apps/zalom3ui.png" \
        "$icons_dir/256x256/apps/zalom3ui.png" "${XDG_CONFIG_HOME:-$HOME/.config}/autostart/zalom3ui.desktop"
    echo "Uninstalled. Your data is still in $data_dir/Zalom3UI (delete it to sign out completely)."
    exit 0
fi

src="${1:-}"
if [[ -z "$src" ]]; then
    for c in "$here/zalom3ui-windows" "$repo/target/release-linux/zalom3ui-windows" "$repo/target/release/zalom3ui-windows"; do
        [[ -x "$c" ]] && { src="$c"; break; }
    done
fi
[[ -n "$src" && -x "$src" ]] || { echo "Binary not found; build it with: cargo build --profile release-linux --bin zalom3ui-windows" >&2; exit 1; }

icons_src="$here/icons"; [[ -d "$icons_src" ]] || icons_src="$repo/icons"

# Stop a running daemon so the binary can be replaced.
[[ -x "$bin_dir/zalom3ui" ]] && "$bin_dir/zalom3ui" --quit-daemon 2>/dev/null || true

install -Dm755 "$src" "$bin_dir/zalom3ui"
command -v strip >/dev/null && strip --strip-all "$bin_dir/zalom3ui" || true
install -Dm644 "$icons_src/32x32.png" "$icons_dir/32x32/apps/zalom3ui.png"
install -Dm644 "$icons_src/128x128.png" "$icons_dir/128x128/apps/zalom3ui.png"
install -Dm644 "$icons_src/128x128@2x.png" "$icons_dir/256x256/apps/zalom3ui.png"
install -Dm644 "$here/zalom3ui.desktop" "$apps_dir/zalom3ui.desktop"
# Names the program by its path, quoted the way desktop entries want it: a character is escaped with
# a backslash, and every backslash in the file with another one.
program="$bin_dir/zalom3ui" awk '
    /^Exec=zalom3ui/ {
        path = ENVIRON["program"]
        for (i = 1; i <= length(path); i++) {
            c = substr(path, i, 1)
            if (c == "\\") c = "\\\\\\\\"
            else if (c == "\"" || c == "`" || c == "$") c = "\\\\" c
            else if (c == "%") c = "%%"
            quoted = quoted c
        }
        $0 = "Exec=\"" quoted "\"" substr($0, length("Exec=zalom3ui") + 1)
    }
    { print }
' "$here/zalom3ui.desktop" > "$apps_dir/zalom3ui.desktop"

command -v update-desktop-database >/dev/null && update-desktop-database -q "$apps_dir" || true
command -v gtk-update-icon-cache >/dev/null && gtk-update-icon-cache -q -t "$icons_dir" || true

echo "Installed $bin_dir/zalom3ui and the Zalỏ app launcher."
if command -v busctl >/dev/null && ! busctl --user list 2>/dev/null | grep -q org.kde.StatusNotifierWatcher; then
    echo "Note: no system tray host is running, so the tray icon won't show."
    if [[ "${XDG_CURRENT_DESKTOP:-}" == *GNOME* ]]; then
        echo "      On GNOME, install/enable the AppIndicator extension (gnome-shell-extension-appindicator)."
    fi
fi
