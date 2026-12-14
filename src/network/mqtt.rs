//! MQTT client for the 710: telemetry and commands per `doc/contract.md`.
//!
//! A small MQTT 3.1.1 client over an embassy-net TCP socket: CONNECT with a
//! last will (`status` = `offline`), QoS 0 publishes (retained telemetry),
//! one QoS 0 subscription to `set/#`, and keepalive pings.
//!
//! The broker comes from the stored device config (set over BLE). If that has no
//! host, the build environment's `MQTT_HOST` (IPv4), `MQTT_PORT`, `MQTT_USER` and
//! `MQTT_PASS` are used. With neither, the client waits. A config change reconnects.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;

use embassy_net::{IpAddress, Stack, tcp::TcpSocket};
use embassy_time::{Duration, Instant, Timer, with_timeout};
use serde::Deserialize;

#[allow(unused_imports)]
use log::{error, info};

use crate::device_state::{DEVICE_STATE_CHANGE, DeviceState};
use crate::heater::{self, HEATER_STATUS, HeaterFault, PidTuning};
use crate::network::http::control::{SERVER_DEVICE_STATE_UPDATE, ServerDeviceStateUpdate};

pub const ROOT: &str = "masterbuilt/710";

/// When a packet last arrived from the broker (seconds since boot), 0 = never.
/// The link watchdog in `l1` uses it as proof the network really works.
pub static LAST_RX_S: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
/// A session with no packet from the broker for this long is dead (pings go out
/// every 30 s, so a live broker always answers well within it).
const RX_SILENCE_LIMIT: Duration = Duration::from_secs(90);

/// Whether a broker is configured (stored or compiled in).
pub fn broker_configured() -> bool {
    current_broker().is_some()
}
const KEEPALIVE_S: u16 = 60;
const PING_EVERY: Duration = Duration::from_secs(30);
const FULL_REPUBLISH_EVERY: Duration = Duration::from_secs(60);
const TELEMETRY_EVERY: Duration = Duration::from_secs(2);
/// Stock setpoint range, in F.
const MIN_TARGET_F: f32 = 100.0;
const MAX_TARGET_F: f32 = 275.0;

/// MQTT 3.1.1 packet encoding and decoding. Pure, unit tested on the host.
pub mod codec {
    use alloc::vec::Vec;

    pub const CONNACK: u8 = 2;
    pub const PUBLISH: u8 = 3;
    pub const SUBACK: u8 = 9;
    pub const PINGRESP: u8 = 13;

    fn put_len(out: &mut Vec<u8>, mut n: usize) {
        loop {
            let mut b = (n % 128) as u8;
            n /= 128;
            if n > 0 {
                b |= 0x80;
            }
            out.push(b);
            if n == 0 {
                break;
            }
        }
    }

    fn put_bytes(out: &mut Vec<u8>, s: &[u8]) {
        out.extend_from_slice(&(s.len() as u16).to_be_bytes());
        out.extend_from_slice(s);
    }

    fn frame(header: u8, body: Vec<u8>) -> Vec<u8> {
        let mut out = Vec::with_capacity(body.len() + 5);
        out.push(header);
        put_len(&mut out, body.len());
        out.extend_from_slice(&body);
        out
    }

    /// CONNECT, clean session, with a retained QoS 0 will.
    pub fn connect(
        client_id: &str,
        user: Option<&str>,
        pass: Option<&str>,
        will_topic: &str,
        will_payload: &[u8],
        keepalive_s: u16,
    ) -> Vec<u8> {
        let mut b = Vec::new();
        put_bytes(&mut b, b"MQTT");
        b.push(4); // protocol level 3.1.1
        let mut flags = 0x02 | 0x04 | 0x20; // clean session, will, will retain
        if user.is_some() {
            flags |= 0x80;
        }
        if user.is_some() && pass.is_some() {
            flags |= 0x40;
        }
        b.push(flags);
        b.extend_from_slice(&keepalive_s.to_be_bytes());
        put_bytes(&mut b, client_id.as_bytes());
        put_bytes(&mut b, will_topic.as_bytes());
        put_bytes(&mut b, will_payload);
        if let Some(u) = user {
            put_bytes(&mut b, u.as_bytes());
            if let Some(p) = pass {
                put_bytes(&mut b, p.as_bytes());
            }
        }
        frame(0x10, b)
    }

    pub fn publish(topic: &str, payload: &[u8], retain: bool) -> Vec<u8> {
        let mut b = Vec::with_capacity(topic.len() + payload.len() + 2);
        put_bytes(&mut b, topic.as_bytes());
        b.extend_from_slice(payload);
        frame(0x30 | retain as u8, b)
    }

    pub fn subscribe(packet_id: u16, filter: &str) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(&packet_id.to_be_bytes());
        put_bytes(&mut b, filter.as_bytes());
        b.push(0); // QoS 0
        frame(0x82, b)
    }

    pub fn pingreq() -> Vec<u8> {
        alloc::vec![0xC0, 0]
    }

    /// One packet from the front of `buf`: (type, flags, body range), and the bytes used.
    /// `None` while the packet is incomplete; `Err` on a malformed length.
    #[allow(clippy::type_complexity)]
    pub fn parse(buf: &[u8]) -> Result<Option<(u8, u8, core::ops::Range<usize>, usize)>, ()> {
        if buf.len() < 2 {
            return Ok(None);
        }
        let (mut len, mut mult, mut i) = (0usize, 1usize, 1usize);
        loop {
            let Some(&b) = buf.get(i) else { return Ok(None) };
            len += (b & 0x7f) as usize * mult;
            i += 1;
            if b & 0x80 == 0 {
                break;
            }
            mult *= 128;
            if i > 4 {
                return Err(());
            }
        }
        if buf.len() < i + len {
            return Ok(None);
        }
        Ok(Some((buf[0] >> 4, buf[0] & 0x0f, i..i + len, i + len)))
    }

    /// Topic and payload of a PUBLISH body.
    pub fn publish_parts(flags: u8, body: &[u8]) -> Option<(&str, &[u8])> {
        let tlen = u16::from_be_bytes([*body.first()?, *body.get(1)?]) as usize;
        let topic = core::str::from_utf8(body.get(2..2 + tlen)?).ok()?;
        let mut rest = 2 + tlen;
        if (flags >> 1) & 3 > 0 {
            rest += 2; // packet id (QoS 1/2)
        }
        Some((topic, body.get(rest..)?))
    }
}

