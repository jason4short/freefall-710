> **This is a fork of [FreeFall 800](https://gitlab.com/prbs23/freefall_800) by prbs23**
> (GPL-3.0), adding support for the **Masterbuilt 710 WiFi electric smoker** on the
> `electric_710` branch: heater relay control with a tuned time-proportioning PID and
> safety trips, the 710's LCD, keys, knob and sensors, MQTT telemetry and commands
> (with Home Assistant discovery), BLE WiFi setup, a network watchdog and diagnostics.
> Build with `FREEFALL_MODEL=electric_710 cargo build --release --features ble`; see
> [`doc/electric_710.md`](doc/electric_710.md) and [`doc/contract.md`](doc/contract.md).
> The companion iOS app and tools live in
> [masterbuilt-710](https://github.com/jason4short/masterbuilt-710).
> All credit for FreeFall itself goes to prbs23 and its contributors; the original
> README follows.

<h1>FreeFall 800</h1>
Open source and stand alone firmware for MasterBuilt Gravity 800 and XT charcoal smoker/grills.

<p><img src="doc/web_app.png" alt="FreeFall 800 Web App" height="400" ></p>

[[_TOC_]]

This firmware replaces the factory firmware on the Gravity 800 or XT smoker controller. The goal is to provide all the same kind of control functionality, without dependence on closed-source software or cloud services.

>>> [!caution] Caution - Alpha Firmware
So far this project has mainly just been hacked together as a proof of concept. Expect that there will be bugs, you may need to touch the source code.

1. No thought has been put into security or authentication.
2. Do not expose this device to the internet. Even outside the lack of authentication, I cannot promise it is safe in any other way.
3. No guarantee this will not break your hardware. It seems to work, and match the factory behavior... mostly, but there could be bugs that affect hardware.
>>>

The MasterBuilt Gravity 800 controller uses an ESP32-WROOM-32UE as its primary MCU. The control board exposes an easily accessible UART programming header, and neither the MCU nor the factory firmware enable any flash-read or secure-boot protection — so we are free to load our own firmware. You just need the right firmware, and that is **FreeFall 800**.

Building **FreeFall 800** required reverse engineering the control board hardware. The fully control board design details are not included in this repository, but there is a full design walk through of the controller on the [prbs23 blog](https://www.prbs23.com/blog/) here: [Reverse Engineering the Gravity 800 Smoker Controller](https://www.prbs23.com/blog/posts/reverse-engineering-gravity-800/). You can also find a full reverse engineered KiCad schematic of the controller board in this repository: [prbs23/gravity-800-reverse-engineering](https://gitlab.com/prbs23/gravity-800-reverse-engineering)

>>> [!note] Compatibility
This firmware was originally developed for the Gravity 800 controller with hardware version `ZH-PCB-331802-C-V09` originally with factory firmware version `3.0.01`. It has since been tested on the following models and controller hardware versions:
- Gravity 560 with controller board hardware version `ZH-PCB-331802-C-V08`.
- Gravity 800 with controller board hardware version `ZH-PCB-331802-C-V09`.
- Gravity 800 with controller board hardware version `ZH-PCB-331802-C-V08`.
- Gravity 1150 with controller board hardware version `ZH-PCB-331802-C-V09`.
- Gravity XT with controller with hardware version `ZH-PCB-332303-C-V04`.

If you have a different board revision or firmware version it is possible there will be compatibility issues. If you run into problems or have success with different hardware or firmware revisions [open an issue](https://gitlab.com/prbs23/freefall_800/-/work_items) with details so this list can be updated.
>>>

## Features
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
- [x] [Home Assistant](https://www.home-assistant.io/) integration
  - Install the [prbs23/freefall_800_ha_integration](https://gitlab.com/prbs23/freefall_800_ha_integration) integration into your Home Assistant instance.
  - Provides basic control and monitoring of FreeFall 800 firmware.
- [x] Configurable temperature feedback, from thermocouple and/or any of the temperature probes.
- [x] Nameable temperature probes
- [x] [Android App](https://gitlab.com/prbs23/freefall_800_android) available for mobile notifications

### Future Improvements
Future features that are either being considered or are in development can be found under the [Feature Requests](https://gitlab.com/prbs23/freefall_800/-/work_items/views/1026528) work items.

## Requirements
To build, flash, and run FreeFall 800 you'll need:

- A computer running Linux, macOS, or Windows, with Rust installed (see [Building](#building)).
- The Gravity 800 controller board, accessible enough to reach its programming header.
- A [3.3 volt USB-Serial adapter](https://www.sparkfun.com/sparkfun-ftdi-basic-breakout-3-3v.html) and a few jumper wires — see [Flashing Firmware](#flashing-firmware).
- The controller connected to its normal power supply while flashing. The serial adapter only carries the UART and boot-select lines; it does not power the board.

## Building
Pre-built firmware images are available on the [release page](https://gitlab.com/prbs23/freefall_800/-/releases). However, if you want to build FreeFall 800 from source instead use the following:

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
   This builds an image for the Gravity 800 by defailt. To build for another model, set the `FREEFALL_MODEL` environment variable to one of the following supported hardware models:
   - `gravity_560` - Masterbuilt Gravity 560
   - `gravity_800` - Masterbuilt Gravity 800 (default)
   - `gravity_1150` - Masterbuilt Gravity 1150
   - `gravity_xt` - Masterbuilt Gravity XT

   ```bash
   FREEFALL_MODEL=gravity_1150 cargo build --release
   ```

   By default the HTTP API does not send any CORS headers, so browsers only allow the web app served by the device to access it. For development purposes it can help to serve the web app from another host, in that case set the `FREEFALL_CORS_ALLOW_ORIGIN` environment variable at build time to control the `Access-Control-Allow-Origin` CORS header.:
   ```bash
   FREEFALL_CORS_ALLOW_ORIGIN=http://localhost:8000 cargo build --release
   ```

   Development-only API endpoints are only compiled in when the `FREEFALL_DEV_API` environment variable is set to a non-empty value:
   ```bash
   FREEFALL_DEV_API=1 cargo build --release
   ```
   Development APIs:
   - `/api/panic` - Forces firmware panic

## Flashing Firmware

To flash the FreeFall 800 firmware onto the controller you will need a [3.3 volt USB-Serial adapter](https://www.sparkfun.com/sparkfun-ftdi-basic-breakout-3-3v.html).

>>> [!warning]
Using a 5V or other voltage serial adapter could damage your controller. Some adapters are configurable, make sure you are using 3.3 volts.
>>>

The programming header is located on the back of the controller board with the following pinout:
1. `RXD` - USART RX
2. `TXD` - USART TX
3. `BOOT` - Boot/Flash Mode, IO0 - Pull low for boot loader
4. `GND`
5. `+3.3V`

Connect `RXD`, `TXD` and `GND` to your USB-Serial adapter. You can connect `BOOT` directly to ground if you just want to program the controller, if you want serial debug while firmware is running, connect to `GND` with a switch.

The commands below use `/dev/ttyUSB0`, the typical Linux device name. On macOS look for `/dev/cu.usbserial-*`; on Windows use the `COMx` port shown in Device Manager.

### Gravity 560/800/1150 Controller
<p><img src="doc/programming_setup_800.png" alt="Programming Header for Gravity 800 controller" width="800" ></p>

### Gravity XT Controller
<p><img src="doc/programming_setup_xt.png" alt="Programming Header for Gravity XT controller" width="800" ></p>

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
3. Tie "Boot Mode" pin (pin 4) on programming header to ground, then power up the controller from its normal power supply (the serial adapter does not power the board). Screen should stay blank.
4. Load firmware:
   - If you built from source:
     ```bash
     cargo run --release
     ```
   - If you downloaded a pre-built `Firmware Image` from the [release page](https://gitlab.com/prbs23/freefall_800/-/releases):
     ```bash
     espflash flash --erase-parts otadata --monitor --chip esp32 --port /dev/ttyUSB0 freefall_fw_<MODEL>
     ```
5. Release the `boot` pin, and power controller off and back on. You should see the firmware booting in the console. You can now unplug programming header and device should run on its own.

## Connecting to WiFi
To use the web app to control your smoker, you must be connected to the same network. FreeFall 800 can either act as its own WiFi access point (Access Point mode), or it can connect to an existing WiFi network (Station mode).

### Access Point Mode
In Access Point mode the firmware creates its own WiFi network that you can connect your device to.

If no network has been configured — including nothing migrated from the factory firmware (see [NVS Migration](#non-volatile-storage-nvs-migration)) — the controller starts in Access Point mode with these defaults:

| **Model Defaults** | **SSID**                   | **Password**  | **IP Address**                      | **Hostname**                                      |
|--------------------|----------------------------|---------------|-------------------------------------|---------------------------------------------------|
| **Gravity 560**    | `freefall_560_XXXXXX`[^1]  | `Gravity560`  | [`192.168.4.1`](http://192.168.4.1) | [`freefall560.local`](http://freefall560.local)   |
| **Gravity 800**    | `freefall_800_XXXXXX`[^1]  | `Gravity800`  | [`192.168.4.1`](http://192.168.4.1) | [`freefall800.local`](http://freefall800.local)   |
| **Gravity 1150**   | `freefall_1150_XXXXXX`[^1] | `Gravity1150` | [`192.168.4.1`](http://192.168.4.1) | [`freefall1150.local`](http://freefall1150.local) |
| **Gravity XT**     | `freefall_xt_XXXXXX`[^1]   | `GravityXT`   | [`192.168.4.1`](http://192.168.4.1) | [`freefallxt.local`](http://freefallxt.local)   |

[^1]: Last 6 hex characters of SSID is are the lower 3 bytes of WiFi MAC address.

### Station Mode
When configured in Station mode, the device connects to a configured existing network. The IP address is assigned by the router over DHCP, but the controller still advertises an mDNS hostname: [`freefall800.local`](http://freefall800.local) by default, but this can be changed from the web app.

FreeFall 800 will attempt to connect to the configured network for 1 minute. If the connection fails (wrong password, incorrect SSID, etc.) it falls back to Access Point mode with the default parameters above. On the next power cycle it will try the configured network again, falling back to Access Point mode if it still can't connect.

### Connecting and Configuring
1. Connect your phone or computer to the device's network — its access point (SSID/password above) if this is a first-time setup, or your own WiFi if it's already in Station mode.
2. Navigate your browser to the configured mDNS hostname: by default [`freefall800.local`](http://freefall800.local).
3. Once connected, you can reconfigure the network (mode, SSID, hostname) as desired.
<p><img src="doc/network_configuration.png" alt="Network configuration options" width="800" ></p>

## OTA (Over-the-Air) Firmware Updates
Once FreeFall 800 is flashed and on your network, you can update it again without reconnecting the serial adapter.

### Building the OTA Image
The firmware image used for OTA firmware updates is formatted slightly differently than the full ELF binary used with directly flahsing the controller. Use the `ota.sh` script to build the firmware and package the image using the `espflash save-image` utility:
```bash
$ ./ota.sh
Building release firmware for gravity_800...
    Finished `release` profile [optimized + debuginfo] target(s) in 0.32s
Creating OTA image...
[2026-07-25T17:20:39Z INFO ] 🚀 A new version of espflash is available: v4.5.0
Chip type:         esp32
Merge:             false
Skip padding:      false
App/part. size:    970,720/2,097,152 bytes, 46.29%
[2026-07-25T17:20:39Z INFO ] Image successfully saved!
OTA image: target/xtensa-esp32-none-elf/release/freefall_fw_gravity_800.ota.bin (970752 bytes, SHA-256 appended)./ota.sh
```

To build for a different model, pass `--model=<model>` (or `-m <model>`), for example `./ota.sh --model=gravity_1150`, or set `FREEFALL_MODEL`.

### Updating from the Command Line
Once the OTA image is built, you can also use the `ota.sh` script to directly update firmware from the command line. Run `ota.sh` with the device's IP address or hostname, like:
```bash
$ ./ota.sh freefall800.local
Building release firmware for gravity_800...
   Compiling freefall_800_fw v0.1.0 (~/freefall_800)
    Finished `release` profile [optimized + debuginfo] target(s) in 23.26s
Creating OTA image...
Chip type:         esp32
Merge:             false
Skip padding:      false
App/part. size:    970,720/2,097,152 bytes, 46.29%
[2026-07-25T17:05:16Z INFO ] Image successfully saved!
OTA image: target/xtensa-esp32-none-elf/release/freefall_fw_gravity_800.ota.bin (970752 bytes, SHA-256 appended)
Uploading to http://freefall800.local/api/ota ...
Firmware updated, rebooting
Update accepted; the device is verifying and rebooting
```

### Updating from the Web App
If you already have a pre-built firmware image, such as one from the [release page](https://gitlab.com/prbs23/freefall_800/-/releases), you can update the FreeFall 800 firmware from the web app:
1. Open the web app and go to the Firmware configuration section.
2. Select  the `.ota.bin` OTA image file and click Upload.
3. Once the firmware is uploaded it will show "Verifying..." and then the device will reboot and the app will reload.

<p><img src="doc/ota_update.png" alt="Firmware update card in the web app" width="800" ></p>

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

## Troubleshooting
**espflash can't find the serial adapter, or "Permission denied" opening the port (Linux)**
Add your user to the `dialout` group (`sudo usermod -aG dialout $USER`, then log out and back in), or run espflash with `sudo`.

**espflash is able to find serial adapter, but fails to flash firmware**
Check that the `BOOT` pin isn't reaching ground before power is applied — recheck the connection and make sure it's tied low first, then power on.

**Can't reach `freefall800.local`**
mDNS resolution isn't reliable on every network. Windows machines may need [Bonjour](https://support.apple.com/kb/DL999) installed, and some routers block multicast between an AP-mode device and its clients. As a fallback, connect directly by IP — `192.168.4.1` in Access Point mode, or check your router's DHCP client list in Station mode.

**Device fell back to Access Point mode unexpectedly**
It couldn't connect to the configured network within 60 seconds. Reconnect to the device's AP network and check the WiFi settings in the web app — a wrong password or an out-of-range network are the usual causes.

**OTA update rejected with "current firmware not yet confirmed"**
The currently running firmware is still within its 30-second trial boot window (see [OTA Firmware Updates](#ota-over-the-air-firmware-updates)). Wait a few seconds and retry.

## Technical Notes

### Architecture

The implementation architecture of the FreeFall 800 firmware is documented in: [doc/arch.md](doc/arch.md)

### HTTP API
FreeFall 800 exposes a JSON HTTP API on port 80. This is used by the web app and external integrations (such as for [Home Assistant](https://gitlab.com/prbs23/freefall_800_ha_integration)). The full API documentation is in: [doc/api.md](doc/api.md)

### FreeFall Simulator

This repository includes a full simulation model for FreeFall 800 for both firmware and hardware. It provides both an interactive simulator for development, as well as a platform to write unit and integration tests against. The simulation environment is documented in: [sim/README.md](sim/README.md)

### Testing Changes

#### Interactive

For interactive testing during development, run the interactive simulator with `cargo sim`. The simulation server exposes a virtual hardware interface on port `8800` by default, and the simulation tunneled web app on port `8080`.

By default the simulator runs for the `gravity_800` model, but this can be controlled with the `FREEFALL_MODEL=` environment variable. To run the Gravity XT interactive simulation use: `FREEFALL_MODEL=gravity_xt cargo sim`

#### Automated Testing

FreeFall 800 has two sets of automated tests. Firmware tests, both integration and unit, can be run using the `cargo sim-test` alias. Some of the firmware tests are specific to the compiled hardware model, and so for full coverage sim `cargo sim-test` must be run with all values of `FREEFALL_MODEL`.

In addition to the firmware unit tests, there are also a set of front end tests for the web app, run through node. These tests are run using `node --test 'src/html/tests/*.test.cjs'`

On each push, CI will both run the node tests as well as simulation tests on all supported models, so make sure they all pass before making a merge request. Additionally `cargo fmt` and `cargo clippy` are run and must be clean for all firmware models.

## Reporting Issues
Found a bug, or have hardware that behaves differently than described here? Please open an issue on the [GitLab issue tracker](https://gitlab.com/prbs23/freefall_800/-/work_items).

## License
Licensed under the GNU General Public License v3.0 — see [LICENSE](LICENSE).

## AI Use
LLMs have been used in the development of this repository and reverse engineering of the original controller. However, most code was human-developed, and all AI-generated code has been fully reviewed, if not modified, by a human.

AI-developed contributions are not disallowed, but there **MUST** be a person behind the AI who takes responsibility for the code.
