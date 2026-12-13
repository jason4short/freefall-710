# HTTP API Reference

FreeFall 800 exposes a small JSON HTTP API on port 80. Currently the API endpoint does not implement any authentication.

By default no CORS headers are returned, so API access from browsers is limiited only to the web app served by the device itself. Firmware built with the `FREEFALL_CORS_ALLOW_ORIGIN` environment variable set returns the given value in the `Access-Control-Allow-Origin` header and answers CORS preflight requests.

## Conventions

- All request/response bodies are JSON (`Content-Type: application/json`)
  unless noted otherwise (firmware upload uses raw bytes).
- Temperatures are always in Celsius, regardless of the `temp_unit_f` display
  preference in `/api/config`.
- Durations are always represented in seconds.
- Fields typed `Option<T>` are serialized as the value or JSON `null`.
- Endpoints that don't return a body respond `200 OK` with an empty body.

| Method | Path           | Description                                       |
|--------|----------------|---------------------------------------------------|
| GET    | `/api/status`  | Live sensor/device status                         |
| GET    | `/api/control` | Current setpoints                                 |
| POST   | `/api/control` | Update setpoints                                  |
| GET    | `/api/config`  | Device configuration, calibration, and build info |
| POST   | `/api/config`  | Update device configuration, and calibration      |
| GET    | `/api/history` | Status and control sample history (newest-first)  |
| GET    | `/api/raw`     | Unfiltered ADC values, for calibration/debugging  |
| POST   | `/api/ota`     | Over-The-Air firmware image upload                |
| POST   | `/api/reboot`  | Reboot the device                                 |
| POST   | `/api/pid`     | 710: PID gains, same body as MQTT `set/pid`       |
| POST   | `/api/broker`  | 710: set the MQTT broker (needs a Connect hold)   |
| POST   | `/api/probe_cal` | 710: probe calibration, same body as MQTT `set/probe_cal` |

---

## GET /api/status

Live, read-only device status. Returns the current measured grill and probe temperatures, as well as the remaining timer duration, fan speed, fan pause state, and lid state.

### Response `200 OK`

```jsonc
{
  "current_temp_c": 182.4,      // grill temp, null if no valid reading
  "set_temp_c": 135.0,             // null if no setpoint
  "timer_remaining_s": 1734,    // null if timer is not set
  "timer_duration_s": 5400,        // null if no timer is set
  "probe_temp_c": [145.0, null, null, null], // probe temperatures, null if disconnected
  "probe_set_temp_c": [71.0, null, null, null], // probe set temperatures, null if not set
  "probe_name": ["Chicken Thigh", null, null, null], // configured probe names, null if unnamed
  "fan_speed_pct": 62,
  "fan_pause": false,           // true while the blower fan is paused
  "power_on": true,
  "lid_open": false,
  "temp_unit_f": true,
}
```

---

## GET /api/control

Returns current control setpoints for grill temperature, probe alarm temperatures, timer duration, and fan pause state. A null value indicates that control has not been set.

### Response `200 OK`

```jsonc
{
  "set_temp_c": 135.0,             // null if no setpoint
  "timer_duration_s": 5400,        // null if no timer is set
  "probe_set_temp_c": [71.0, null, null, null],
  "probe_name": ["Chicken Thigh", null, null, null], // configured probe names, null if unnamed
  "fan_pause": false               // true while the blower fan is paused
}
```

## POST /api/control

Update control setpoints. Only the fields present in the POST request are modified; missing fields are not modified.

- **Field omitted** — left unchanged.
- **Field `null`** — cleared/reset (see per-field behavior below).
- **Field set to a value** — applied.

| Field               | Type                             | On explicit `null`                                                |
|---------------------|----------------------------------|-------------------------------------------------------------------|
| `power_on`          | `bool`                           | Treated as `false` (device is powered off)                        |
| `set_temp_c`        | `f32`                            | Clears the setpoint                                               |
| `timer_duration_s`  | `u64`                            | Cancels the running timer, if one is active. Max 99h:59m = 359940 |
| `probe_set_temp_c`  | object, keys `"0"`–`"3"`, `f32`  | Clears that probe's setpoint                                      |
| `probe_name`        | object, keys `"0"`–`"3"`, `string` (≤ 128 bytes) | Clears that probe's name                          |
| `fan_pause`         | `bool`                           | Treated as `false` (fan is resumed)                               |

>>> [!note] Note:
`probe_set_temp_c` and `probe_name` are **objects keyed by probe index as a
string** (`"0"`–`"3"`) for PUT requests, unlike the 4-element arrays returned
by GET endpoints. This allows any subset of the probes to be modified without
modifying all four. `probe_name` is independent of `probe_set_temp_c`
clearing a probe's setpoint does not clear its name.

`fan_pause` sets the pause state rather than toggling it, so repeating a request
is harmless. While paused the blower fan is held off regardless of the set
temperature; the set temperature, timer, and probe alarms are unaffected. This is
the same pause state as the controller's front-panel pause button.

