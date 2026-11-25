# FreeFall 710 (Masterbuilt 710 WiFi Digital Electric Smoker)

Port of FreeFall to the Masterbuilt 710 electric smoker. Build with
`FREEFALL_MODEL=electric_710`. The model is registered but the build stops with a
`compile_error!` in `src/startup.rs` until the pin map below is verified.

## Hardware (from FCC internal photos, to be confirmed on a real unit)

| | |
|---|---|
| Retail SKU | `MB20070924` (the project's unit) |
| Stock model string | `E:S:W710:1:D` |
| Stock firmware | `16101401`, software `3.2.00` |
| Display/controller board | `ZH-PCB-332301-C-V04`, 2023-06-21 |
| Power board | `ZH-PCB-332301-P-V03`, 2023-06-21 (mounted at the back of the cabinet) |
| MCU | ESP32-WROOM-32U, the only processor on the board. External antenna on U.FL (J39) |
| LCD driver | GS1621 (HT1621/CS1621 family, same as the Gravity boards) |
| Probe jacks | 4 x 3.5 mm |
| Heater switch | RY1, single-pole mechanical relay on the power board. On/off only |
| Board link | 4-pin CON1 (power board) to display board: supply, GND, relay drive, one unknown |
| Programming header | 5-pin by R22. Square pad (pin 1) labelled `txd`, pin 2 likely `rxd`. Others unknown |

### Differences from the Gravity boards

* Heat comes from an electric element through a relay, not charcoal and a fan.
  `src/heater.rs` replaces the fan's PID loop.
* The header order differs: Gravity pin 1 is RX, here pin 1 is `txd`.
* The chamber sensor is probably a thermistor, not a thermocouple (the stock
  error 1 is "temperature probe open"). Unconfirmed.
* The stock firmware reports `doorOpn`, so there is a door switch somewhere.

## Pin map (UNVERIFIED, fill in from the firmware dump and continuity checks)

| Function | ESP32 GPIO | Source |
|---|---|---|
| UART0 TX / RX | 1 / 3 | module pins 35 / 34 (fixed) |
| Boot | 0 | module pin 25 (fixed) |
| Heater relay drive | ? | |
| Relay drive polarity | ? (active high assumed) | |
| Door switch | ? | |
| LCD CS / WR / DATA | ? / ? / ? | |
| LCD backlight | ? | |
| Encoder A / B / push | ? / ? / ? | |
| Buttons (4) | ? | Gravity muxes them into the UART ADC |
| Buzzer | ? | |
| Chamber sensor | ? | |
| Probe jacks 1-4 | ? | |

## Bring-up plan

1. Back up the stock flash before anything else:
   `espflash read-flash --port <port> 0 0x400000 stock_710.bin` (check the flash
   size first). Keep it: it is the only way back to stock.
2. Check whether flash encryption or secure boot is on (`espflash board-info`,
   eFuse summary). The Gravity boards had neither.
3. Map pins from the dump (GPIO matrix setup in the app image) plus continuity
   checks on the board. Fill in the table above.
4. With the display board on the bench, powered at 3.3 V and **disconnected from
   the power board**, bring up display, encoder, buttons and sensors.
5. Only then connect the power board and enable `heater.rs`, with someone
   watching and a thermometer in the cabinet.

## Safety requirements for heater control

Implemented and tested in `src/heater.rs` (`HeaterLogic`):

* Relay off unless powered on, with a setpoint and a fresh, finite chamber reading.
* Setpoint clamped to the stock range, 100 to 275 F.
* Over-temperature trip at ~300 F: immediate, latched until power off.
* Reading lost or stale (>10 s) while heating: immediate trip, latched.
* Door open: heat off immediately.
* Runaway: 20 minutes of continuous heating, more than 15 C below the setpoint,
  with less than 5 C rise: trip, latched.
* Regulation switches the relay at most every 30 s to spare its contacts. Trips
  ignore this.
* Panic handler opens the relay (`HeaterRelay::force_off`), as it stops the fan
  on the Gravity.

Still to do:

* Hardware watchdog so a hung task can't leave the relay closed.
* Confirm the element has a thermal cutoff. The relay is single-pole and can
  weld shut; firmware cannot protect against that. If there is none, fit one
  (~150 C / 300 F) in series with the element.

## Local MQTT (planned)

The stock firmware only talks to AWS IoT. FreeFall 710 will publish the same
topics as the interim cloud bridge (`mb_mqtt_bridge.py`), so clients don't
change when the cloud is cut out:

`masterbuilt/710/{status,state,temp,target,heating,power,door,timer/current,timer/target,rssi,errors,unit}`