/// What a command asks of the device, and the ack to send.
#[derive(Debug, PartialEq)]
pub enum Action {
    SetTemp(Option<f32>),
    /// Probe jack 0...3 done temperature in °C, None clears it.
    SetProbeTarget(u8, Option<f32>),
    Power(bool),
    Tuning(PidTuning),
    /// Probe calibration for jack 0...3, or every jack when None.
    ProbeCal(Option<u8>, crate::device_config::ThermistorCalibration),
    None,
}

#[derive(Deserialize)]
struct NumCmd<'a> {
    id: &'a str,
    value: Option<f32>,
}

#[derive(Deserialize)]
struct BoolCmd<'a> {
    id: &'a str,
    value: bool,
}

#[allow(non_snake_case)]
#[derive(Deserialize)]
struct PidValue<'a> {
    mode: Option<&'a str>,
    kp: Option<f32>,
    ki: Option<f32>,
    kd: Option<f32>,
    window_s: Option<u32>,
}

#[derive(Deserialize)]
struct PidCmd<'a> {
    id: &'a str,
    #[serde(borrow)]
    value: PidValue<'a>,
}

#[derive(Deserialize)]
struct ProbeCalCmd<'a> {
    id: &'a str,
    value: ProbeCalValue,
}

/// `probe` 1...4, or 0 for all four; `r0` in ohms at 25 C against the 47k divider.
#[derive(Deserialize)]
struct ProbeCalValue {
    probe: u8,
    r0: f32,
    beta: f32,
}

#[derive(Deserialize)]
struct IdOnly<'a> {
    id: &'a str,
}

/// Device facts a command is checked against.
pub struct CommandContext {
    pub power_on: bool,
    pub armed: bool,
    pub door_closed: bool,
    pub fahrenheit: bool,
    pub tuning: PidTuning,
}

fn ack(id: &str, result: Result<(), &str>) -> String {
    // Ids are echoed verbatim; refuse ones that would need JSON escaping.
    let id = if id.chars().all(|c| c.is_ascii_alphanumeric() || "-_.:".contains(c)) && id.len() <= 64 {
        id
    } else {
        ""
    };
    match result {
        Ok(()) => format!("{{\"id\":\"{id}\",\"ok\":true}}"),
        Err(e) => format!("{{\"id\":\"{id}\",\"ok\":false,\"error\":\"{e}\"}}"),
    }
}

/// Turns one `set/<name>` message into an action and its ack. Pure; enforces the
/// contract's rules (target range, power off, local arm).
/// Probe done temperatures accepted over MQTT (meat, not chamber, range).
const MIN_PROBE_TARGET_F: f32 = 90.0;
const MAX_PROBE_TARGET_F: f32 = 250.0;

pub fn handle_command(name: &str, payload: &[u8], ctx: &CommandContext) -> (Action, String) {
    let id_of = |p: &[u8]| {
        serde_json_core::from_slice::<IdOnly>(p).map(|(c, _)| String::from(c.id)).unwrap_or_default()
    };
    match name {
        "target" => {
            let Ok((cmd, _)) = serde_json_core::from_slice::<NumCmd>(payload) else {
                return (Action::None, ack(&id_of(payload), Err("bad payload")));
            };
            match cmd.value {
                None | Some(0.0) => (Action::SetTemp(None), ack(cmd.id, Ok(()))),
                Some(_) if !ctx.power_on => (Action::None, ack(cmd.id, Err("power off"))),
                Some(v) if !v.is_finite() => (Action::None, ack(cmd.id, Err("bad value"))),
                Some(v) => {
                    let f = if ctx.fahrenheit { v } else { v * 1.8 + 32.0 };
                    let c = (f.clamp(MIN_TARGET_F, MAX_TARGET_F) - 32.0) / 1.8;
                    (Action::SetTemp(Some(c)), ack(cmd.id, Ok(())))
                }
            }
        }
        "probe_target/1" | "probe_target/2" | "probe_target/3" | "probe_target/4" => {
            let jack = name.as_bytes()[name.len() - 1] - b'1';
            let Ok((cmd, _)) = serde_json_core::from_slice::<NumCmd>(payload) else {
                return (Action::None, ack(&id_of(payload), Err("bad payload")));
            };
            match cmd.value {
                None | Some(0.0) => (Action::SetProbeTarget(jack, None), ack(cmd.id, Ok(()))),
                Some(_) if !ctx.power_on => (Action::None, ack(cmd.id, Err("power off"))),
                Some(v) if !v.is_finite() => (Action::None, ack(cmd.id, Err("bad value"))),
                Some(v) => {
                    let f = if ctx.fahrenheit { v } else { v * 1.8 + 32.0 };
                    let c = (f.clamp(MIN_PROBE_TARGET_F, MAX_PROBE_TARGET_F) - 32.0) / 1.8;
                    (Action::SetProbeTarget(jack, Some(c)), ack(cmd.id, Ok(())))
                }
            }
        }
        "power" => {
            let Ok((cmd, _)) = serde_json_core::from_slice::<BoolCmd>(payload) else {
                return (Action::None, ack(&id_of(payload), Err("bad payload")));
            };
            if cmd.value && !ctx.armed {
                (Action::None, ack(cmd.id, Err("not armed")))
            } else {
                (Action::Power(cmd.value), ack(cmd.id, Ok(())))
            }
        }
        "pid" => {
            let Ok((cmd, _)) = serde_json_core::from_slice::<PidCmd>(payload) else {
                return (Action::None, ack(&id_of(payload), Err("bad payload")));
            };
            if cmd.value.mode.is_some_and(|m| m != "pid") {
                return (Action::None, ack(cmd.id, Err("only pid mode")));
            }
            // Contract units: Kp %/F, Ki %/(F*min), Kd %/(F/min). Firmware: duty per C(/s).
            let mut t = ctx.tuning;
            if let Some(kp) = cmd.value.kp {
                t.kp = kp / 100.0 * 1.8;
            }
            if let Some(ki) = cmd.value.ki {
                t.ki = ki / 100.0 * 1.8 / 60.0;
            }
            if let Some(kd) = cmd.value.kd {
                t.kd = kd / 100.0 * 1.8 * 60.0;
            }
            if let Some(w) = cmd.value.window_s {
                if !(heater::MIN_WINDOW_S..=heater::MAX_WINDOW_S).contains(&w) {
                    return (Action::None, ack(cmd.id, Err("window_s out of range (60-480)")));
                }
                t.window_ms = w as u64 * 1000;
            }
            let sane = |x: f32| x.is_finite() && x >= 0.0;
            if !(sane(t.kp) && sane(t.ki) && sane(t.kd)) || t.kp > 1.0 {
                return (Action::None, ack(cmd.id, Err("gain out of range")));
            }
            (Action::Tuning(t), ack(cmd.id, Ok(())))
        }
        "probe_cal" => {
            let Ok((cmd, _)) = serde_json_core::from_slice::<ProbeCalCmd>(payload) else {
                return (Action::None, ack(&id_of(payload), Err("bad payload")));
            };
            let v = cmd.value;
            let jack = match v.probe {
                0 => None,
                1..=4 => Some(v.probe - 1),
                _ => return (Action::None, ack(cmd.id, Err("probe must be 0-4"))),
            };
            // Generous bounds: wildly off values mean a typo, not a probe.
            let sane = v.r0.is_finite() && (1_000.0..=100_000_000.0).contains(&v.r0)
                && v.beta.is_finite() && (2_000.0..=6_000.0).contains(&v.beta);
            match crate::device_config::ThermistorCalibration::new(25.0, v.r0, v.beta) {
                Ok(cal) if sane => (Action::ProbeCal(jack, cal), ack(cmd.id, Ok(()))),
                _ => (Action::None, ack(cmd.id, Err("calibration out of range"))),
            }
        }
        _ => (Action::None, ack(&id_of(payload), Err("unknown command"))),
    }
}