### Request example

```json
{
  "power_on": true,
  "set_temp_c": 135.0,
  "timer_duration_s": null,
  "probe_set_temp_c": {
    "0": 71.0,
    "1": null
  },
  "probe_name": {
    "0": "Chicken Thigh",
    "1": null
  },
  "fan_pause": false
}
```

### Response

`200 OK` with empty body on success.

`400 Bad Request` with a plain-text error message if any `probe_name` value exceeds 128 bytes.

---

## GET /api/config

Full device configuration: PID gains, thermistor/thermocouple calibration, WiFi configuration, mDNS hostname. In addition to configurable values, the `/api/config` endpoint also returns read-only device identity/build metadata.

`wifi_config.password` is write-only: it is never included in the response. See [POST /api/config](#post-apiconfig) for how to change it.

`ff_gain` and `ff_offset` add a feedforward term to the PID output, computed from the setpoint in °C.

`feedback_thermocouple` and `feedback_probe` select which sensor(s) feed the PID control loop. When more than one source is selected, `feedback_combine` chooses how they're combined: `"average"`, `"median"`, or `"midrange"`).

`thermocouple_cal` two part thermocouple calibration values: `thermocouple_cal.scale` (in ADC codes/°C) converts ADC reading to relative degrees celcius. `thermocouple_cal.offset` apples static offset in °C. `thermocouple_cal.cal_curve` controls an (up to) 16 point piecewise linear correction curve applied to thermocouple. All correction curve points must be in strictly increasing temperature order, unordered updateds will be rejected. An empty `thermocouple_cal.cal_curve` list will apply no correction.

`display_auto_cycle` option controls if the display idle screen automatically cycles through temperature measurements and timer. Defaults to `true`, when `false` the knob (or display button on XT controller) can be used to cycle through measurements. This field is optional in a `POST` to the `/api/config` endpoint, when omitted or `null` the configured value is left at it's current state.

### Response `200 OK`

```jsonc
{
  "gain_p": 5.0,
  "gain_i": 0.5,
  "gain_d": 1.0,
  "integral_limit": 100.0,
  "ff_gain": 0.0169,
  "ff_offset": 2.4808,
  "board_ntc_cal": { "t0_c": 25.0, "r0_ohm": 10000.0, "beta": 4104.0 },
  "probe_cal": [
    { "t0_c": 25.0, "r0_ohm": 230795.0, "beta": 4331.0 },
    { "t0_c": 25.0, "r0_ohm": 230795.0, "beta": 4331.0 },
    { "t0_c": 25.0, "r0_ohm": 230795.0, "beta": 4331.0 },
    { "t0_c": 25.0, "r0_ohm": 230795.0, "beta": 4331.0 }
  ],
  "thermocouple_cal": {
    "scale": 0.002169683,
    "offset": 0.0,
    "cal_curve": [
      { "temp_c": 10.0, "offset_c": 0.0 },
      { "temp_c": 107.0, "offset_c": 16.667 },
      { "temp_c": 204.0, "offset_c": 16.667 },
      { "temp_c": 316.0, "offset_c": 22.778 }
    ]
  },
  "feedback_thermocouple": true,
  "feedback_probe": [false, false, false, false],
  "feedback_combine": "average",
  "lid_switch_enable": true,
  "temp_unit_f": true,
  "display_auto_cycle": true, // Optional
  "wifi_config": {
    "station_mode": false,
    "ssid": "freefall_800_A1B2C3"
    // "password" is write-only and never returned.
  },
  "mdns_hostname": "freefall800",

  // Output-only: ignored if present in a POST body.
  "hw_model": "gravity_800",
  "version": "x.x.x",
  "build_sha": "xxxxxxx",
  "build_branch": "main",
  "build_time": "0000-00-00T00:00:00Z",
  "mac_address": "A1:B2:C3:D4:E5:F6"
}
```

### POST /api/config

Update the device configuration. Unlike the `/api/control` endpoint almost all fields are required to be present. The only optional field is `wifi_config.password`, which can optionally be omitted to leave at it's current state. Output-only fields (`version`, `build_sha`, `build_branch`, `build_time`, `mac_address`) are ignored if present in the body.

FreeFall 800 firmware validates the provided configuration. It will return `400 Bad Request` with a plain-text message on failure:

| Field                                    | Constraint                                       |
|------------------------------------------|--------------------------------------------------|
| `wifi_config.ssid`                       | ≤ 32 bytes                                       |
| `wifi_config.password`                   | 8–64 bytes, when present                         |
| `mdns_hostname`                          | non-empty, ≤ 63 bytes                            |
| `feedback_thermocouple`/`feedback_probe` | at least one source must be selected             |
| `feedback_combine`                       | must be `"average"`, `"median"`, or `"midrange"` |
| `thermocouple_cal.cal_curve`             | ≤ 16 points                                      |
| `thermocouple_cal.cal_curve[].temp_c`    | strictly increasing from one point to the next   |

Applying WiFi/mDNS changes typically causes the device to re-associate and
its IP/hostname to change; the client that issued the request may lose its
connection when that happens.

### Response

`200 OK` with empty body on success, `400 Bad Request` with a plain-text
error message on validation failure.

---

## GET /api/history

Streams historical samples of status and control values. FreeFall 800 stores up to 760 samples and 12 hours of samples. When the history buffer is filled it is decimated by a factor of 2 and sampling continues. Samples are returned as a list of objects in reverse chronological order (newest first), using HTTP chunked transfer encoding.

### Query parameters

| Parameter | Type  | Description                                                                 |
|-----------|-------|-------------------------------------------------------------------------------|
| `seconds` | `u32` | Optional. Limit the response to samples with `age <= seconds`. If omitted, the full history buffer is returned. |

Example: `GET /api/history?seconds=3600` returns only samples from the last hour.

### Response `200 OK`

```jsonc
[
  {
    "age": 12,                 // seconds before the response snapshot time
    "current_temp_c": 181.9,
    "probe_temp_c": [144.5, null, null, null],
    "set_temp_c": 135.0,
    "probe_set_temp_c": [71.0, null, null, null],
    "fan_speed_pct": 60
  },
  // ...
]
```

`400 Bad Request` if `seconds` is present but not a valid non-negative integer.

---

## GET /api/raw

Unconverted, unfiltered values from the most recent ADC samples, intended for calibration and debugging. Values are not averaged or calibrated.

`adc_channels` are the seven 12-bit channels of the most recent valid front-panel ADC frame, in frame order. Channel assignment depends on the hardware model:

| Channel | Gravity 560 / 800 / 1150 | Gravity XT    |
|---------|--------------------------|---------------|
| 0       | Buttons                  | Buttons       |
| 1       | Probe 1                  | Probe 4       |
| 2       | Probe 2                  | Probe 3       |
| 3       | Probe 3                  | Door switches |
| 4       | Probe 4                  | Probe 2       |
| 5       | Board NTC                | Board NTC     |
| 6       | Unused                   | Probe 1       |

Probe channels read `4080` (`0xff0`) or higher when the probe is unplugged.

`thermocouple` is the most recent signed 24-bit thermocouple ADC sample, before cold junction compensation and calibration.

### Response `200 OK`

```jsonc
{
  "adc_channels": [4095, 1873, 4092, 4092, 4092, 2051, 0], // null until the first frame is received
  "thermocouple": 34567                                     // null before the first sample, or after a read error
}
```

---

## POST /api/ota

Endpoint for Over-The-Air firmware uploads. On a successful upload the firmware will reboot into the new firmware image. The body of the request is the OTA firmware image as raw bytes (`Content-Type: application/octet-stream`). The `ota.sh` script should be used to produce the OTA firmware image, this works by extracting the firmware flash sector using `espflash save-image` and appending a SHA-256 digest to the end.

>>> [!note] Note:
Only one OTA firmware upload can be active at a time. If a second upload is attempted while there is already one in progress a 409 Conflict status code is returned.

### Response

| Status                     | Meaning                                                        |
|-----------------------------|------------------------------------------------------------------|
| `200 OK`                    | Firmware updated, device will reboot and reconnect shortly |
| `400 Bad Request`            | Image too small or large, bad firmware magic bytes, SHA mismatch, or read error |
| `409 Conflict`               | An OTA update is already in progress, or current firmware isn't confirmed yet |
| `500 Internal Server Error`  | Flash/bootloader error                                          |

## POST /api/reboot

Reboots the device unconditionally. Does not require any payload, an empty POST request will initiate a reboot.

### Response

`200 OK`, `"Rebooting"`. The device resets ~500ms after the response is sent.

## POST /api/pid (710)

Same body and units as MQTT `set/pid` (contract.md):
`{"id":"t1","value":{"mode":"pid","kp":3,"ki":0.35,"kd":5}}` (any subset of gains).
Answers `200` with the ack JSON `{"id":"t1","ok":true}`, or `400` with
`{"id":"t1","ok":false,"error":"gain out of range"}`.

## POST /api/broker (710, `--features ble`)

Sets the MQTT broker, saved to flash:
`{"host":"homeassistant.local","port":1883,"user":"smoker","password":"..."}` (`port`
defaults to 1883; `user`/`password` optional). Same rule as BLE setup: only within
5 minutes of a Connect hold on the smoker, else `403 hold Connect on the smoker (PAIR)
first`. `400` for a bad host (IPv4 address or `.local` mDNS name); `200 applied` on
success. The password travels in plain text on the LAN, as it does to the broker.

On `electric_710` (`--features ble`), `POST /api/config`, `POST /api/ota`, and
`POST /api/reboot` also require the 5-minute Connect-hold pairing window (`403`),
and `/api/ota` and `/api/reboot` refuse while the smoker is powered on (`409`).
