# 710 front panel: UX changes from the panel model

Spec source: `masterBuilt/tools/panel_model.html`, an HTML/JS port of this firmware's
UI, device-state and heater code, used to try UI changes without flashing. Every
decision below is a default-on `FIX` toggle there. Open the model to see the behavior.
This file lists what has to change in the firmware. Settled 2026-11-28.

## Status

Implemented 2026-11-28, not yet flashed: panel logic in `src/panel_710.rs` (pure, 21 sim
tests), tasks in `src/ui/electric_710.rs`, plus `heater.rs` (A5), `device_state.rs`
(A6, P2, P3), `nvs.rs` (`last_set` key), `device_config.rs` (saves it), `control.rs`
(K5), `adc.rs` (no swallow, no Connect-press window) and `startup.rs` (no diag task,
loads `last_set`). D8 (rounding) was left as is: readings still truncate.

## Approach

The 710 now behaves very differently from the Gravity panel it borrowed
(`ui/gravity_800/`): no fire screen, knob-direct setpoints, probe cycling, sticky pages,
phrase messages, icons. Spreading `cfg(model = "electric_710")` through the shared
state machine would make it unreadable for both models. **Fork it:** add
`ui/electric_710/{state,render,display}.rs`, keep `bus.rs` and `electric_710.rs`
(font, `place`, `ICONS`), and route the 710 to the fork in `ui.rs`. The Gravity code
stays untouched. Port the model's handlers one to one, and move its scenarios into
`ui/electric_710/state/tests.rs` (sim test suite).

## Display

| # | Change | Where today | Notes |
|---|---|---|---|
| D1 | **No fire screen.** The readout stays up the whole time the smoker is on. Remove the idle→fire switch, `Fire` and the first-press swallow. | `display.rs display_task`, `adc.rs swallow_press`, `diag_710::display_asleep/wake` | Keep `risingFire` (below) for animations. |
| D2 | **Off = dark**: blank frame, backlight off. | `display_task` (was `FireLevel::Embers`) | |
| D3 | **Plug-in boot animation**: rising fire 5 s, ` 710` 2 s, fire 3 s, then dark. Any key or knob turn skips it, and that input does nothing else. | `display_task` `boot_animation`, `electric_710::boot_frame` | Port `Fire.risingFire()` from the model: flames spawn on the bottom bar and climb six levels (bottom bar, lower segment, middle bar, upper segment, top bar, icon above), 120 ms per step, ~45 % spawn per cell per frame, most burn out before the top. |
| D4 | **Power-on animation**: same sequence as D3, then the readout. Starts with a 120 ms beep. Skippable. | new | Plays on any off→on, button or app. |
| D5 | **Icons**: light TIME, TEMP, MP1–4, colon, heat, phone. Never the ↻ icon. | `to_byte_vec` (710 drops all icons) | Map (bit k, 0-based → icon): 0 colon, 1 ↻ (both seen on the glass), 2 TIME, 3 TEMP, 4–7 MP1–4 (**confirmed on the glass** 2026-11-28), 8 heat (**confirmed**, stock `FUN_400dfca4(…, 9)`), 9 phone (assumed). |
| D6 | **Heat icon** = relay on. | new | Stock lit it for "heating enabled"; we chose relay. |
| D7 | **Phone icon**: steady when MQTT is connected, slow blink after **5 min** disconnected (short drops ignored), fast blink during the BLE setup window. | new | |
| D8 | **Round, don't truncate**, readings. Low priority; we accepted 69. | `render.rs` `as i16` | Optional. |

## Pages and keys

Keys: Left = Temp, Right = Timer, Up = Probe, Down = Connect, Center = Power.

