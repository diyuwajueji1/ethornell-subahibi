#!/usr/bin/env bash
set -euo pipefail

# Build a reusable, standalone macOS .app bundle where `ethornell` itself is
# CFBundleExecutable (no hardcoded-path C launcher). On first double-click,
# the app opens a native NSOpenPanel to select a game folder and remembers it
# via a macOS bookmark; dropping a game folder onto the .app / Dock icon also
# opens and remembers it.

BIN="./target/release/ethornell"
OUT="/Applications/Subahibi.app"
NAME="Subahibi"
IDENTIFIER="io.github.ethornell.subahibi"
VERSION="$(date +%Y%m%d).1"
SHORT_VERSION="1.0-metal"
ICON=""
BILINGUAL_TSV=""
BIND_GAME=""

usage() {
  cat <<'EOF'
Usage: tools/package_macos_app.sh [options]

Options:
  --bin <path>            Path to release ethornell binary (default: ./target/release/ethornell)
  --out <path>            Destination .app path (default: /Applications/Subahibi.app)
  --name <string>         CFBundleDisplayName / CFBundleName (default: Subahibi)
  --identifier <string>   CFBundleIdentifier & codesign identifier (default: io.github.ethornell.subahibi)
  --version <string>      CFBundleVersion (default: YYYYMMDD.1)
  --icon <path>           Optional .icns icon file (preserved from existing .app if omitted)
  --bilingual-tsv <path>  Optional subahibi_bilingual.tsv to bundle (preserved from existing .app if omitted)
  --bind-game <dir>       Optional game folder to pre-bind as the default bookmark after signing
  -h, --help              Show this help
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --bin) BIN="$2"; shift 2 ;;
    --out) OUT="$2"; shift 2 ;;
    --name) NAME="$2"; shift 2 ;;
    --identifier) IDENTIFIER="$2"; shift 2 ;;
    --version) VERSION="$2"; shift 2 ;;
    --icon) ICON="$2"; shift 2 ;;
    --bilingual-tsv) BILINGUAL_TSV="$2"; shift 2 ;;
    --bind-game) BIND_GAME="$2"; shift 2 ;;
    -h|--help) usage; exit 0 ;;
    *) echo "Unknown option: $1" >&2; usage >&2; exit 1 ;;
  esac
done

if [[ ! -x "$BIN" ]]; then
  echo "Error: executable not found at $BIN (run: cargo build --release -p ethornell-cli)" >&2
  exit 1
fi

PARENT_DIR="$(dirname "$OUT")"
STAGE_DIR="$(mktemp -d "${PARENT_DIR}/.ethornell-app-stage.XXXXXX")"
cleanup() { rm -rf "$STAGE_DIR"; }
trap cleanup EXIT

APP_STAGE="$STAGE_DIR/bundle.app"
mkdir -p "$APP_STAGE/Contents/MacOS" "$APP_STAGE/Contents/Resources"

cp "$BIN" "$APP_STAGE/Contents/MacOS/ethornell"
chmod 755 "$APP_STAGE/Contents/MacOS/ethornell"

# Preserve existing icon / bilingual dictionary on in-place upgrades unless overridden.
ICON_KEY_BLOCK=""
if [[ -n "$ICON" ]]; then
  cp "$ICON" "$APP_STAGE/Contents/Resources/AppIcon.icns"
  ICON_KEY_BLOCK=$'\t<key>CFBundleIconFile</key>\n\t<string>AppIcon</string>\n'
elif [[ -f "$OUT/Contents/Resources/AppIcon.icns" ]]; then
  cp "$OUT/Contents/Resources/AppIcon.icns" "$APP_STAGE/Contents/Resources/AppIcon.icns"
  ICON_KEY_BLOCK=$'\t<key>CFBundleIconFile</key>\n\t<string>AppIcon</string>\n'
fi

if [[ -n "$BILINGUAL_TSV" ]]; then
  cp "$BILINGUAL_TSV" "$APP_STAGE/Contents/Resources/subahibi_bilingual.tsv"
elif [[ -f "$OUT/Contents/Resources/subahibi_bilingual.tsv" ]]; then
  cp "$OUT/Contents/Resources/subahibi_bilingual.tsv" "$APP_STAGE/Contents/Resources/subahibi_bilingual.tsv"
fi

cat > "$APP_STAGE/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleDisplayName</key>
	<string>${NAME}</string>
	<key>CFBundleExecutable</key>
	<string>ethornell</string>
${ICON_KEY_BLOCK}	<key>CFBundleIdentifier</key>
	<string>${IDENTIFIER}</string>
	<key>CFBundleInfoDictionaryVersion</key>
	<string>6.0</string>
	<key>CFBundleName</key>
	<string>${NAME}</string>
	<key>CFBundlePackageType</key>
	<string>APPL</string>
	<key>CFBundleShortVersionString</key>
	<string>${SHORT_VERSION}</string>
	<key>CFBundleVersion</key>
	<string>${VERSION}</string>
	<key>CFBundleDocumentTypes</key>
	<array>
		<dict>
			<key>CFBundleTypeName</key>
			<string>Game Folder</string>
			<key>CFBundleTypeRole</key>
			<string>Viewer</string>
			<key>LSHandlerRank</key>
			<string>Alternate</string>
			<key>LSItemContentTypes</key>
			<array>
				<string>public.folder</string>
			</array>
		</dict>
	</array>
	<key>LSArchitecturePriority</key>
	<array>
		<string>arm64</string>
	</array>
	<key>NSHighResolutionCapable</key>
	<true/>
	<key>NSPrefersDisplaySafeAreaCompatibilityMode</key>
	<false/>
</dict>
</plist>
EOF

# Ad-hoc sign inside-out without --deep on the outer bundle.
codesign --force --sign - --identifier "$IDENTIFIER" "$APP_STAGE/Contents/MacOS/ethornell"
codesign --force --sign - --identifier "$IDENTIFIER" "$APP_STAGE"
codesign --verify --deep --strict "$APP_STAGE"

# Atomically swap into place.
if [[ -e "$OUT" ]]; then
  BACKUP_OLD="$STAGE_DIR/old.app"
  mv "$OUT" "$BACKUP_OLD"
  mv "$APP_STAGE" "$OUT"
else
  mv "$APP_STAGE" "$OUT"
fi

/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "$OUT"

if [[ -n "$BIND_GAME" ]]; then
  "$OUT/Contents/MacOS/ethornell" --bind-game "$BIND_GAME"
fi

echo "Packaged: $OUT (id=$IDENTIFIER, version=$VERSION)"
