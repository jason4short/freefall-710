<h1>FreeFall 800</h1>
Open source and stand alone firmware for MasterBuilt Gravity 800 charcoal smoker/grill.

<p><img src="doc/web_app.png" alt="FreeFall 800 Web App" height="400" ></p>

[[_TOC_]]

This firmware replaces the factory firmware on the Gravity 800 smoker controller. The goal is to provide all the same kind of control functionality, without dependence on closed-source software or cloud services.

>>> [!caution] Caution - Alpha Firmware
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
   ```bash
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

<p><img src="doc/programming_setup.png" alt="Programming Setup" width="800" ></p>

>>> [!warning] Warning - Always back Up Your Firmware
This is alpha firmware. There are likely bugs, it very well may corrupt NVS storage used to hold calibration values, tuning paramters, and keys. If you don't save a flash dump, you will not be able to restore factory firmware in case of failure.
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

## Connecting to WiFi
To use the web app to control your smoker, you must be connected to the same network. FreeFall 800 can either act as its own WiFi access point (Access Point mode), or it can connect to an existing WiFi network (Station mode).

### Access Point Mode
In Access Point mode the firmware creates its own WiFi network that you can connect your device to.

If no network has been configured — including nothing migrated from the factory firmware (see [NVS Migration](#non-volatile-storage-nvs-migration)) — the controller starts in Access Point mode with these defaults:

|              |                                                                 |
|--------------|-----------------------------------------------------------------|
|**SSID**      |`freefall_800_XXXXXX` (where Xs are lower 3 bytes of MAC address)|
|**Password**  |`Gravity800`                                                     |
|**IP Address**|[`192.168.4.1`](http://192.168.4.1)                              |
|**Hostname**  |[`freefall800.local`](http://freefall800.local)                  |

### Station Mode
When configured in Station mode, the device connects to a configured existing network. The IP address is assigned by the router over DHCP, but the controller still advertises an mDNS hostname: [`freefall800.local`](http://freefall800.local) by default, but this can be changed from the web app.

FreeFall 800 will attempt to connect to the configured network for 1 minute. If the connection fails (wrong password, incorrect SSID, etc.) it falls back to Access Point mode with the default parameters above. On the next power cycle it will try the configured network again, falling back to Access Point mode if it still can't connect.

### Connecting and Configuring
1. Connect your phone or computer to the device's network — its access point (SSID/password above) if this is a first-time setup, or your own WiFi if it's already in Station mode.
2. Navigate your browser to the configured mDNS hostname: by default [`freefall800.local`](http://freefall800.local).
3. Once connected, you can reconfigure the network (mode, SSID, hostname) as desired.
<p><img src="doc/network_configuration.png" alt="Network configuration options" width="800" ></p>

## Non-Volatile Storage (NVS) Migration
FreeFall 800 keeps its configuration and calibration values in its own NVS namespace (`freefall`), separate from the factory firmware's namespace (`storage`), so flashing FreeFall 800 should not overwrite anything the factory firmware stores.

The first time FreeFall 800 boots on a controller (`freefall` namespace does not exist) it will attempt to migrate the following values out of the factory firmware's `storage` namespace, if present:

- Last connected WiFi SSID and password
- Thermocouple offset calibration
- Temperature probe offset calibration

If your controller was previously connected to your network before flashing FreeFall 800, existing connection information should be migrated and it should automatically connect to your network.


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