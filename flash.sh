#!/usr/bin/env bash
set -euo pipefail

case "${FREEFALL_MODEL:-gravity_800}" in
  gravity_560)  table="partition_tables/gravity_560.csv";  size="4mb"  ;;
  gravity_800)  table="partition_tables/gravity_800.csv";  size="4mb"  ;;
  gravity_1150) table="partition_tables/gravity_1150.csv"; size="4mb"  ;;
  gravity_xt)   table="partition_tables/gravity_xt.csv";   size="16mb" ;;
  electric_710) table="partition_tables/electric_710.csv"; size="8mb"  ;;  # build with: cargo build --release --features ble
  *) echo "unknown FREEFALL_MODEL: $FREEFALL_MODEL" >&2; exit 1 ;;
esac

exec espflash flash --port /dev/ttyUSB0 --chip esp32 --erase-parts otadata --monitor \
  --partition-table "$table" --flash-size "$size" "$@"