fn fault_name(f: HeaterFault) -> &'static str {
    match f {
        HeaterFault::OverTemp => "overTemp",
        HeaterFault::SensorLost => "sensorLost",
        HeaterFault::NoTempRise => "noTempRise",
    }
}

/// Telemetry topics (under ROOT) and payloads for the current state.
pub fn telemetry(state: &DeviceState, status: &heater::HeaterStatus, fahrenheit: bool) -> Vec<(&'static str, String)> {
    let temp = |c: Option<f32>| match c {
        Some(c) if c.is_finite() => format!("{:.0}", if fahrenheit { c * 1.8 + 32.0 } else { c }),
        _ => String::from("null"),
    };
    let now = esp_hal::time::Instant::now();
    let (timer_cur, timer_tgt) = match state.timer {
        Some((dur, start)) => {
            let left = dur.as_secs().saturating_sub((now - start).as_secs());
            (format!("{}", left.div_ceil(60)), format!("{}", dur.as_secs().div_ceil(60)))
        }
        None => (String::from("null"), String::from("null")),
    };
    let mut out = alloc::vec![
        ("status", String::from("online")),
        ("temp", temp(state.current_temp)),
        ("target", if state.power_on { state.set_temp.map_or(String::from("0"), |c| temp(Some(c))) } else { String::from("0") }),
        ("heating", format!("{}", state.power_on && state.set_temp.is_some())),
        ("relay", format!("{}", status.relay_on)),
        ("power", format!("{}", state.power_on)),
        ("door", String::from(if state.lid_state == crate::DoorState::Closed { "closed" } else { "open" })),
        ("pid", format!(
            "{{\"out\":{:.3},\"p\":{:.3},\"i\":{:.3},\"d\":{:.3},\"ff\":{:.3},\"window_s\":{}}}",
            status.duty, status.terms.p, status.terms.i, status.terms.d, status.terms.ff, status.window_s
        )),
        ("timer/current", timer_cur),
        ("timer/target", timer_tgt),
        ("errors", match status.fault {
            Some(f) => format!("[\"{}\"]", fault_name(f)),
            None => String::from("[]"),
        }),
        ("unit", String::from(if fahrenheit { "F" } else { "C" })),
        ("rssi", match crate::network::l1::WIFI_RSSI.load(Ordering::Relaxed) {
            0 => String::from("null"),
            r => format!("{r}"),
        }),
    ];
    out.push(("net", super::diag::json()));
    out.push(("netlog", super::diag::netlog_json()));
    // Free heap in bytes (diagnostic: WiFi drops out when the driver can't allocate).
    #[cfg(not(freefall_sim))]
    out.push(("heap", format!("{}", esp_alloc::HEAP.free())));
    const PROBES: [&str; 4] = ["probe/1", "probe/2", "probe/3", "probe/4"];
    for (topic, t) in PROBES.iter().zip(state.probe_temp) {
        out.push((topic, temp(t)));
    }
    // Done temperature per jack ("null" when unset); the smoker holds these.
    const TARGETS: [&str; 4] = ["probe_target/1", "probe_target/2", "probe_target/3", "probe_target/4"];
    for (topic, t) in TARGETS.iter().zip(state.probe_set_temp) {
        out.push((topic, temp(t)));
    }
    // Probe calibration per jack, `[{"r0":2162000,"beta":4245},...]`, so clients can
    // recalibrate relative to what's in use.
    if let Some(config) = crate::device_config::DEVICE_CONFIG.anon_receiver().try_get() {
        let cals: Vec<String> = config
            .probe_cal
            .iter()
            .map(|c| format!("{{\"r0\":{:.0},\"beta\":{:.0}}}", c.r0_ohm, c.beta))
            .collect();
        out.push(("probe_cal", format!("[{}]", cals.join(","))));
    }
    out
}

