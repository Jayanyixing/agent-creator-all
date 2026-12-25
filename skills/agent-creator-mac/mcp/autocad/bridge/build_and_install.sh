#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
SRC="$SCRIPT_DIR/AcMcpBridge.cpp"

# Auto-detect newest AutoCAD for Mac installation (or honour AUTOCAD_APP)
if [[ -n "${AUTOCAD_APP:-}" ]]; then
    APP_DIR="$AUTOCAD_APP"
else
    APP_DIR=""
    for candidate in /Applications/Autodesk/AutoCAD\ */AutoCAD\ *.app; do
        if [[ -x "$candidate/Contents/MacOS/AutoCAD" && -d "$candidate/Contents/Frameworks" ]]; then
            APP_DIR="$candidate"
        fi
    done
fi

if [[ -z "$APP_DIR" || ! -d "$APP_DIR/Contents/Frameworks" ]]; then
    echo "ERROR: AutoCAD for Mac app bundle not found. Set AUTOCAD_APP=/path/to/AutoCAD.app" >&2
    exit 1
fi

AC_FW="$APP_DIR/Contents/Frameworks"
echo "Using AutoCAD Frameworks: $AC_FW"

BUNDLE_OUT="$SCRIPT_DIR/dist/AcMcpBridge.bundle"
CRX_DIR="$BUNDLE_OUT/Contents/MacOS/AcMcpBridge.crx"
VER_A="$CRX_DIR/Versions/A"
RES_DIR="$VER_A/Resources"

rm -rf "$BUNDLE_OUT"
mkdir -p "$RES_DIR"

# Compile native arm64 CRX dylib against AutoCAD's libaccore & libacdb
clang++ -std=c++17 -O2 -Wall -Wextra -arch arm64 -dynamiclib \
    -install_name "@rpath/AcMcpBridge.crx/Versions/A/AcMcpBridge" \
    -L"$AC_FW" -laccore -lacdb \
    -o "$VER_A/AcMcpBridge" "$SRC"

# Framework-style CRX metadata and symlinks (matching AutoCAD for Mac built-in .crx modules)
cat > "$RES_DIR/Info.plist" <<'EOF'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key>
    <string>en</string>
    <key>CFBundleExecutable</key>
    <string>AcMcpBridge</string>
    <key>CFBundleIdentifier</key>
    <string>local.autocadmcp.AcMcpBridge.crx</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleName</key>
    <string>AcMcpBridge</string>
    <key>CFBundlePackageType</key>
    <string>FMWK</string>
    <key>CFBundleShortVersionString</key>
    <string>1.0.0</string>
    <key>CFBundleVersion</key>
    <string>1.0.0</string>
</dict>
</plist>
EOF

ln -s "A" "$CRX_DIR/Versions/Current"
ln -s "Versions/Current/AcMcpBridge" "$CRX_DIR/AcMcpBridge"
ln -s "Versions/Current/Resources" "$CRX_DIR/Resources"

# LISP bootstrapper loaded once on startup by AcAutoLoader -> loads native CRX
INSTALL_ROOT="$HOME/Library/Application Support/Autodesk/ApplicationAddins"
INSTALLED_CRX="$INSTALL_ROOT/AcMcpBridge.bundle/Contents/MacOS/AcMcpBridge.crx"
cat > "$BUNDLE_OUT/Contents/MacOS/AcMcpBridge.lsp" <<EOF
;; Auto-generated bootstrapper for AcMcpBridge native CRX
(if (not (member "AcMcpBridge.crx" (arx)))
  (arxload "$INSTALLED_CRX" nil))
(princ)
EOF

# Autoloader manifest (PackageContents.xml) for AutoCAD for Mac
cat > "$BUNDLE_OUT/PackageContents.xml" <<'EOF'
<?xml version="1.0" encoding="utf-8"?>
<ApplicationPackage SchemaVersion="1.0"
                    AutodeskProduct="AutoCAD"
                    Name="AcMcpBridge"
                    Description="Live Desktop Unix Socket Bridge for autocad-mcp"
                    AppVersion="2.1.0"
                    Author="autocad-mcp"
                    ProductCode="{9C3F7D2A-4A5B-4F81-9E12-AC2027MCP001}"
                    UpgradeCode="{9C3F7D2A-4A5B-4F81-9E12-AC2027MCP002}">
  <CompanyDetails Name="autocad-mcp" />
  <Components Description="macOS native CRX bridge">
    <RuntimeRequirements OS="MacOS" Platform="AutoCAD*" SeriesMin="R24.0" />
    <ComponentEntry AppName="AcMcpBridge"
                    Version="2.1.0"
                    ModuleName="./Contents/MacOS/AcMcpBridge.lsp"
                    AppDescription="Live Desktop MCP Bridge"
                    LoadOnAutoCADStartup="True"
                    PerDocument="True" />
  </Components>
</ApplicationPackage>
EOF

# Ad-hoc code sign the CRX
codesign --force --sign - "$CRX_DIR"

# Install into user-level AutoCAD ApplicationAddins autoload folder
mkdir -p "$INSTALL_ROOT"
rm -rf "$INSTALL_ROOT/AcMcpBridge.bundle"
cp -R "$BUNDLE_OUT" "$INSTALL_ROOT/AcMcpBridge.bundle"

echo "Installed: $INSTALL_ROOT/AcMcpBridge.bundle"
