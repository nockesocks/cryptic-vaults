#!/usr/bin/env bash
# Integration test of the core disk tasks on loop devices, in a throwaway privileged container inside the
# `cryptic-vaults` Colima VM. Run on the Mac, never while the owner's cryptic-vaults session runs.
#   tests/integration/run.sh
# Exit code: that of the itest binary (0 = every step PASS), 2 = refused to start.
set -euo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
SOCK="$HOME/.colima/cryptic-vaults/docker.sock"
D=(docker --host "unix://$SOCK")
BUILD_IMAGE="rust:1-slim-trixie"
TARGET_VOL="cv-itest-target"
CARGO_VOL="cv-itest-cargo"
TEST_CONTAINER="cv-itest"
OWN_IMAGE="cryptic-vaults:latest"
FALLBACK_IMAGE="cryptic-vaults-itest:latest"

refuse() { echo "run.sh: $*" >&2; exit 2; }

[ -S "$SOCK" ] || refuse "no Docker socket at $SOCK; start the VM with: colima start cryptic-vaults"
"${D[@]}" info >/dev/null 2>&1 || refuse "the cryptic-vaults VM does not answer"
if [ -n "$("${D[@]}" ps --filter "name=^cryptic-vaults\$" --format '{{.Names}}')" ]; then
  refuse "the container 'cryptic-vaults' is running (the owner's session); not touching it"
fi

# 1. Build the itest binary for Linux. The repo is read-only; all output goes into a Docker volume.
echo "== building itest (Linux) =="
"${D[@]}" run --rm \
  -v "$REPO":/src:ro -w /src \
  -v "$TARGET_VOL":/cvt -v "$CARGO_VOL":/usr/local/cargo/registry \
  -e CARGO_TARGET_DIR=/cvt \
  "$BUILD_IMAGE" cargo build --locked -p cryptic-vaults-itest

# 2. The image to test in: the app's own, else a Debian with the same packages as docker/Dockerfile.
if "${D[@]}" image inspect "$OWN_IMAGE" >/dev/null 2>&1; then
  IMAGE="$OWN_IMAGE"
else
  IMAGE="$FALLBACK_IMAGE"
  echo "== building $IMAGE (no $OWN_IMAGE here) =="
  "${D[@]}" build -t "$IMAGE" - <<'DOCKERFILE'
FROM debian:trixie-slim
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
        cryptsetup-bin util-linux fdisk udev \
        e2fsprogs btrfs-progs xfsprogs dosfstools exfatprogs exfat-fuse fuse3 ntfs-3g \
    && rm -rf /var/lib/apt/lists/* \
    && useradd -m -u 1000 -s /usr/sbin/nologin cryptic-vaults
DOCKERFILE
fi

# 3. Run it, privileged, with the VM's /dev so loop devices and mappings appear.
echo "== running itest in $IMAGE =="
"${D[@]}" rm -f "$TEST_CONTAINER" >/dev/null 2>&1 || true
set +e
"${D[@]}" run --rm --name "$TEST_CONTAINER" --privileged \
  -v /dev:/dev -v "$TARGET_VOL":/cvt:ro \
  -e CRYPTIC_VAULTS_ITEST=1 -e DM_DISABLE_UDEV=1 \
  --entrypoint /cvt/debug/itest "$IMAGE"
code=$?
set -e
echo "== itest exit code $code =="
exit "$code"