/// Home Assistant MQTT discovery: (topic, retained config payload) for each entity.
/// `id` is unique per smoker (MAC suffix). Commands go through the same `set/*`
/// topics as the app, so every firmware rule (range, power off, local arm) applies.
pub fn discovery(id: &str, fahrenheit: bool) -> Vec<(String, String)> {
    let unit = if fahrenheit { "°F" } else { "°C" };
    let device = format!(
        "\"dev\":{{\"ids\":[\"{id}\"],\"name\":\"Smoker\",\"mf\":\"Masterbuilt\",\"mdl\":\"710 (FreeFall)\",\"sw\":\"{}\"}}",
        env!("CARGO_PKG_VERSION")
    );
    let avail = format!("\"avty_t\":\"{ROOT}/status\",\"pl_avail\":\"online\",\"pl_not_avail\":\"offline\"");
    let entity = |component: &str, object: &str, name: &str, body: String| {
        (
            format!("homeassistant/{component}/{id}/{object}/config"),
            format!("{{\"name\":\"{name}\",\"uniq_id\":\"{id}_{object}\",{body},{avail},{device}}}"),
        )
    };
    let temp = |object: &str, name: &str, topic: &str| {
        entity("sensor", object, name, format!(
            "\"stat_t\":\"{ROOT}/{topic}\",\"unit_of_meas\":\"{unit}\",\"dev_cla\":\"temperature\",\"stat_cla\":\"measurement\",\"val_tpl\":\"{{{{ value if value != 'null' else None }}}}\""
        ))
    };
    // Settable done temperature per probe; 0 clears it (shown as 0 when unset).
    let probe_target = |n: u8| {
        entity("number", &format!("probe{n}_target"), &format!("Probe {n} target"), format!(
            "\"stat_t\":\"{ROOT}/probe_target/{n}\",\"cmd_t\":\"{ROOT}/set/probe_target/{n}\",\"cmd_tpl\":\"{{\\\"id\\\":\\\"ha\\\",\\\"value\\\":{{{{ value }}}}}}\",\"val_tpl\":\"{{{{ value if value != 'null' else 0 }}}}\",\"min\":0,\"max\":{},\"step\":1,\"unit_of_meas\":\"{unit}\",\"mode\":\"box\"",
            if fahrenheit { 250 } else { 121 }
        ))
    };
    let mut out = alloc::vec![
        temp("chamber", "Chamber", "temp"),
        temp("probe1", "Probe 1", "probe/1"),
        temp("probe2", "Probe 2", "probe/2"),
        temp("probe3", "Probe 3", "probe/3"),
        temp("probe4", "Probe 4", "probe/4"),
        entity("binary_sensor", "door", "Door", format!(
            "\"stat_t\":\"{ROOT}/door\",\"pl_on\":\"open\",\"pl_off\":\"closed\",\"dev_cla\":\"door\""
        )),
        entity("binary_sensor", "heating", "Element", format!(
            "\"stat_t\":\"{ROOT}/relay\",\"pl_on\":\"true\",\"pl_off\":\"false\",\"dev_cla\":\"heat\""
        )),
        entity("sensor", "duty", "Heater duty", format!(
            "\"stat_t\":\"{ROOT}/pid\",\"unit_of_meas\":\"%\",\"val_tpl\":\"{{{{ (value_json.out * 100) | round(0) }}}}\""
        )),
        entity("sensor", "rssi", "WiFi signal", format!(
            "\"stat_t\":\"{ROOT}/rssi\",\"unit_of_meas\":\"dBm\",\"dev_cla\":\"signal_strength\",\"ent_cat\":\"diagnostic\",\"val_tpl\":\"{{{{ value if value != 'null' else None }}}}\""
        )),
        // Off publishes target 0, outside the box's range: show it as unknown
        // (MQTT number's reset payload is "None") instead of logging an error.
        entity("number", "target", "Setpoint", format!(
            "\"stat_t\":\"{ROOT}/target\",\"val_tpl\":\"{{{{ 'None' if value in ['0', 'null'] else value }}}}\",\"cmd_t\":\"{ROOT}/set/target\",\"cmd_tpl\":\"{{\\\"id\\\":\\\"ha\\\",\\\"value\\\":{{{{ value }}}}}}\",\"min\":{},\"max\":{},\"step\":5,\"unit_of_meas\":\"{unit}\",\"mode\":\"box\"",
            if fahrenheit { 100 } else { 38 }, if fahrenheit { 275 } else { 135 }
        )),
        entity("sensor", "fault", "Fault", format!(
            "\"stat_t\":\"{ROOT}/errors\",\"val_tpl\":\"{{{{ value_json[0] if value_json | length > 0 else 'none' }}}}\",\"ic\":\"mdi:alert\""
        )),
        probe_target(1),
        probe_target(2),
        probe_target(3),
        probe_target(4),
        entity("switch", "power", "Power", format!(
            "\"stat_t\":\"{ROOT}/power\",\"stat_on\":\"true\",\"stat_off\":\"false\",\"cmd_t\":\"{ROOT}/set/power\",\"pl_on\":\"{{\\\"id\\\":\\\"ha\\\",\\\"value\\\":true}}\",\"pl_off\":\"{{\\\"id\\\":\\\"ha\\\",\\\"value\\\":false}}\""
        )),
    ];
    out.shrink_to_fit();
    out
}

#[derive(PartialEq, Eq)]
enum BrokerHost {
    Ip(IpAddress),
    Local(String),
}

#[derive(PartialEq, Eq)]
struct Broker {
    host: BrokerHost,
    port: u16,
    user: Option<String>,
    pass: Option<String>,
}

