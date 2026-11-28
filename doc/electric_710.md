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
| Programming header | 5-pin by R22. Silkscreen left to right: `3.3v`, `gnd`, `boot`, `txd`, `txd` (square pad). Pin 3 `boot` is IO0 (user-verified 2026-11-26): jumper it to `gnd` at power-up for download mode. Pin 4 (round `txd`) is ESP32 U0TXD, pin 5 (square) is U0RXD (verified with a clean stock boot log at 115200). EN is not on the header |

### Differences from the Gravity boards

* Heat comes from an electric element through a relay, not charcoal and a fan.
  `src/heater.rs` replaces the fan's PID loop.
* The header is the Gravity order mirrored: 3V3, GND, BOOT, TXD, RXD (square pad).
* The chamber sensor is probably a thermistor, not a thermocouple (the stock
  error 1 is "temperature probe open"). Unconfirmed.
* The stock firmware reports `doorOpn`, so there is a door switch somewhere.

## Pin map (UNVERIFIED, fill in from the firmware dump and continuity checks)

The "Gravity 560/800/1150" column is the starting hypothesis: same vendor, same
GS1621 LCD driver, same board family. Taken from `src/startup.rs`. Check each one
against the dump, not just the photos.

Sources: the stock boot log's `gpio_config()` lines (`backup/stock_boot_log.raw`) and
Ghidra on the running app (ota_0, build `b6c29bb`, ESP-IDF v4.2; scripts in `re/scripts/`).
"Proven" means read directly from the decompiled driver code.

| Function | 710 GPIO | Evidence | Confidence |
|---|---|---|---|
| UART0 TX / RX | 1 / 3 | header pins 4 / 5 | verified |
| Boot (IO0) | 0 | header pin 3 | verified |
| LCD GS1621 **CS** | **4** | `FUN_400df70c`: CS low, ID `100`, cmd, CS high | proven |
| LCD GS1621 **WR** | **16** | `FUN_400df6bc`: WR low, set DATA, WR high (MSB first) | proven |
| LCD GS1621 **DATA** | **17** | same | proven |
| LCD init | | cmds `52 30 00 0A 02 06` (bias 1/3 4-COM, RC osc, sys on, WDT off, LCD on) | proven |
| LCD clock | ≤150 kHz | 1 MHz (the Gravity setting) leaves the glass blank at 3.3 V; 100 kHz works. Bench 2026-11-27 | confirmed |
| Heater relay drive | **14**, active high | Code: set from status bit `0x400` every tick (`FUN_400e1cac`). Board: 100 kΩ from IO14 to GND (transistor base pull-down), no direct path to the cables. Drive GPIO14 low first thing at startup (JTAG MTMS, can glitch at reset) | strong (code + meter, 2026-11-27); confirm: Saleae on IO14 goes high with the relay click |
| LCD backlight | **13**, active low | In the LCD `gpio_config` group. Stock sets it high (off) at boot. Bench 2026-11-27: driving it low lights the backlight | confirmed |
| Spare output | **12** | configured output, never driven | proven |
| Door switch | **25** | input, no pull; high = open | confirmed installed 2026-11-27 |
| Encoder A / B | **18 / 19** | input, pull-up, falling-edge IRQ, ISR handlers attached (`FUN_400deea0`) | proven |
| Encoder push or button | **5** | input, no pull | likely |
| Buzzer | **26 + 27** | LEDC ch2/ch3, timer 1, 4 kHz, 14-bit, start at 0 % (`FUN_400df7fc`) | likely |
| Co-processor UART | **33** (RX only) | UART1, 9600 baud, 2 KB buffer, tag `UartAd` (`FUN_400d71d8`) | proven |
| Analog input? | **36** (SENSOR_VP) | touched at init with 33 | guess |
| Chamber sensor, probes 1-4 | via UART1 on 33 | chamber read 62 F installed (2026-11-27); probes untested (none on hand) | chamber confirmed |

**Co-processor: yes.** The app reads a 9600-baud stream on GPIO33 (UART1, tag `UartAd`), like the Gravity's UART ADC on GPIO32. Earlier note, kept for reference: On the Gravity boards a second chip
reads the probes and buttons and streams them to the ESP32 over UART (`src/adc.rs`).
The FCC photos of the 710 seemed to show the ESP32 as the only processor. Check the
real board for a small SOP/QFN chip near the probe jacks. If there is one, the
probes and buttons reuse `adc.rs`. If not, they're on the ESP32's own ADC pins.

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

## Temperature input (from Ghidra, 2026-11-27)

