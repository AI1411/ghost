#!/bin/sh
# Validate macOS trash behavior with disposable files and detachable disk images only.
set -eu

swift scripts/probe_trash_macos.swift

work=$(mktemp -d /tmp/ghost-c04-macos.XXXXXX)
volume=""
cleanup() {
    if [ -n "$volume" ]; then
        hdiutil detach "$volume" >/dev/null 2>&1 || hdiutil detach "$volume" -force >/dev/null 2>&1 || true
    fi
    rm -rf "$work"
}
trap cleanup EXIT INT TERM

attach_volume() {
    image=$1
    shift
    hdiutil attach -nobrowse "$@" "$image" | sed -n 's|.*\(/Volumes/.*\)$|\1|p' | head -n 1
}

# Different mount: the API uses the volume-local .Trashes/<uid> instead of copying to home.
hdiutil create -size 16m -fs HFS+ -volname GhostC04 -type UDIF "$work/volume.dmg" >/dev/null
volume=$(attach_volume "$work/volume.dmg")
mkdir -p "$volume/probe/node_modules"
echo x > "$volume/probe/node_modules/index.js"
cross_output=$(swift scripts/probe_trash_macos.swift "$volume/probe/node_modules")
echo "$cross_output"
if [ -e "$volume/probe/node_modules" ]; then
    echo "cross_mount=error source remained"
    exit 1
fi
case "$cross_output" in
    *"resulting=$volume/.Trashes/"*) echo "cross_mount=pass" ;;
    *) echo "cross_mount=error trash was not volume-local"; exit 1 ;;
esac
hdiutil detach "$volume" >/dev/null
volume=""

# Unsupported trash: a read-only volume cannot create .Trashes and the source remains intact.
hdiutil create -size 16m -fs HFS+ -volname GhostC04RO -type UDIF "$work/readonly.dmg" >/dev/null
volume=$(attach_volume "$work/readonly.dmg")
mkdir -p "$volume/probe/node_modules"
echo x > "$volume/probe/node_modules/index.js"
hdiutil detach "$volume" >/dev/null
volume=""
volume=$(attach_volume "$work/readonly.dmg" -readonly)
output=$(swift scripts/probe_trash_macos.swift "$volume/probe/node_modules")
echo "$output"
if [ ! -e "$volume/probe/node_modules" ]; then
    echo "trash_unsupported=error source disappeared"
    exit 1
fi
case "$output" in
    *" code=3328"*) echo "trash_unsupported=pass" ;;
    *) echo "trash_unsupported=error unexpected result"; exit 1 ;;
esac
hdiutil detach "$volume" >/dev/null
volume=""

echo "macOS probe completed"