fn parse_broker_host(s: &str) -> Option<BrokerHost> {
    let s = s.trim().trim_end_matches('.');
    if let Some(o) = crate::device_config::parse_ipv4(s) {
        Some(BrokerHost::Ip(IpAddress::v4(o[0], o[1], o[2], o[3])))
    } else if crate::device_config::is_local_hostname(s) {
        Some(BrokerHost::Local(String::from(s)))
    } else {
        None
    }
}

/// The broker to use now: the stored one, else the one compiled in.
fn current_broker() -> Option<Broker> {
    let some = |s: &str| (!s.is_empty()).then(|| String::from(s));
    if let Some(cfg) = crate::device_config::DEVICE_CONFIG.anon_receiver().try_get()
        && let Some(host) = parse_broker_host(cfg.mqtt.host.as_str())
    {
        return Some(Broker {
            host,
            port: cfg.mqtt.port,
            user: some(cfg.mqtt.user.as_str()),
            pass: some(cfg.mqtt.password.as_str()),
        });
    }
    let host = parse_broker_host(option_env!("MQTT_HOST")?)?;
    Some(Broker {
        host,
        port: option_env!("MQTT_PORT").and_then(|p| p.parse().ok()).unwrap_or(1883),
        user: option_env!("MQTT_USER").and_then(some),
        pass: option_env!("MQTT_PASS").and_then(some),
    })
}

#[derive(Debug)]
enum SessionEnd {
    Connect,
    #[allow(dead_code, reason = "shown in the session-ended log")]
    Refused(u8),
    Io,
    Closed,
    Protocol,
    BrokerChanged,
}

async fn send(sock: &mut TcpSocket<'_>, bytes: &[u8]) -> Result<(), SessionEnd> {
    let mut sent = 0;
    while sent < bytes.len() {
        match sock.write(&bytes[sent..]).await {
            Ok(0) => return Err(SessionEnd::Closed),
            Ok(n) => sent += n,
            Err(_) => return Err(SessionEnd::Io),
        }
    }
    Ok(())
}

/// HTTP twin of MQTT `set/pid` (POST /api/pid, same `{"id","value":{...}}` body and
/// units), so the app's Direct mode can tune without a broker. Returns whether the
/// gains were taken, and the ack JSON.
pub fn pid_command(payload: &[u8]) -> (bool, String) {
    let (action, ack) = handle_command("pid", payload, &context());
    if let Action::Tuning(t) = action {
        info!("[http] set/pid -> {:?}", t);
        CURRENT_TUNING.lock(|c| c.replace(t));
        heater::TUNING_UPDATE.signal(t);
        (true, ack)
    } else {
        (false, ack)
    }
}

/// Stores a probe calibration (saved to flash, used from the next reading on).
async fn apply_probe_cal(jack: Option<u8>, cal: crate::device_config::ThermistorCalibration) {
    let Some(mut config) = crate::device_config::DEVICE_CONFIG.anon_receiver().try_get() else {
        return;
    };
    match jack {
        Some(j) => config.probe_cal[j as usize] = cal,
        None => config.probe_cal = [cal; 4],
    }
    info!("[cfg] probe_cal {:?} -> r0 {} beta {}", jack, cal.r0_ohm, cal.beta);
    crate::network::http::config::DEVICE_CONFIG_UPDATE.send(config).await;
}

/// HTTP twin of MQTT `set/probe_cal` (POST /api/probe_cal, same body). Returns
/// whether it was taken, and the ack JSON.
pub async fn probe_cal_command(payload: &[u8]) -> (bool, String) {
    let (action, ack) = handle_command("probe_cal", payload, &context());
    if let Action::ProbeCal(jack, cal) = action {
        apply_probe_cal(jack, cal).await;
        (true, ack)
    } else {
        (false, ack)
    }
}

/// Seconds since boot when the router last answered the gateway probe (0 = never).
pub static GATEWAY_OK_S: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
const GATEWAY_PROBE_EVERY: Duration = Duration::from_secs(30);

