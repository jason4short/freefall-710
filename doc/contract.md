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
| `pid` | JSON `{"out":0.42,"p":..,"i":..,"d":..}` | `out` is 0–1 duty |
| `timer/current`, `timer/target` | minutes or `null` | |
| `rssi` | `-62` | |
| `errors` | JSON array | stock error flags |
| `unit` | `F` / `C` | |

## Commands (client → smoker, not retained)

Publish `{"id": "<client-chosen id>", "value": <value>}` to `set/<name>`:

| Topic | `value` |
|---|---|
| `set/target` | number, clamped by firmware to 100–275 °F |
| `set/power` | `true` / `false` |
| `set/pid` | `{"mode":"pid"\|"onOff","kp":4,"ki":1.5,"kd":0,"windowS":120,"minSwitchS":30}` |

The smoker answers each command on `ack`:
`{"id": "<same id>", "ok": true}` or `{"id": "...", "ok": false, "error": "door open"}`.
Clients treat no ack within 5 s as failure. Today, with the stock firmware and the
cloud bridge, nothing acks, so the app shows "Not confirmed".

PID gains are in % of heater output: Kp %/°F, Ki %/(°F·min), Kd %/(°F/min).

## Safety rules (enforced by firmware whatever a client sends)

* Every `HeaterLogic` trip stays latched until power-off.
* Local arm: after power-up, remote `set/power true` is refused (`"error": "not armed"`)
  until a button on the unit is pressed.
* The broker requires a username and password.

## BLE (planned)

A custom GATT service mirrors this: provisioning (SSID, password, broker), the same
commands, and one notify characteristic with the telemetry. Spec to follow.