Same protocol as the Gravity UART ADC; FreeFall's `src/adc.rs` `parse_adc_data()` applies.

* UART1 RX on GPIO33, 9600 8N1. 16-byte frame: `0xE1`, seven big-endian u16
  channels, then a checksum = sum of bytes 0-14 mod 256 (`FUN_400d7004`).
* Channel map (`FUN_400e2214`, `FUN_400e09f0`):
  * ch0: buttons, resistor ladder, 7 codes (1, 2, 4, 8, 6, 0x10, 0x11)
  * ch1-ch4: meat probes 4..1 (reversed). Unplugged if raw > threshold, shorted if < 10
  * ch5: chamber sensor. Stock drops min/max of 10 samples, then an 8-sample average
  * ch6: unused by the stock app
* Conversion (`FUN_400e0be4`): 201-entry table, index = whole °C from 0 to 200, raw
  12-bit, descending (NTC). Raw > 4080 = open. Table in `re/thermistor_table_710.json`.
  Beta fit: R25/R_pullup = 10.6, Beta ≈ 4245 K (about 16 counts rms, ~0.5 °C at
  smoking temperatures), e.g. 100k NTC with a 10k pull-up. Plan: ship the table
  and interpolate between entries (stock only reports whole °C).
* Door (GPIO25): stock samples it into a 16-bit shift register each tick and only
  changes state on 16 identical readings.

## Port status (2026-11-27)

`FREEFALL_MODEL=electric_710 cargo build --release` builds clean. Not flashed yet.

Done (from the stock firmware, see the tables above):
* Pins wired in `src/startup.rs`: LCD 16/17/4 + backlight 13, encoder 18/19, door 25,
  panel UART RX 33, buzzer 26, heater relay 14.
* `src/electric_710.rs` (unit tested in the sim suite): stock NTC table with
  interpolation, open/short limits, button ladder, probe and chamber channels, LCD
  font, cell placement, icon bits, HT1621 frame.
* `src/adc.rs`: 710 button bands, probe order 4..1, probes and chamber through the
  stock table; chamber (drop min/max of 10, average) published as the grill
  temperature (`THERMOCOUPLE_VALUE`) and stamped for the heater (`heater::CHAMBER_SAMPLE`).
* LCD: reuses the Gravity 800 UI and display driver with 710 branches: 16-byte
  buffer and stock-format frame, characters from the stock font, active-high
  backlight. Icons are left off until their meanings are mapped.
* Heater: `heater::heater_task` runs `HeaterLogic` every second. GPIO14 is claimed
  and driven low first thing in `run()`, and the panic handler forces it off.
  **The relay output is disabled unless built with `FREEFALL_HEATER_ENABLE=1`**;
  without it the task logs what it would do and the pin stays low.

Provisional, to confirm on the bench:
* Keys, confirmed on the bench 2026-11-27 with diagnostic mode (raw ch0 at rest 4094):

  | Code | Key | ch0 raw |
  |---|---|---|
  | 0x01 | Left (Temp) | 1300–2000 band |
  | 0x02 | Right (Timer) | 3500–3911 band |
  | 0x04 | Up (Probe) | ~3056 |
  | 0x08 | Down (Connect) | 158–500 band |
  | 0x10 | Center (Power) | 820–1200 band |

  `adc.rs` maps them to the Gravity buttons: Temp, Timer, Probe, Connect, Enter (= Power).
* Knob (encoder 18/19): clockwise = Up (+1 per detent), clean single counts. Bench 2026-11-27.
* Diagnostic mode (`src/diag_710.rs`): press one key 3x within 2 s. Knob pages
  KEY / CHMB / PRB1-4 / DOOR / KNOB / VER. 3x again or 2 min idle to leave.
* Door switch polarity: high = open, confirmed installed (2026-11-27).
* Encoder direction; whether GPIO5 is the knob push.
* Buzzer: stock drives 26 and 27; only 26 is used.

### Bring-up checklist (display board on the bench, power board disconnected)
1. Flash a heater-disabled build; keep `backup/stock_710_3.2.00.bin` to restore.
2. LCD: the temperature shows as digits in the right order and the font reads correctly.
3. Backlight turns on with the UI.
4. Each key and the knob: log shows the expected button, encoder counts the right way.
5. Probes: plug each into jacks 1-4, compare with a reference thermometer.
6. Chamber sensor: reading at room temperature is sane; unplugged reads as no reading.
7. Door switch open/closed in the log.
8. Only then: power board connected, `FREEFALL_HEATER_ENABLE=1`, supervised heat test
   with a thermometer in the cabinet, and the Saleae on IO14 to confirm the relay pin.