/// Every 30 s, asks the gateway (the router's DNS forwarder) one ordinary DNS query;
/// any reply proves the router is reachable. Deliberately not a TCP probe of its web
/// admin port: opening and dropping connections there every 30 s looks like an attack
/// to router security (Netgear Armor) and can get the smoker blocked. Also avoids
/// `routerlogin.net`, which Netgear's kernel DNS-hijack module mangles.
pub async fn probe_gateway(stack: Stack<'_>) -> ! {
    use embassy_net::udp::{PacketMetadata, UdpSocket};
    // Query id 0x7100, recursion desired, one question: "homeassistant" A IN.
    const QUERY: &[u8] = b"\x71\x00\x01\x00\x00\x01\x00\x00\x00\x00\x00\x00\x0dhomeassistant\x00\x00\x01\x00\x01";
    let mut rx_meta = [PacketMetadata::EMPTY; 1];
    let mut tx_meta = [PacketMetadata::EMPTY; 1];
    let mut rx = [0u8; 256];
    let mut tx = [0u8; 64];
    let mut buf = [0u8; 256];
    let mut sock = UdpSocket::new(stack, &mut rx_meta, &mut rx, &mut tx_meta, &mut tx);
    let _ = sock.bind(0);
    loop {
        Timer::after(GATEWAY_PROBE_EVERY).await;
        let Some(gw) = stack.config_v4().and_then(|c| c.gateway) else {
            continue;
        };
        if sock.send_to(QUERY, (gw, 53)).await.is_err() {
            continue;
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut alive = false;
        while let Ok(Ok((n, _))) = embassy_time::with_deadline(deadline, sock.recv_from(&mut buf)).await {
            // A reply to our query (QR bit set); its answer doesn't matter.
            if n >= 4 && buf[0] == 0x71 && buf[1] == 0x00 && buf[2] & 0x80 != 0 {
                alive = true;
                break;
            }
        }
        if alive {
            GATEWAY_OK_S.store((Instant::now().as_secs() as u32).max(1), Ordering::Relaxed);
        } else {
            info!("[net] gateway {} did not answer DNS", gw);
        }
    }
}

fn context() -> CommandContext {
    let state = DEVICE_STATE_CHANGE.anon_receiver().try_get().unwrap_or_else(DeviceState::idle);
    let fahrenheit = crate::device_config::DEVICE_CONFIG
        .anon_receiver()
        .try_get()
        .map(|c| c.temp_unit == crate::device_config::TemperatureUnit::Fahrenheit)
        .unwrap_or(true);
    CommandContext {
        power_on: state.power_on,
        armed: heater::LOCAL_ARMED.load(Ordering::Relaxed),
        door_closed: state.lid_state == crate::DoorState::Closed,
        fahrenheit,
        tuning: CURRENT_TUNING.lock(|t| *t.borrow()),
    }
}

/// Gains last sent to the heater, so partial `set/pid` updates build on them.
static CURRENT_TUNING: embassy_sync::blocking_mutex::Mutex<
    embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex,
    core::cell::RefCell<PidTuning>,
> = embassy_sync::blocking_mutex::Mutex::new(core::cell::RefCell::new(heater::DEFAULT_TUNING));

async fn session(sock: &mut TcpSocket<'_>, addr: IpAddress, b: &Broker, client_id: &str) -> Result<(), SessionEnd> {
    let topic = |t: &str| format!("{ROOT}/{t}");
    sock.connect((addr, b.port)).await.map_err(|_| SessionEnd::Connect)?;
    send(sock, &codec::connect(client_id, b.user.as_deref(), b.pass.as_deref(), &topic("status"), b"offline", KEEPALIVE_S)).await?;

    let mut inbuf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 256];
    let mut connected = false;
    let mut last: Vec<(&'static str, String)> = Vec::new();
    let mut last_full = Instant::now();
    let mut last_tx = Instant::now();
    let mut last_ping = Instant::now();
    let mut last_rx = Instant::now();
    let mut last_tele = Instant::MIN;
    let started = Instant::now();

    loop {
        match with_timeout(Duration::from_millis(250), sock.read(&mut chunk)).await {
            Ok(Ok(0)) => return Err(SessionEnd::Closed),
            Ok(Ok(n)) => inbuf.extend_from_slice(&chunk[..n]),
            Ok(Err(_)) => return Err(SessionEnd::Io),
            Err(_) => {}
        }
        if inbuf.len() > 4096 {
            return Err(SessionEnd::Protocol);
        }

        while let Some((kind, flags, body, used)) = codec::parse(&inbuf).map_err(|_| SessionEnd::Protocol)? {
            last_rx = Instant::now();
            LAST_RX_S.store((Instant::now().as_secs() as u32).max(1), Ordering::Relaxed);
            match kind {
                codec::CONNACK => {
                    let rc = inbuf.get(body.start + 1).copied().unwrap_or(0xff);
                    if rc != 0 {
                        return Err(SessionEnd::Refused(rc));
                    }
                    connected = true;
                    super::diag::MQTT_SESSIONS.fetch_add(1, Ordering::Relaxed);
                    info!("[mqtt] connected as {client_id}");
                    send(sock, &codec::subscribe(1, &topic("set/#"))).await?;
                    let id = client_id.replace('-', "_");
                    for (t, payload) in discovery(&id, context().fahrenheit) {
                        send(sock, &codec::publish(&t, payload.as_bytes(), true)).await?;
                    }
                    last.clear(); // publish everything fresh
                }
                codec::PUBLISH => {
                    let mut send_action = Action::None;
                    let reply = codec::publish_parts(flags, &inbuf[body.clone()]).and_then(|(t, payload)| {
                        let name = t.strip_prefix(ROOT)?.strip_prefix("/set/")?;
                        let (action, ack) = handle_command(name, payload, &context());
                        info!("[mqtt] set/{name} -> {:?}", action);
                        send_action = action;
                        Some(ack)
                    });
                    match send_action {
                        Action::SetTemp(c) => {
                            SERVER_DEVICE_STATE_UPDATE.send(ServerDeviceStateUpdate::SetTemp(c)).await;
                        }
                        Action::SetProbeTarget(jack, c) => {
                            SERVER_DEVICE_STATE_UPDATE.send(ServerDeviceStateUpdate::SetProbeTemp(jack, c)).await;
                        }
                        Action::Power(on) => {
                            SERVER_DEVICE_STATE_UPDATE.send(ServerDeviceStateUpdate::Power(on)).await;
                        }
                        Action::Tuning(t) => {
                            CURRENT_TUNING.lock(|c| c.replace(t));
                            heater::TUNING_UPDATE.signal(t);
                        }
                        Action::ProbeCal(jack, cal) => apply_probe_cal(jack, cal).await,
                        Action::None => {}
                    }
                    if let Some(ack) = reply {
                        send(sock, &codec::publish(&topic("ack"), ack.as_bytes(), false)).await?;
                        last_tx = Instant::now();
                    }
                }
                codec::SUBACK | codec::PINGRESP => {}
                _ => {}
            }
            inbuf.drain(..used);
        }

        if !connected {
            if started.elapsed() > Duration::from_secs(10) {
                return Err(SessionEnd::Protocol);
            }
            continue;
        }

        if last_tele.elapsed() >= TELEMETRY_EVERY {
            last_tele = Instant::now();
            if current_broker().as_ref() != Some(b) {
                return Err(SessionEnd::BrokerChanged);
            }
            let state = DEVICE_STATE_CHANGE.anon_receiver().try_get().unwrap_or_else(DeviceState::idle);
            let status = HEATER_STATUS.lock(|s| *s.borrow());
            let fahrenheit = context().fahrenheit;
            let full = last_full.elapsed() >= FULL_REPUBLISH_EVERY;
            if full {
                last_full = Instant::now();
            }
            let now = telemetry(&state, &status, fahrenheit);
            for (t, payload) in &now {
                let changed = !last.iter().any(|(lt, lp)| lt == t && lp == payload);
                if full || changed {
                    send(sock, &codec::publish(&topic(t), payload.as_bytes(), true)).await?;
                    last_tx = Instant::now();
                }
            }
            last = now;
        }

        // Ping on a fixed cadence (not only when idle): the answers are how both this
        // session and the link watchdog know the broker is really reachable.
        if last_ping.elapsed() >= PING_EVERY {
            send(sock, &codec::pingreq()).await?;
            last_ping = Instant::now();
            last_tx = last_ping;
        }
        if last_rx.elapsed() >= RX_SILENCE_LIMIT {
            return Err(SessionEnd::Closed);
        }
        let _ = last_tx;
    }
}

/// Runs forever inside the network task. Never awaits the stack's config-up
/// signal (l3/mdns own that waker); polls it instead.
pub async fn run(stack: Stack<'_>) -> ! {
    let mac = esp_hal::efuse::base_mac_address();
    let m = mac.as_bytes();
    let client_id = format!("freefall710-{:02x}{:02x}{:02x}", m[3], m[4], m[5]);
    // On the heap: static RAM decides the main stack size on the ESP32.
    // Freed when the network restarts and this future is dropped.
    let mut rx = alloc::vec![0u8; 1024];
    let mut tx = alloc::vec![0u8; 1024];
    let mut backoff = 2u64;
    loop {
        while !stack.is_config_up() {
            Timer::after(Duration::from_secs(1)).await;
        }
        let Some(broker) = current_broker() else {
            Timer::after(Duration::from_secs(5)).await;
            continue;
        };
        let addr = match &broker.host {
            BrokerHost::Ip(ip) => *ip,
            BrokerHost::Local(name) => match super::mdns::resolve(name, Duration::from_secs(4)).await {
                Some(ip) => {
                    info!("[mqtt] resolved {name} -> {ip}");
                    IpAddress::Ipv4(ip)
                }
                None => {
                    info!("[mqtt] could not resolve {name} via mDNS");
                    Timer::after(Duration::from_secs(backoff)).await;
                    backoff = (backoff * 2).min(60);
                    continue;
                }
            },
        };
        let mut sock = TcpSocket::new(stack, &mut rx, &mut tx);
        sock.set_timeout(Some(Duration::from_secs(KEEPALIVE_S as u64 + 30)));
        let started = Instant::now();
        let end = session(&mut sock, addr, &broker, &client_id).await;
        info!("[mqtt] session ended: {:?}", end);
        if let Err(e) = &end {
            super::diag::record_mqtt_end(e);
        }
        sock.abort();
        let _ = with_timeout(Duration::from_secs(2), sock.flush()).await;
        drop(sock);
        if started.elapsed() > Duration::from_secs(60) {
            backoff = 2;
        }
        Timer::after(Duration::from_secs(backoff)).await;
        backoff = (backoff * 2).min(60);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[freefall_test::test]
    fn connect_packet_matches_the_spec() {
        let p = codec::connect("c", Some("u"), Some("p"), "w", b"x", 60);
        // header, len, "MQTT", level 4, flags (user|pass|will retain|will|clean), keepalive 60
        assert_eq!(&p[..12], &[0x10, 25, 0, 4, b'M', b'Q', b'T', b'T', 4, 0xE6, 0, 60]);
        assert_eq!(&p[12..], &[0, 1, b'c', 0, 1, b'w', 0, 1, b'x', 0, 1, b'u', 0, 1, b'p']);
        let anon = codec::connect("c", None, None, "w", b"x", 60);
        assert_eq!(anon[9], 0x26);
    }

    #[freefall_test::test]
    fn publish_round_trips_through_the_parser() {
        let p = codec::publish("a/b", b"hello", true);
        assert_eq!(p[0], 0x31);
        let (kind, flags, body, used) = codec::parse(&p).unwrap().unwrap();
        assert_eq!((kind, used), (codec::PUBLISH, p.len()));
        assert_eq!(codec::publish_parts(flags, &p[body]), Some(("a/b", &b"hello"[..])));
        // Incomplete input waits for more.
        assert_eq!(codec::parse(&p[..3]), Ok(None));
    }

    #[freefall_test::test]
    fn long_payloads_use_multi_byte_lengths() {
        let payload = [7u8; 300];
        let p = codec::publish("t", &payload, false);
        assert_eq!(&p[1..3], &[0xAF, 0x02]); // 303 = 0x2F + 2*128
        let (_, flags, body, _) = codec::parse(&p).unwrap().unwrap();
        assert_eq!(codec::publish_parts(flags, &p[body]).unwrap().1.len(), 300);
    }

    #[freefall_test::test]
    fn subscribe_packet() {
        assert_eq!(codec::subscribe(1, "a/#"), [0x82, 8, 0, 1, 0, 3, b'a', b'/', b'#', 0]);
    }

    fn ctx() -> CommandContext {
        CommandContext {
            power_on: true,
            armed: true,
            door_closed: true,
            fahrenheit: true,
            tuning: heater::DEFAULT_TUNING,
        }
    }

    #[freefall_test::test]
    fn target_is_clamped_and_converted() {
        let (a, ack) = handle_command("target", br#"{"id":"j1","value":225}"#, &ctx());
        let Action::SetTemp(Some(c)) = a else { panic!("{a:?}") };
        assert!((c - 107.22).abs() < 0.01);
        assert_eq!(ack, r#"{"id":"j1","ok":true}"#);
        let (a, _) = handle_command("target", br#"{"id":"j2","value":500}"#, &ctx());
        assert_eq!(a, Action::SetTemp(Some(135.0)));
        let (a, _) = handle_command("target", br#"{"id":"j3","value":0}"#, &ctx());
        assert_eq!(a, Action::SetTemp(None));
    }

    #[freefall_test::test]
    fn target_refused_while_off() {
        let off = CommandContext { power_on: false, ..ctx() };
        let (a, ack) = handle_command("target", br#"{"id":"x","value":225}"#, &off);
        assert_eq!(a, Action::None);
        assert_eq!(ack, r#"{"id":"x","ok":false,"error":"power off"}"#);
    }

    #[freefall_test::test]
    fn remote_power_on_needs_a_local_key_press() {
        let unarmed = CommandContext { armed: false, ..ctx() };
        let (a, ack) = handle_command("power", br#"{"id":"p","value":true}"#, &unarmed);
        assert_eq!(a, Action::None);
        assert!(ack.contains("not armed"));
        // Turning off is always allowed.
        let (a, _) = handle_command("power", br#"{"id":"p","value":false}"#, &unarmed);
        assert_eq!(a, Action::Power(false));
        let (a, _) = handle_command("power", br#"{"id":"p","value":true}"#, &ctx());
        assert_eq!(a, Action::Power(true));
    }

    #[freefall_test::test]
    fn probe_cal_sets_one_or_all_jacks() {
        let (a, ack) = handle_command("probe_cal", br#"{"id":"c","value":{"probe":2,"r0":2000000,"beta":4200}}"#, &ctx());
        let Action::ProbeCal(Some(1), cal) = a else { panic!("{a:?} {ack}") };
        assert_eq!((cal.r0_ohm, cal.beta), (2_000_000.0, 4200.0));
        let (a, _) = handle_command("probe_cal", br#"{"id":"c","value":{"probe":0,"r0":2000000,"beta":4200}}"#, &ctx());
        assert!(matches!(a, Action::ProbeCal(None, _)), "{a:?}");
        for bad in [
            &br#"{"id":"c","value":{"probe":5,"r0":2000000,"beta":4200}}"#[..],
            br#"{"id":"c","value":{"probe":1,"r0":-5,"beta":4200}}"#,
            br#"{"id":"c","value":{"probe":1,"r0":2000000,"beta":90000}}"#,
        ] {
            let (a, ack) = handle_command("probe_cal", bad, &ctx());
            assert_eq!(a, Action::None, "{ack}");
            assert!(ack.contains("\"ok\":false"), "{ack}");
        }
    }

    #[freefall_test::test]
    fn pid_gains_convert_from_contract_units() {
        let (a, ack) = handle_command("pid", br#"{"id":"g","value":{"mode":"pid","kp":3,"ki":0.35,"kd":5,"window_s":300}}"#, &ctx());
        let Action::Tuning(t) = a else { panic!("{a:?} {ack}") };
        assert!((t.kp - heater::DEFAULT_TUNING.kp).abs() < 1e-6);
        assert!((t.ki - heater::DEFAULT_TUNING.ki).abs() < 1e-9);
        assert!((t.kd - heater::DEFAULT_TUNING.kd).abs() < 1e-4);
        assert_eq!(t.window_ms, 300_000);
        let (a, _) = handle_command("pid", br#"{"id":"g","value":{"mode":"onOff"}}"#, &ctx());
        assert_eq!(a, Action::None);
        let (a, _) = handle_command("pid", br#"{"id":"g","value":{"kp":-1}}"#, &ctx());
        assert_eq!(a, Action::None);
        let (a, ack) = handle_command("pid", br#"{"id":"g","value":{"window_s":999}}"#, &ctx());
        assert_eq!(a, Action::None);
        assert!(ack.contains("\"ok\":false"), "{ack}");
    }

    #[freefall_test::test]
    fn probe_target_command_sets_the_jack_in_celsius() {
        let mut c = ctx();
        let (a, _) = handle_command("probe_target/3", br#"{"id":"x","value":203}"#, &c);
        let Action::SetProbeTarget(2, Some(t)) = a else { panic!("{a:?}") };
        assert!((t - 95.0).abs() < 0.01, "{t}");
        let (a, _) = handle_command("probe_target/1", br#"{"id":"x","value":0}"#, &c);
        assert_eq!(a, Action::SetProbeTarget(0, None));
        c.power_on = false;
        let (a, ack) = handle_command("probe_target/1", br#"{"id":"x","value":160}"#, &c);
        assert_eq!(a, Action::None, "{ack}");
    }

    #[freefall_test::test]
    fn discovery_payloads_are_valid_json_with_unique_ids() {
        let entities = discovery("freefall710_405400", true);
        assert_eq!(entities.len(), 16);
        let mut ids = alloc::vec::Vec::new();
        for (topic, payload) in &entities {
            assert!(topic.starts_with("homeassistant/") && topic.ends_with("/config"), "{topic}");
            let v: serde_json::Value = serde_json::from_str(payload).unwrap_or_else(|e| panic!("{topic}: {e}\n{payload}"));
            ids.push(v["uniq_id"].as_str().unwrap().to_string());
            assert_eq!(v["avty_t"], "masterbuilt/710/status");
        }
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), 16);
        // The setpoint command renders to the contract's command payload.
        let target = &entities.iter().find(|(t, _)| t.contains("/target/")).unwrap().1;
        let v: serde_json::Value = serde_json::from_str(target).unwrap();
        assert_eq!(v["cmd_tpl"], "{\"id\":\"ha\",\"value\":{{ value }}}");
        let power = &entities.iter().find(|(t, _)| t.contains("/power/")).unwrap().1;
        let v: serde_json::Value = serde_json::from_str(power).unwrap();
        let on: serde_json::Value = serde_json::from_str(v["pl_on"].as_str().unwrap()).unwrap();
        assert_eq!(on["value"], true);
    }

    #[freefall_test::test]
    fn bad_payloads_and_ids_are_answered_safely() {
        let (a, ack) = handle_command("target", b"nonsense", &ctx());
        assert_eq!(a, Action::None);
        assert_eq!(ack, r#"{"id":"","ok":false,"error":"bad payload"}"#);
        let (_, ack) = handle_command("target", br#"{"id":"a b","value":200}"#, &ctx());
        assert!(ack.starts_with(r#"{"id":"","ok":true"#), "{ack}");
        let (_, ack) = handle_command("explode", br#"{"id":"z"}"#, &ctx());
        assert_eq!(ack, r#"{"id":"z","ok":false,"error":"unknown command"}"#);
    }
}
