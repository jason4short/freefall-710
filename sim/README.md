# Host simulation

Runs the firmware on the host, unmodified, in a simulated environment, by mocking
out the esp-rs HAL modules used by FreeFall 800. The tests live in the firmware
source (`../src`) and run with ordinary `cargo test` from this directory.

```sh
cd sim
cargo test                                # everything
cargo test -- --show-output               # with the firmware's log
ESP_LOG=trace cargo test -- --show-output # firmware log level, as on the target
```

Plain `cargo` commands must be run from this directory: its
`.cargo/config.toml` retargets the build from the ESP32 architecture to the host,
and cargo reads that file from the current directory, not from the manifest's.
From the repository root, use the `sim-test` alias defined in
`../.cargo/config.toml`, which passes that configuration explicitly and takes the
same arguments as `cargo test`.

## Layout

| Path           | What it is |
|----------------|------------|
| `Cargo.toml`   | The host-side twin of `../Cargo.toml`: builds the same firmware library (`../src/lib.rs`, with `../build.rs`), but with the `esp-*` dependencies pointing at `hal/`. Its tests are the `#[cfg(test)]` modules in `../src`. |
| `hal/`         | Stand-ins for `esp-hal`, `esp-radio`, `esp-storage`, `esp-rtos`, `esp-alloc` and `esp-println`. Each offers the part of the real API the firmware uses, plus a `sim` module for driving and observing it from the host. |
| `kernel/`      | `freefall_sim_kernel`, the simulation kernel: the executor and simulated clock the firmware and the testbench run on. It knows nothing about the firmware, the testbench, or Rust's test harness. |
| `tb/`          | `freefall_tb`, the testbench: models of the hardware around the firmware, one module per controller board plus the component models they share. See [Testbenches](#testbenches). |
| `interactive/` | `freefall_interactive`, the interactive simulator: the firmware running in real time on the testbench, with the controller's front panel and the device's own web app in a browser. See [Interactive mode](#interactive-mode). |
| `test/`        | `freefall_test`, the Rust test infrastructure: the `#[freefall_test::test]` attribute (in `test/macros`, since an attribute macro needs a proc-macro crate of its own) and the per-process isolation behind it. It knows nothing about the kernel or the testbench. |

```plantuml
@startuml
package "Firmware (../src)" as fwpkg {
  [firmware library] as fw
  component "~#[cfg(test)] code" as tests
}
package "sim/" as simpkg {
  [hal/ stand-ins] as hal
  [kernel/ simulation kernel] as kernel
  [tb/ testbench] as tb
  [test/ test infrastructure] as test
  [interactive/ simulator] as interactive
}
fw --> hal : esp-* APIs
tests --> fw : run()
tests --> kernel : Sim
tests --> tb : TestBench
tb --> kernel : register_task
tests --> test : test attribute
kernel --> hal : esp-rtos (time, task wake-ups)
tb --> hal : sim modules
interactive --> fw : run(), on_panic()
interactive --> kernel : Sim
interactive --> tb : TestBench
interactive --> hal : sim modules (log, radio)
@enduml
```

# Firmware Simulation Tests

Tests for FreeFall 800 firmware are marked with `#[freefall_test::test]`
instead of `#[test]`. The firmware keeps its state in statics, so each test
runs in a child process of its own; the `#[test]` the harness sees just
launches it and reports the outcome.

## Where tests go

Tests sit next to what they test:

* **System tests** (the whole firmware, exercised from the outside through
  the testbench) go in `../src/tests/`, one file per area. They do not belong
  to any one module, and they share the helpers in `../src/tests/mod.rs`,
  such as `setup_sim`.
* **Tests of one module** (a function, or a single firmware task) are a
  `#[cfg(test)] mod tests` child of that module. As a child it can use the
  module's private items, such as `adc::parse_adc_data`. While a module has
  only a test or two, the tests stay inline at the bottom of its file, as in
  `../src/adc.rs`. Once there are enough to swamp the file, move them to a
  file of their own: leave `#[cfg(test)] mod tests;` in `src/<module>.rs`
  and put the tests in `src/<module>/tests.rs`. It is still the same child
  module, so nothing else changes.

## Setting up a simulation

A test sets up a simulation in three steps, before one of the `run_*` functions
is called to start execution.

1. Create the `freefall_sim_kernel::Sim`: the simulation executor.
2. Construct the testbench on it
   (`tb::TestBench::new(&mut sim, PARTITION_CSV_PATH)`). The constructor
   initializes the models, programs the partition table onto the flash, and
   registers the models' tasks. The returned `TestBench` is the handle for
   interacting with the simulation at runtime.
3. Register the firmware entry point with `Sim::register_firmware`. For full
   firmware simulations this is the `startup::run()` entry point. For single
   task simulations this can be a closure that starts a task.
4. Run it with `Sim::run_for` or `Sim::run_until`.

For a system test, `tests::setup_sim` does steps 1-3:

```rust
#[freefall_test::test]
fn boots_and_keeps_running() {
    let (mut sim, _board) = setup_sim(Config::default());
    sim.run_for(Duration::from_secs(5));
    assert!(esp_println::sim::lines().iter().any(|l| l.contains("firmware initialized!")));
}
```

A single-task test does them itself, registering a closure that starts just
the task under test (from `../src/adc.rs`):

```rust
let mut sim = Sim::new(Config::default());
let mut board = tb::TestBench::new(&mut sim, PARTITION_CSV_PATH);
let peripherals = esp_hal::init(esp_hal::Config::default());
sim.register_firmware(|spawner| async move {
    spawner.spawn(adc_task(peripherals.UART1.into(), peripherals.GPIO32.into()).unwrap());
});
```

A unit test of a plain function needs no simulation at all; it still uses
`#[freefall_test::test]`, so that there is one way to write a test.

### Device configuration

`tests::write_device_config(&tb.flash, &config)` stores a `DeviceConfig` in
the flash's NVS partition, and `tests::read_device_config(&tb.flash)` reads
the stored one back (`None` if there is none). Both use the firmware's own NVS
code (`DeviceConfig::save_config`, and the load path `initialize` takes), run
on a copy of the flash through the `esp-storage` stand-in's detached driver.
They live with the firmware's tests rather than in `freefall_tb` because the
storage format belongs to the firmware, which the testbench cannot depend on.

Write before the first `run_*`: the firmware loads its configuration only at
boot, and once running it keeps its own view of the NVS pages. Reading works
at any time and leaves the flash unchanged.

## Simulation time

Time only advances when every simulation task is blocked, and then jumps
straight to the next timer, so a run covering hours takes milliseconds and
always plays out the same way.

A task that keeps re-waking itself never lets every task block. After
`Config::free_polls_per_instant` executor passes without all tasks blocking
(counted afresh at each `run_*` call), each further pass charges
`Config::busy_poll_time` of simulated time, and more than
`Config::busy_poll_limit` such passes before the tasks all block fails the run
as a busy loop: on the device that firmware would never let the CPU sleep.

# Interactive Simulator

The interactive simulation tool uses the same host simulation environment that
firmware tests use, but runs a server process which progresses the simulation
in real time. Full control over the testbench is exposed through the web app
served on port 8800 (by default), and the firmware's web server is proxied on
port 8080 (by default). This allows the user to interact with the simulation
as if it was actual running hardware.

```sh
cargo run -p freefall_interactive                        # testbench on :8800, web app on :8080
cargo run -p freefall_interactive -- --state grill.json --flash grill.bin   # keep everything between runs
cargo run -p freefall_interactive -- --network HomeNet:password
FREEFALL_MODEL=gravity_1150 cargo run -p freefall_interactive
FREEFALL_MODEL=gravity_xt cargo run -p freefall_interactive
```

![Interactive Simulator GUI](../doc/interactive_sim.png)

The testbench page shows the display and drives the buttons, knob, sensors and
switches; it also shows the outputs, the WiFi surroundings (networks can be put
in and out of range, added, and given the signal strength the device's scans
report), and the firmware's log. The device's web app
is on its own port, reached through a WiFi client on the device's access point,
or the router of the network it joined.

The thermocouple starts out following a fire the fan feeds, with 1.5 C of
noise (see [The fire and thermocouple noise](#the-fire-and-thermocouple-noise)).
Each sensor that can follow the fire (the thermocouple and the probes) has a
choice of source on the page: "static", held at the temperature typed in, or
"fire". Typing a temperature into a sensor following the fire moves the
fire there.

The simulation thread owns the firmware and the testbench, and keeps
simulated time level with the wall clock (times the speed chosen on the
page).

### Handling Resets

A simulation process can't be rebooted in place, so when the firmware resets
the chip (after a panic, a firmware update, or a reboot from the web app), the
interactive simulator serializes out the persistent simulator state and then
restarts the process. The persisted state (`interactive/src/state.rs`)
is the WiFi networks, the simulation speed, the log, and a flash dump. This is
a JSON file (`--state`), with the flash image as a separate file (`--flash`).
Both are also saved when the simulator is stopped with Ctrl-C, and a run
started with `--state` carries on from them.

### Front panels

Everything particular to a controller is its front panel, in
`interactive/src/boards/`: a list of widgets wired to that board's
testbench. Each widget kind is generic, a Rust type in
`interactive/src/widgets/` with a renderer of the same name in
`interactive/web/widgets/`:

| Kind           | What it is |
|----------------|------------|
| `segment_lcd`  | An SVG drawing of the panel whose segments are the elements of class `seg`, lit by `id`. The Gravity 800 board's is `boards/gravity_800_lcd.svg` (measured from the real display), its segments named as `../src/ui/gravity_800/display/lcd_segment_designer.py` names them, and lit by `DisplayState::lit_segments`, which reads the generated `SEGMENT_TABLE`. |
| `tft`          | A pixel display. Its state carries only a version number; when that changes the page loads the image again, as a PNG from `/data/<id>`, which a widget's `data()` supplies. The Gravity XT's shows `TestBench::screen`. |
| `buttons`      | Push buttons, one held at a time. |
| `knob`         | A rotary knob; each turn carries how fast it was turned. |
| `switches`     | On/off switches the board senses, such as the lid switch. |
| `temperatures` | Temperature sensors, optionally pluggable, optionally with a choice of source (the board names the sources). |
| `outputs`      | On/off levels, fractions (fan) and tones (buzzer). |

Each physical controller has a module in `boards/`, providing `testbench()`
and `panel()`: `gravity_800` (also the 560 and 1150) and `gravity_xt`. Each wires its
own sensors, switches and outputs, since they differ between controllers. A
new controller can reuse widget kinds if they apply, or add ones if needed. The partition table is the one
for the model built, `partition_tables/$FREEFALL_MODEL.csv`.

# Test Bench Models

The "external world" presented to the freefall firmware running in the
simulator is controlled by hardware models provided by the `freefall_tb` crate.
The top level of the testbench is a model specific struct that holds all the
state to model the hardware and world models. The top level testbench struct is
composed of smaller models for individual components of the system. The
component models currently defined are:

| Module             | Models |
|--------------------|--------|
| `esp32`            | The ESP32 module's MAC and RNG seed. |
| `flash`            | The SPI flash chip, and the partition table programmed onto it. |
| `adc`              | UART ADC input model used for button and probe inputs. |
| `thermocouple_adc` | The 24-bit SPI converter, for sampling thermocouple. |
| `ht1621`           | The segment LCD controller, commands and display RAM. |
| `ili9488`          | The TFT controller on the I2S parallel bus: commands, frame memory, and the image the panel shows. |
| `pwm`              | A probe for the PWM waveform on an output pin. |
| `encoder`          | A quadrature encoder input model. |
| `calibration`      | The firmware's piecewise linear temperature correction used by thermocouple. |
| `wifi`             | Networks for the firmware to join, and a client for its access point. |
| `net`              | Hosts on those networks, with TCP connections and UDP sockets. |
| `http`             | HTTP requests over such a connection. |
| `mdns`             | mDNS queries, in each form a responder must answer. |
| `fire`             | A fire model to generate thermocouple temperatures based on fan speed. |
| `sensors`          | Temperature sensor components: an NTC on a divider, a probe input that can be unplugged, a thermocouple against its cold junction. Each board has its own set of them, wired to its own ADC channels. |

A board module wires these components up and gives the values meaning.
`gravity_800`, the Gravity 800/560/1150 board, sets the flash size, encodes
temperatures and button presses into the ADCs' values, drives the lid
switch, updates the fire model, and interprets the outputs (fan duty,
buzzer tone, backlight). Its `display` submodule decodes the HT1621's
RAM into the panel's characters and indicators, using the firmware's
own generated segment table (`../src/ui/gravity_800/display/lcd_segments.rs`).

`gravity_xt`, the Gravity XT board, does the same for its pins and ADC
channels, with 16 MB of flash (the PSRAM stand-in always maps 4 MB, as much
as the ESP32 can). It encodes the
hopper lid and ash door switches into their ADC channel, and attaches an
`ili9488` to the TFT bus. `TestBench::screen` is the 480x320 RGB565 image the
panel shows, for tests to check regions of (`src/tests/gravity_xt.rs`), and
`Screen::to_ppm` saves it to look at.

The XT's TFT driver (`../src/ui/gravity_xt/bus.rs`) starts each transfer by
writing the I2S1 and DMA registers itself, because esp-hal's `I2sParallel::send`
can hang on short transfers. That isn't modelled in the stand-ins. Instead, the
simulation boundary is the driver's `transfer()`. Under `cfg(freefall_sim)` it
is replaced by one that hands the bytes, in the order the I2S peripheral would
send them, to `esp_hal::sim::parallel_bus`, where the testbench's `ili9488`
is attached. Everything above `transfer()` (command framing, the I2S byte
order, pixel packing) is the firmware's own code, run as on the device. The
stand-in's `i2s` module only offers the types the driver needs to set the bus
up.

New hardware models will get defined alongside these board modules.

The firmware is built for one controller at a time, chosen with
`FREEFALL_MODEL` as on the device (`FREEFALL_MODEL=gravity_1150 cargo test`).
`src/tests/mod.rs` makes the matching board module of `freefall_tb` available
to the tests as `tb`. System tests of a particular board's inputs and outputs
should be located in board specific modules.

### Networking Models

The radio stand-in carries Ethernet frames between the firmware and the
testbench. `freefall_tb::wifi` puts something on the other end:

* `WifiNetwork::new(&mut sim, ssid, password, router_address)` puts a network
  in range of the firmware's station interface, with a router that serves
  DHCP. `set_in_range` takes it out of range and brings it back;
  `set_signal_strength` sets the RSSI the firmware's scans report for it;
  `device_joined` and `device_address` report on the firmware. There can be
  several; the router of the one the firmware is joined to answers it.
* `WifiClient::new(&mut sim, ssid, password)` is a client to connect to the
  firmware's access point. When enabled, it associates with the firmware's
  access point with the configured name and password and gets an address from
  the firmware's DHCP server..

Both are hosts with IP stacks of their own (`net::Host`). From a host,
`connect` opens a `net::TcpConnection` to the firmware: data queued with
`send` goes out, and what the firmware sends collects in `received`, as the
simulation runs. `bind_udp` does the same for datagrams, as a
`net::UdpSocket`, and `join_multicast_group` lets the host hear a group.

`http()` gives an `http::HttpClient` for the firmware's web server, whose
`get`, `post_json` and `request` each run the simulation until the response
is complete. The `reqwless` HTTP client crate is used to encode and decode
requests to the firmware. Example GET test code to send a GET request.

```rust
let wifi = WifiConfig::default();
let client = WifiClient::new(&mut sim, wifi.ssid.as_str(), wifi.password.as_str());
sim.run_until(Duration::from_secs(30), || client.http().is_some());
let status = client.http().unwrap().get(&mut sim, "/api/status");
assert_eq!(status.json()["power_on"], false);
```

`mdns::MdnsResolver::new(host)` asks mDNS queries from a host. `resolve`
gives the address a name resolves to; `query` asks as a full participant
(answered to the group), with the QU bit (answered straight back), or as a
legacy one-shot resolver from another port (answered straight back with the
question repeated and a short TTL), and returns where the answer came from and
went.


### Thermocouple Correction Curve Model

The firmware corrects its thermocouple ADC readings using a piecewise linear
correction function. To allow the testbench to drive a desired temperature to
firmware, it needs to apply an inverse of the same calibration curve. This is
implemented through a testbench side implementation of the same correction
curve (`tb/src/calibration.rs`), the (`CorrectionCurve::uncorrect()`), function
applies the inverse correction function before setting the thermocouple ADC
value.
The test or simulation environment passes the correction curve in use by
firmware, to the testbench. After which, the set temperatures passed to the
testbench should match those read through the firmware correction function.
For full firmware tests `tests::setup_sim` sets the correction curve from
the calibration in the `DeviceConfig` it is given (or the default).
`TestBench::new` alone starts with no correction.

### Fire Temperature Model

The fire model (`tb/src/fire.rs`) turns the fan duty the firmware outputs into
the temperature its sensors read. `FireModel` holds the fire's temperature and
its rate of change, and `FireConfig` sets how it responds to the fan. Each
`FireModel::advance` steps the rate of change with:

```text
acceleration = (heating_c_per_s * fan_duty - burn_down_c_per_s - rate) / response
```

With the fan steady, the rate of change settles at
`heating_c_per_s * fan_duty - burn_down_c_per_s`, taking about `response` to
get there. At `FireConfig::holding_duty` (`burn_down_c_per_s / heating_c_per_s`)
the temperature holds, and with the fan off it falls linearly, down to
`ambient_c`. The default configuration (0.1 C/s heating, 0.01 C/s burn-down,
60 s response, 25 C ambient) holds at 10% fan, and takes about 15 minutes to
reach 225 F at full fan.

The testbench owns the fire model, and a task steps it every 100 ms with the
fan's duty. Each temperature sensor (the thermocouple and the four probes) has
a `TempSource`: `Static` that holds the temperature set with
`set_thermocouple_c` or `set_probe_c`, and `FireModel` sets it to the fire's temperature after each step. The testbench starts with every sensor `Static`.

```rust
tb.set_fire_config(FireConfig::default());
tb.set_fire_temp_c(25.0);
tb.set_thermocouple_source(tb::TempSource::FireModel);
tb.set_probe_source(0, tb::TempSource::FireModel);
```
