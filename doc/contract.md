## BLE setup (implemented, `src/ble.rs`, build with `--features ble`)

Advertises as `FreeFall710-XXXX`. One GATT service, no pairing:

| UUID | Name | Access | Content |
|---|---|---|---|
| `f00df710-0000-4c6f-9e1e-6d6173746572` | service | | |
| `f00df710-0001-4c6f-9e1e-6d6173746572` | ssid | read, write | UTF-8, ≤ 32 bytes |
| `f00df710-0002-4c6f-9e1e-6d6173746572` | password | write only | UTF-8, ≤ 64 bytes (cleared after apply) |
| `f00df710-0003-4c6f-9e1e-6d6173746572` | apply | write | `0x01` saves and joins the network |
| `f00df710-0004-4c6f-9e1e-6d6173746572` | status | read, notify | short text result |
| `f00df710-0005-4c6f-9e1e-6d6173746572` | mqtt_host | read, write | `a.b.c.d[:port]`, IPv4 only, ≤ 32 bytes |
| `f00df710-0006-4c6f-9e1e-6d6173746572` | mqtt_user | read, write | UTF-8, ≤ 32 bytes |
| `f00df710-0007-4c6f-9e1e-6d6173746572` | mqtt_password | write only | UTF-8, ≤ 64 bytes (cleared after apply) |

The smoker only advertises, and apply only works, within 5 minutes of a **Connect**
hold (HOLD → TO → PAIR on the panel); otherwise status reads "press Connect on the
smoker, then apply". Apply uses whatever the fields hold: a non-empty ssid sets
WiFi, a non-empty mqtt_host sets the broker. The ssid and mqtt_host survive between
connections while the passwords are cleared, so a client sending only one group
must write an empty value to the other (the app does). The same broker settings
can be sent over HTTP: `POST /api/broker` (api.md).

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
| `probe_target/1` … `probe_target/4` | `203` or `null` | done temperature the smoker holds for that jack |
| `net` | JSON | network diagnostics: `upMin`, `reset`, `disc`, `lastDisc`, `connFail`, `restarts`, `wd`, `ipUp`, `ipDown`, `mqtt`, `lastMqttEnd`, `heapFree`, `heapMin`, `ap` (BSSID + channel), `apChg`, `rssi` |
| `netlog` | JSON array | last 8 network events, kept in flash across reboots (`b<boot> <s>s <event>`) |
| `heap` | bytes | free heap |
| `probe_cal` | JSON array | per jack: `[{"r0":2162000,"beta":4245}, ...]` (Beta model, 47 kΩ divider, R at 25 °C) |

## Commands (client → smoker, not retained)

Publish `{"id": "<client-chosen id>", "value": <value>}` to `set/<name>`:

| Topic | `value` |
|---|---|
| `set/target` | number, clamped by firmware to 100–275 °F |
| `set/power` | `true` / `false` |
| `set/pid` | `{"mode":"pid","kp":3,"ki":0.35,"kd":5}` (any subset; window 120 s and 10 s minimum pulse are fixed in firmware; `onOff` mode refused) |
| `set/probe_target/<n>` | number in the display unit, clamped to 90–250 °F; `0` or `null` clears; refused while off |
| `set/probe_cal` | `{"probe":2,"r0":2162000,"beta":4245}` (`probe` 1–4, or 0 for all); saved to flash; r0 1 kΩ–100 MΩ, beta 2000–6000 |

`set/pid` has an HTTP twin, `POST /api/pid`, taking the same body (api.md).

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
temperatures, door, element (relay), heater duty, WiFi signal, a fault sensor, a
setpoint number (unknown while off), four probe-target numbers and a power switch.
Commands go through `set/*`, so the same rules apply (range, power off, local arm).
Alert automations built on these live in the app repo, `homeassistant/automations.json`.

## Firmware status (2026-11-27)

Implemented in `src/network/mqtt.rs` (MQTT 3.1.1, QoS 0, keepalive 60 s, last will
`status` = `offline`). Telemetry is published on change every 2 s and in full every
60 s. Broker: the one stored in flash (set over BLE or `POST /api/broker`), else the build's
`MQTT_HOST=<ipv4> [MQTT_PORT] [MQTT_USER] [MQTT_PASS]`; with neither the client waits.
Station mode only.

Network health is judged by broker contact **or** the router answering a DNS query
every 30 s, so a broker that's away doesn't make the smoker rebuild WiFi or reboot. (An
earlier TCP probe of the router's web port looked like an attack to Netgear Armor and
got the smoker's traffic blocked.) The hardware watchdog also resets the chip if the
panel display task stalls for 10 s.
Verified on the bench: connects and publishes to the Mac broker. On the 710 a lost
network is retried rather than falling back to the setup access point.
