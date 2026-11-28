#!/bin/sh
# Log every smoker MQTT message with a timestamp, for fit_oven.py.
#   tools/tuning/log_cook.sh [broker] > tools/tuning/data/my_cook.log
BROKER="${1:-127.0.0.1}"
mosquitto_sub -h "$BROKER" -t 'masterbuilt/710/#' -v | while read -r line; do
  echo "$(date +%H:%M:%S) $line"
done
