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

# Append the SHA-256 digest of the image as raw bytes. The firmware verifier
# reads the last 32 bytes and compares them against its own hash of everything
# before them, so this must be the final step before upload.
openssl dgst -sha256 -binary "$IMAGE" >> "$IMAGE"
echo "OTA image: $IMAGE ($(stat -c%s "$IMAGE") bytes, SHA-256 appended)"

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
