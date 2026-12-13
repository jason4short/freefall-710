#!/usr/bin/env bash
# Create an OTA application image from the release build, and optionally push it
# to a running device over.
#
# Usage:
#   ./ota.sh [options]                # build the firmware and create the OTA image
#   ./ota.sh [options] <device-host>  # also upload it to http://<device-host>/api/ota
#
# Options:
#   -m <model>, --model=<model>  model to build for (see MODELS in build.rs)
#   -h, --help                   show this help
#
# The model can also be set with the FREEFALL_MODEL environment variable; the
# option wins if both are given, and the default is gravity_800. Output files
# are named after the model, so images for different models can sit side by side.
set -euo pipefail

cd "$(dirname "$0")"

usage() {
  # Print the header comment above, minus the shebang and the leading "# ".
  sed -n '2,/^set -euo/{/^set -euo/d;s/^# \{0,1\}//;p}' "$(basename "$0")"
}

HOST=""
while [ "$#" -gt 0 ]; do
  case "$1" in
    -m|--model)
      if [ "$#" -lt 2 ]; then
        echo "error: $1 requires a model name" >&2
        exit 2
      fi
      FREEFALL_MODEL="$2"
      shift 2
      ;;
    --model=*)
      FREEFALL_MODEL="${1#--model=}"
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    -*)
      echo "error: unknown option: $1" >&2
      exit 2
      ;;
    *)
      if [ -n "$HOST" ]; then
        echo "error: more than one device host given: $HOST, $1" >&2
        exit 2
      fi
      HOST="$1"
      shift
      ;;
  esac
done

CHIP="esp32"
export FREEFALL_MODEL="${FREEFALL_MODEL:-gravity_800}"
RELEASE_DIR="target/xtensa-esp32-none-elf/release"
ELF="${RELEASE_DIR}/freefall_fw_${FREEFALL_MODEL}"
IMAGE="${ELF}.ota.bin"

echo "Building release firmware for ${FREEFALL_MODEL}..."
if [ "$FREEFALL_MODEL" = "electric_710" ]; then cargo build --release --features ble; else cargo build --release; fi
# Cargo writes every model to the same path, so keep a per-model copy.
cp "${RELEASE_DIR}/freefall_fw" "$ELF"

# The main stack gets whatever DRAM the statics leave; WiFi PHY init overflowed it
# at 12.8 KB. Refuse to ship an image with less than 16 KB.
STACK=$(xtensa-esp32-elf-size -A "$ELF" 2>/dev/null | awk '$1==".stack"{print $2}')
if [ -n "$STACK" ] && [ "$STACK" -lt 16384 ]; then
  echo "error: main stack is only $STACK bytes (< 16 KB); free some static RAM" >&2
  exit 1
fi

echo "Creating OTA image..."
espflash save-image --chip "$CHIP" "$ELF" "$IMAGE"

# Append the SHA-256 digest of the image as raw bytes. The firmware verifier
# reads the last 32 bytes and compares them against its own hash of everything
# before them, so this must be the final step before upload.
openssl dgst -sha256 -binary "$IMAGE" >> "$IMAGE"
# `wc -c` rather than `stat`, whose size flag is spelled `-c%s` on GNU and
# `-f%z` on BSD/macOS.
echo "OTA image: $IMAGE ($(wc -c < "$IMAGE" | tr -d ' ') bytes, SHA-256 appended)"

# No device host given: stop after creating the image.
if [ -z "$HOST" ]; then
  exit 0
fi

URL="http://${HOST}/api/ota"
echo "Uploading to $URL ..."
if ! curl --fail-with-body --progress-bar --max-time 600 \
  -X POST \
  -H "Content-Type: application/octet-stream" \
  --data-binary "@${IMAGE}" \
  "$URL"; then
  echo >&2
  echo "Note: electric_710 requires the smoker to be off and Connect held for 3s (PAIR)." >&2
  exit 1
fi
echo
echo "Update accepted; the device is verifying and rebooting."
