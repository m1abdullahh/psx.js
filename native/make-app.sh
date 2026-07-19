#!/bin/bash
# Build a double-clickable macOS PSX.app around the release binary.
set -euo pipefail
cd "$(dirname "$0")"

cargo build --release

APP="target/PSX.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS"
cp target/release/psx "$APP/Contents/MacOS/psx"
cp macos/Info.plist "$APP/Contents/Info.plist"

echo "built $APP"
echo "double-click it, or:  open $APP"
