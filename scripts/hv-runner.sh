#!/bin/sh
# Usage: scripts/hv-runner.sh <binary> [args...]
# Ad-hoc signs <binary> with the hypervisor entitlement (if needed), then runs it.
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
bin=$1
shift
if ! codesign -d --entitlements - "$bin" 2>/dev/null | grep -q com.apple.security.hypervisor; then
    codesign --sign - --force --entitlements "$root/entitlements.plist" "$bin" 2>/dev/null || {
        echo "hv-runner: failed to codesign $bin" >&2
        exit 1
    }
fi
exec "$bin" "$@"