| # | Change | Notes |
|---|---|---|
| K1 | **Auto-cycle off.** The 710 panel has no auto-cycle; `display_auto_cycle` also defaults to `false` on the 710. | The stored flag is ignored by the 710 panel. |
| K2 | **Chamber page alternates** reading 5 s (TEMP steady) / setpoint 2 s (TEMP blinking), or ` OFF` if no setpoint. | |
| K3 | **Knob on the chamber page sets the setpoint directly.** The first detent shows the setpoint, or the remembered/default value if none is set. Saves **2 s after the last detent**; Power or Temp saves at once. Below the minimum → ` OFF`; saving OFF clears the setpoint. | Replaces the Temp editor. |
| K4 | **Knob steps 1 / 5 / 10°** by detent interval: ≥150 ms / 55–149 ms / <55 ms. 5 and 10 snap to multiples. | `ui.rs temp_increment`; also used for probe targets. |
| K5 | **Setpoint range 100–275 °F** (38–135 °C) in the UI *and* HTTP/MQTT, matching what `heater.rs` obeys. | `ui.rs set_temp_range`, `control.rs SET_TEMP_RANGE_C` + MQTT command path. Today 400 is accepted and silently clamped to 275. |
| K6 | **Temp key**: on a probe or timer page → chamber page. On the chamber page → flash the setpoint for 2 s; with no setpoint, resume the last one (and flash it). | |
| K7 | **Probe key cycles views**: first press → first plugged probe; then 1→2→3→4→1 whether plugged or not. Unplugged = ` -- `. MPn lit. | No editor on the Probe key. |
| K8 | **Knob on a probe page edits that probe's target** (MPn blinks). Saves after **5 s** or on a Probe press, and stays on that probe. Below 100 °F → ` OFF` = clear the target. Range **100–210 °F**. Nothing happens on an unplugged probe. | |
| K9 | **Probe page alternates** reading 5 s (MPn steady) / target 2 s (MPn blinking) when a target is set. | |
| K10 | **Sticky pages**: a probe page with a target and the timer page with a running timer stay up until a key changes the page. Other non-chamber pages return to the chamber page after 10 s idle. | |
| K11 | **Timer key** shows the timer page: H:MM remaining with the colon, or ` OFF`. **Knob edits** the duration in 1 / 5 / 15 min steps, saves 5 s after the last detent (or on Power/Timer). Below 0:01 → ` OFF` = clear the timer. | Fixes the "confirm 0:00 = instant alarm" bug. |
| K12 | **Remove fan pause.** Power tap no longer toggles `fan_pause` (`P --`). | 710 has no fan; the heater ignores it. |
| K13 | **Remove triple-press diag mode.** Don't spawn `diag_task`; drop the `DIAG_TEXT` override. | Keep `diag_710.rs` in the tree for bench builds if wanted. |

## Power and Connect

| # | Change | Notes |
|---|---|---|
| P1 | **One press of Power powers on** from off (no wake-only swallow). | Same as the app's power-on. |
| P2 | **Power-on heats to the remembered setpoint** (button or app). The default is **225 °F**. | Remote power-on still requires `LOCAL_ARMED`. Keep it, since power-on now means heat. |
| P3 | **Remember the last setpoint in NVS**: write on a confirmed setpoint (not per detent), read at boot, default 225 °F / 107.2 °C. Clearing to OFF doesn't overwrite it. | New NVS key next to the Wi-Fi/broker settings. Optionally publish it (`target/last`) so the app's picker matches. |
| P4 | **Holding Power** shows HOLD → FOR → OFF (1 s each), off at 3 s. Releasing early cancels with no message. A **tap** shows `HOLD` for the rest of one second. | |
| P5 | **Connect works like Power**: a tap shows `HOLD`; holding shows HOLD → TO → PAIR and at 3 s opens the 5 min BLE setup window (`ble.rs SETUP_WINDOW`), with the phone icon fast-blinking, **and restarts the network** (driver reset), the no-unplug fix for a dropout. | Today *any* Connect press opens the window, invisibly. Move `CONNECT_PRESSED_S` to the 3 s hold. Connect no longer clears values in editors. |

## Alarms and states

| # | Change | Notes |
|---|---|---|
| A1 | **Any key except Power, or a knob detent, silences an alarm** and does nothing else. The timer stays at 0:00 and the probe target stays set. A probe alarm re-arms below target − 5 °F; a timer alarm re-arms when a new timer is set. Power never touches alarms. | Today a Power tap sends `SetTime(None)` / `SetProbeTemp(None)`, throwing the setting away. |
| A2 | **Alarms fire while an editor is open.** | Today only `ui_on_state_idle` checks. |
| A3 | **Door open shows `DOOR`** (steady) in idle instead of the readout. | The glass has no door icon; render's `set_smoke` is a no-op on the 710. |
| A4 | **Heater faults blink a phrase**, one word per second, in place of the readout on every page until power-off: OverTemp `OVER TEMP`, SensorLost `OVEN SENS ERR`, NoTempRise `NO HEAT`. Faults outrank DOOR. | `render` has no fault path today; read `HEATER_STATUS.fault`. |
| A5 | **SensorLost debounce**: a missing chamber reading must last **5 s** before latching while the relay is on (the relay holds its state meanwhile). | `heater.rs step()`: today a single missing frame with the relay on latches. Add a `missing_since` field and tests. |
| A6 | **Probe target survives a dropout under 10 s.** | `device_state.rs` clears `probe_set_temp` on any `None` reading. |

## Outside the firmware (done)

* Alerts: first `notify/ntfy_watch.py` on the Mac (offline only while cooking, after 15 min);
  since 2026-11-29 Home Assistant automations on the Pi (app repo `homeassistant/automations.json`),
  and the Mac watcher is retired.

## Still open, not UI

* Wi-Fi dropouts that never recover (2026-11-28). Mitigated: BLE advertises only in the setup window, modem sleep with coex, driver reset on each failed connect, reboot after 5 failed connects while off, flash event log on MQTT `netlog`. Root cause still to confirm from `netlog`.
* Icon map verification (D5).
