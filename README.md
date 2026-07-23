<h1>FreeFall 800</h1>
Open source and stand alone firmware for MasterBuilt Gravity 800 charcoal smoker/grill.

[[_TOC_]]

This firmware replaces the factory firmware on the Gravity 800 smoker controller. The goal is to provide all the same kind of control functionality, without dependence on closed-source software or cloud services.

>>> [!caution] Caution - Pre-Alpha Firmware
So far this project has mainly just been hacked together as a proof of concept. This shouldn't even be considered Alpha firmware:

1. No thought has been put into security or authentication.
2. Do not expose this device to the internet. Even outside the lack of authentication, I cannot promise it is safe in any other way.
3. No guarantee this will not break your hardware. It seems to work, and match the factory behavior... mostly, but there could be bugs that affect hardware.
>>>

The MasterBuilt Gravity 800 controller uses an ESP32-WROOM-32UE as its primary MCU. The control board exposes an easily accessible UART programming header, and neither the MCU nor the factory firmware enable any flash-read or secure-boot protection — so we are free to load our own firmware. You just need the right firmware, and that is **FreeFall 800**.

## Feature Status
### Implemented
- [x] Measures smoke/grill chamber thermocouple and temperature probes
- [x] PID control of blower fan
- [x] Front panel UI supports:
  - Displaying current temperatures and timers
  - Control target temperature
  - Setting timer
  - Setting target probe temperatures
  - Audible alarm
- [x] Serves web-app with full device control configuration
  - Logging and plotting measured and set temperatures and fan speed
  - Control all set temperatures and timer
  - Configure PID gains, enable/disable lid switch, WiFi settings
- [x] Compatable NVS storage format with factory firmware.
- [x] Load calibration values from factory firmware when first loaded
- [x] Thermocouple and thermistor calibration, exposed in API, UI, and stored in NVS.
- [x] OTA firmware upgrading
- [x] Download temperature history
- [x] Support for access point WiFi mode, for initial setup or standalone operation
- [x] Enable mDNS to simplify connecting to device

### To Do
- [ ] Interface refinements
- [ ] Calibration interface
   - Partially implemented, can manually enter calibration values, no helper UI.
- [ ] Improve Wifi configuration UI. Provide list of available networks to select from.

## Building
Currently, there are no binary releases of **FreeFall 800** firmware, you will need to build the firmware from source. To build **FreeFall 800** do the following:

1. Install Rust via [rustup](https://rustup.rs/) (this provides `cargo`).
2. Install espup toolchain installer:
   ```bash
   cargo install espup --locked
   ```
3. Install the Espressif Rust toolchain:
   ```bash
   espup install
   ```
4. Source additional environment variables:
   ```bash
   source ~/export-esp.sh
   ```
5. Build firmware:
   >>> [!important]
   You must set default WiFi settings in environment right now, as there is no method to do initial network configuration.
   >>>
   ```bash
   export DEFAULT_SSID=<SSID>
   export DEFAULT_PASSWORD=<WPA Password>
   cargo build --release
   ```

## Flashing Firmware

To flash the FreeFall 800 firmware onto the controller you will need a [3.3 volt USB-Serial adapter](https://www.sparkfun.com/sparkfun-ftdi-basic-breakout-3-3v.html).

>>> [!warning]
Using a 5V or other voltage serial adapter could damange your controller. Some adapters are configurable, make sure you are using 3.3 volts.
>>>

The programming header is located on the back of the controller board with the following pinout:
1. `RXD` - USART RX
2. `TXD` - USART TX
3. `BOOT` - Boot/Flash Mode, IO0 - Pull low for boot loader
4. `GND`
5. `+3.3V`

Connect `RXD`, `TXD` and `GND` to your USB-Serial adapter. You can connect `BOOT` directly to ground if you just want to program the controller, if you want serial debug while firmware is running, connect to `GND` with a switch.

![Programming Setup](doc/programming_setup.png)


>>> [!warning] Warning - Always back Up Your Firmware
This is pre-alpha firmware. There are likely bugs, it very well may corrupt NVS storage used to hold calibration values, tuning paramters, and keys. If you don't save a flash dump, you will not be able to restore factory firmware in case of failure.
>>>

1. Install espflash:
   ```bash
   cargo install espflash --locked
   ```
2. Back up current firmware:
   ```bash
   espflash read-flash --port /dev/ttyUSB0 --baud 115200 --chip esp32 0 0x800000 firmware_dump.bin
   ```
3. Tie "Boot Mode" pin (pin 4) on programming header to ground, and power up the controller. Screen should stay blank.
4. Load firmware:
   ```bash
   cargo run --release
   ```
5. Release the `boot` pin, and power controller off and back on. You should see the firmware booting in the console. You can now unplug programming header and device should run on its own.

## Restoring Factory Firmware
If you would like to put the factory firmware back on your controller, run the following using the `firmware_dump.bin` image captured in step 2 of [Flashing Firmware](#flashing-firmware):
```bash
espflash write-bin --port /dev/ttyUSB0 --baud 115200 --chip esp32 0 firmware_dump.bin
```

## Architecture

### Tasks
FreeFall 800 firmware makes heavy use of the embassy async tasks for separation of components. This diagram shows the overall structure of the project with the communication channels between them:

```plantuml
::include{file=doc/tasks.puml}
```

### UI Interface State Machine
The front panel UI roughly follows the state machine shown below. There are some implementation details that are not shown, just to make the diagram readable:

```plantuml
::include{file=doc/front_panel_ui.puml}
```


## License
Licensed under the GNU General Public License v3.0 — see [LICENSE](LICENSE).

## AI Use
LLMs have been used in the development of this repository and reverse engineering of the original controller. However, most code was human-developed, and all AI-generated code has been fully reviewed, if not modified, by a human.

AI-developed contributions are not disallowed, but there **MUST** be a person behind the AI who takes responsibility for the code.