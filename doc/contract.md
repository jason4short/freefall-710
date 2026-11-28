## BLE setup (implemented, `src/ble.rs`, build with `--features ble`)

Advertises as `FreeFall710-XXXX`. One GATT service, no pairing:

| UUID | Name | Access | Content |
|---|---|---|---|
| `f00df710-0000-4c6f-9e1e-6d6173746572` | service | | |
| `f00df710-0001-4c6f-9e1e-6d6173746572` | ssid | read, write | UTF-8, ≤ 32 bytes |
| `f00df710-0002-4c6f-9e1e-6d6173746572` | password | write only | UTF-8, ≤ 64 bytes (cleared after apply) |
| `f00df710-0003-4c6f-9e1e-6d6173746572` | apply | write | `0x01` saves and joins the network |
| `f00df710-0004-4c6f-9e1e-6d6173746572` | status | read, notify | short text result |

Apply only works within 5 minutes of a press of the **Connect** key (Down) on the
smoker; otherwise status reads "press Connect on the smoker, then apply". The
broker address is still a build setting; BLE does not set it yet.

# FreeFall 710 device contract (MQTT)

The interface between the smoker firmware and its clients: the iOS app
(`ios/Smoker710`), the cloud bridge (`mb_mqtt_bridge.py`) and Home Assistant.
Root topic: `masterbuilt/710`. Temperatures are in the unit given by `unit`.

## Telemetry (smoker → clients, retained, plain text unless noted)

| Topic | Payload | Notes |
|---|---|---|
| `status` | `online` / `stale` / `offline` | `offline` is the MQTT last-will message |
| `temp` | `219` | chamber temperature |
| `target` | `225` | `0` = no setpoint / off (stock behavior) |
| `heating` | `true` / `false` | wants heat (stock meaning) |
| `relay` | `true` / `false` | **actual** relay state (FreeFall only) |
| `power` | `true` / `false` | |
| `door` | `open` / `closed` | |
| `probe/1` … `probe/4` | `142` or `null` | `null` = unplugged |
| `pid` | JSON `{"out":0.42,"p":..,"i":..,"d":..,"ff":..}` | `out` is 0–1 duty; terms in duty |
| `timer/current`, `timer/target` | minutes or `null` | |
| `rssi` | `-62` or `null` | station RSSI in dBm, sampled every 10 s |
| `errors` | JSON array | latched heater faults: `overTemp`, `sensorLost`, `noTempRise` |
| `unit` | `F` / `C` | |

## Commands (client → smoker, not retained)

Publish `{"id": "<client-chosen id>", "value": <value>}` to `set/<name>`:

| Topic | `value` |
|---|---|
| `set/target` | number, clamped by firmware to 100–275 °F |
| `set/power` | `true` / `false` |
| `set/pid` | `{"mode":"pid","kp":3,"ki":0.05,"kd":10}` (any subset; window 120 s and 10 s minimum pulse are fixed in firmware; `onOff` mode refused) |

The smoker answers each command on `ack`:
`{"id": "<same id>", "ok": true}` or `{"id": "...", "ok": false, "error": "door open"}`.
Clients treat no ack within 5 s as failure. Today, with the stock firmware and the
cloud bridge, nothing acks, so the app shows "Not confirmed".

PID gains are in % of heater output: Kp %/°F, Ki %/(°F·min), Kd %/(°F/min).

## Safety rules (enforced by firmware whatever a client sends)

* Every `HeaterLogic` trip stays latched until power-off.
* Local arm: after power-up, remote `set/power true` is refused (`"error": "not armed"`)
  until a button on the unit is pressed. The HTTP API (`POST /api/control`) enforces
  the same rule (403).
* `set/target` while powered off is refused (`"power off"`); `0` or `null` clears it.
* The broker should require a username and password (the bench broker is anonymous).

## Home Assistant

On every MQTT connect the smoker publishes retained discovery configs under
`homeassistant/<component>/freefall710_xxxxxx/<object>/config`: chamber and probe
temperatures, door, element (relay), heater duty, WiFi signal, a setpoint number and a
power switch. Commands go through `set/*`, so the same rules apply (range, power off,
local arm).

## Firmware status (2026-11-27)

Implemented in `src/network/mqtt.rs` (MQTT 3.1.1, QoS 0, keepalive 60 s, last will
`status` = `offline`). Telemetry is published on change every 2 s and in full every
60 s. Broker: the one stored in flash (set over BLE), else the build's `MQTT_HOST=<ipv4>
[MQTT_PORT] [MQTT_USER] [MQTT_PASS]`; with neither the client waits. Station mode only.
Verified on the bench: connects and publishes to the Mac broker. On the 710 a lost
network is retried rather than falling back to the setup access point.
