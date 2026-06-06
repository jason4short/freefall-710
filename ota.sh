#!/usr/bin/env bash
# Create an OTA application image from the release build, and optionally push it
# to a running device over.
#
# Usage:
#   ./ota.sh                # build the firmware and create the OTA image
#   ./ota.sh <device-host>  # also upload it to http://<device-host>/api/ota
set -euo pipefail

cd "$(dirname "$0")"

CHIP="esp32"
ELF="target/xtensa-esp32-none-elf/release/freefall_800_fw"
IMAGE="${ELF}.ota.bin"

echo "Building release firmware..."
cargo build --release

echo "Creating OTA image..."
espflash save-image --chip "$CHIP" "$ELF" "$IMAGE"
echo "OTA image: $IMAGE ($(stat -c%s "$IMAGE") bytes)"

# No device host given: stop after creating the image.
if [ "$#" -lt 1 ]; then
  exit 0
fi

URL="http://$1/api/ota"
echo "Uploading to $URL ..."
curl --fail-with-body --progress-bar --max-time 120 \
  -X POST \
  -H "Content-Type: application/octet-stream" \
  --data-binary "@${IMAGE}" \
  "$URL"
echo
echo "Update accepted; the device is verifying and rebooting."
