#!/usr/bin/env bash
# Builds and installs (or updates) Seek on Linux, for your user only:
#   curl -fsSL https://raw.githubusercontent.com/Aayush-shrma/seek/main/install.sh | bash
# Asks for sudo only to install packages. Remove Seek again with: install.sh --uninstall
set -euo pipefail

main() {
  local bin=$HOME/.local/bin/seek data=${XDG_DATA_HOME:-$HOME/.local/share}
  local src=${XDG_CACHE_HOME:-$HOME/.cache}/seek-build
  local entry=$data/applications/seek.desktop icon=$data/icons/hicolor/256x256/apps/seek.png

  if [ "${1:-}" = --uninstall ]; then
    pkill -x seek || true
    rm -f "$bin" "$entry" "$icon" "${XDG_CONFIG_HOME:-$HOME/.config}/autostart/Seek.desktop"
    echo "Seek is removed. Your settings and index are still in $data/dev.seek.launcher and ${XDG_CONFIG_HOME:-$HOME/.config}/dev.seek.launcher, and the source in $src."
    return
  fi

  if command -v apt-get >/dev/null; then
    say "Installing the packages Seek needs"
    local sudo=sudo
    [ "$(id -u)" = 0 ] && sudo=
    $sudo apt-get update -qq
    $sudo apt-get install -y git curl build-essential pkg-config libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev tesseract-ocr
  elif ! pkg-config --exists webkit2gtk-4.1; then
    echo "This script only installs packages on Ubuntu and Debian. Install these with your package manager, then run it again: git, a C compiler, pkg-config, tesseract, and the development packages of WebKitGTK 4.1, appindicator (GTK 3) and librsvg" >&2
    exit 1
  fi

  export PATH=$HOME/.cargo/bin:$PATH
  if ! command -v cargo >/dev/null; then
    say "Installing Rust (rustup.rs)"
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
  fi

  say "Getting Seek"
  if [ -d "$src/.git" ]; then
    git -C "$src" fetch -q --depth 1 origin main
    git -C "$src" reset -q --hard FETCH_HEAD
  else
    git clone -q --depth 1 https://github.com/Aayush-shrma/seek "$src"
  fi

  say "Building Seek (a few minutes the first time)"
  cargo build --release --locked --manifest-path "$src/Cargo.toml" --target-dir "$src/target"

  pkill -x seek || true
  install -Dm755 "$src/target/release/seek" "$bin"
  install -Dm644 "$src/icons/icon.png" "$icon"
  mkdir -p "$(dirname "$entry")"
  printf '%s\n' '[Desktop Entry]' Type=Application Name=Seek 'Comment=Search apps, files, and text in images and PDFs' "Exec=\"$bin\"" Icon=seek 'Categories=Utility;' > "$entry"

  say "Seek is installed"
  echo "Open it from your app menu. If Alt+Space doesn't open the bar, add a shortcut for this command in your keyboard settings:"
  echo "  $bin --toggle"
}

say() { printf '\n\033[1;36m%s\033[0m\n' "$1"; }

# last line, so a download that was cut off runs nothing
main "$@"
