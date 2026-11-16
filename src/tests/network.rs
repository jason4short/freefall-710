use core::net::{Ipv4Addr, SocketAddrV4};

use freefall_sim_kernel::{Config, Duration, Sim};
use freefall_tb::mdns::{MDNS_GROUP, MDNS_PORT, MdnsResolver, QueryKind};
use freefall_tb::wifi::{WifiClient, WifiNetwork};
use serde_json::json;

use super::{
    join_access_point, post_config, post_control, read_device_config, setup_sim, wait_for_join,
};
use crate::device_config::{DeviceConfig, WifiConfig, WifiMode};

#[freefall_test::test]
fn access_point_serves_status_and_page() {
    let (mut sim, _tb) = setup_sim(Config::default(), None);
    // The firmware's default network: its own access point
    let (_client, http) = join_access_point(&mut sim);

    let status = http.get(&mut sim, "/api/status");
    assert_eq!(status.status, 200);
    assert_eq!(status.json()["power_on"], false);

    let page = http.get(&mut sim, "/");
    assert_eq!(page.status, 200);
    assert!(
        page.header("content-type")
            .unwrap()
            .starts_with("text/html")
    );
}

#[freefall_test::test]
fn control_sets_fan_pause() {
    let (mut sim, tb) = setup_sim(Config::default(), None);
    let (_client, http) = join_access_point(&mut sim);
    let fan_pause = |sim: &mut Sim| {
        let status = http.get(sim, "/api/status").json()["fan_pause"].clone();
        let control = http.get(sim, "/api/control").json()["fan_pause"].clone();
        assert_eq!(status, control, "status and control disagree on fan_pause");
        status
    };

    // Power on far below a set temperature, so the fan runs flat out
    post_control(
        &mut sim,
        &http,
        json!({ "power_on": true, "set_temp_c": 120.0 }),
    );
    sim.run_for(Duration::from_secs(3));
    assert_eq!(fan_pause(&mut sim), false);
    assert_eq!(tb.fan_duty(), 1.0);

    // Pausing stops the fan, and setting it again leaves it paused
    for _ in 0..2 {
        post_control(&mut sim, &http, json!({ "fan_pause": true }));
        sim.run_for(Duration::from_secs(3));
        assert_eq!(fan_pause(&mut sim), true);
        assert_eq!(tb.fan_duty(), 0.0, "fan ran while paused");
    }

    // Requests that leave fan_pause out don't change it
    post_control(&mut sim, &http, json!({ "set_temp_c": 125.0 }));
    sim.run_for(Duration::from_secs(3));
    assert_eq!(fan_pause(&mut sim), true);

    // An explicit null resumes the fan
    post_control(&mut sim, &http, json!({ "fan_pause": null }));
    sim.run_for(Duration::from_secs(3));
    assert_eq!(fan_pause(&mut sim), false);
    assert_eq!(tb.fan_duty(), 1.0);
}

#[freefall_test::test]
fn wrong_password_never_associates() {
    let (mut sim, _tb) = setup_sim(Config::default(), None);
    let wifi = WifiConfig::default();
    let client = WifiClient::new(&mut sim, wifi.ssid.as_str(), "not the password");
    sim.run_for(Duration::from_secs(30));
    assert!(!client.associated());
    assert!(client.address().is_none());
}

/// A configuration that joins the network `ssid`.
fn station_config(ssid: &str, password: &str) -> DeviceConfig {
    DeviceConfig {
        wifi_config: WifiConfig::new(WifiMode::Station, ssid, password).unwrap(),
        ..DeviceConfig::default()
    }
}

#[freefall_test::test]
fn station_joins_network_and_rejoins_after_outage() {
    let config = station_config("HomeNet", "correct horse");
    let (mut sim, _tb) = setup_sim(Config::default(), Some(&config));
    let network = WifiNetwork::new(
        &mut sim,
        "HomeNet",
        "correct horse",
        Ipv4Addr::new(192, 168, 1, 1),
    );
    let http = wait_for_join(&mut sim, &network, Duration::from_secs(30));
    assert_eq!(http.get(&mut sim, "/api/status").status, 200);

    // Out of range, the firmware drops off the network
    network.lock().unwrap().set_in_range(false);
    sim.run_for(Duration::from_secs(1));
    assert!(!network.lock().unwrap().device_joined());

    // Back in range within its reconnect window, it rejoins
    sim.run_for(Duration::from_secs(10));
    network.lock().unwrap().set_in_range(true);
    let http = wait_for_join(&mut sim, &network, Duration::from_secs(30));
    assert_eq!(http.get(&mut sim, "/api/status").status, 200);
}

#[freefall_test::test]
fn station_joins_open_network() {
    let config = station_config("CoffeeShop", "");
    let (mut sim, _tb) = setup_sim(Config::default(), Some(&config));
    let network = WifiNetwork::new(&mut sim, "CoffeeShop", "", Ipv4Addr::new(192, 168, 1, 1));
    let http = wait_for_join(&mut sim, &network, Duration::from_secs(30));
    assert_eq!(http.get(&mut sim, "/api/status").status, 200);
}

#[freefall_test::test]
fn raw_tcp_exchange() {
    let (mut sim, _tb) = setup_sim(Config::default(), None);
    let (client, _http) = join_access_point(&mut sim);

    // A request sent by hand, in two pieces
    let server = SocketAddrV4::new(client.device_address().unwrap(), 80);
    let connection = client.host().connect(&mut sim, server);
    connection
        .lock()
        .unwrap()
        .send(b"GET /api/status HTTP/1.1\r\n");
    sim.run_for(Duration::from_millis(100));
    connection
        .lock()
        .unwrap()
        .send(b"Connection: close\r\n\r\n");
    assert!(sim.run_until(Duration::from_secs(10), || {
        connection.lock().unwrap().is_finished()
    }));

    let connection = connection.lock().unwrap();
    let response = String::from_utf8_lossy(connection.received());
    assert!(
        response.starts_with("HTTP/1.1 200"),
        "unexpected response: {response}"
    );
}

/// The name the firmware answers mDNS queries for, by default.
fn default_mdns_name() -> String {
    format!("{}.local", DeviceConfig::default().mdns_hostname.as_str())
}

#[freefall_test::test]
fn mdns_answers_each_kind_of_query() {
    let (mut sim, _tb) = setup_sim(Config::default(), None);
    let (client, _http) = join_access_point(&mut sim);
    let (device, own) = (client.device_address().unwrap(), client.address().unwrap());
    let resolver = MdnsResolver::new(client.host());
    let name = default_mdns_name();

    // A full participant's query is answered to the group
    let answer = resolver
        .query(&mut sim, &name, QueryKind::Multicast)
        .unwrap();
    assert_eq!(answer.address, device);
    assert_eq!(answer.from, SocketAddrV4::new(device, MDNS_PORT));
    assert_eq!(answer.to, Some(MDNS_GROUP));
    assert_eq!(answer.ttl, 60);

    // Asking for a unicast answer gets one
    let answer = resolver.query(&mut sim, &name, QueryKind::Unicast).unwrap();
    assert_eq!(answer.address, device);
    assert_eq!(answer.to, Some(own));

    // A legacy resolver's query is answered straight back, repeating the
    // question, with a short TTL
    let answer = resolver.query(&mut sim, &name, QueryKind::Legacy).unwrap();
    assert_eq!(answer.address, device);
    assert_eq!(answer.to, Some(own));
    assert!(answer.repeats_question);
    assert!(answer.ttl <= 10);

    // Names are matched without regard to case; other names get no answer
    assert_eq!(
        resolver.resolve(&mut sim, &name.to_ascii_uppercase()),
        Some(device)
    );
    assert_eq!(resolver.resolve(&mut sim, "someone-else.local"), None);
}

#[freefall_test::test]
fn mdns_answers_on_joined_network() {
    let config = station_config("HomeNet", "correct horse");
    let (mut sim, _tb) = setup_sim(Config::default(), Some(&config));
    let network = WifiNetwork::new(
        &mut sim,
        "HomeNet",
        "correct horse",
        Ipv4Addr::new(192, 168, 1, 1),
    );
    wait_for_join(&mut sim, &network, Duration::from_secs(30));
    let (router, device) = {
        let network = network.lock().unwrap();
        (network.router(), network.device_address().unwrap())
    };
    let resolver = MdnsResolver::new(router);
    assert_eq!(
        resolver.resolve(&mut sim, &default_mdns_name()),
        Some(device)
    );
}

#[freefall_test::test]
fn auto_cycle_api_preserves_value_for_old_clients() {
    let (mut sim, _tb) = setup_sim(Config::default(), None);
    let (_client, http) = join_access_point(&mut sim);
    let mut config = http.get(&mut sim, "/api/config").json();
    config["display_auto_cycle"] = json!(false);
    post_config(&mut sim, &http, &config);
    assert_eq!(
        http.get(&mut sim, "/api/config").json()["display_auto_cycle"],
        false
    );
    config.as_object_mut().unwrap().remove("display_auto_cycle");
    post_config(&mut sim, &http, &config);
    assert_eq!(
        http.get(&mut sim, "/api/config").json()["display_auto_cycle"],
        false
    );
}

/// Name prefix and password of the access point a factory-fresh controller
/// of this model offers.
#[cfg(model = "gravity_800")]
const FRESH_AP: (&str, &str) = ("freefall_800", "Gravity800");
#[cfg(model = "gravity_560")]
const FRESH_AP: (&str, &str) = ("freefall_560", "Gravity560");
#[cfg(model = "gravity_1150")]
const FRESH_AP: (&str, &str) = ("freefall_1150", "Gravity1150");
#[cfg(model = "gravity_xt")]
const FRESH_AP: (&str, &str) = ("freefall_xt", "GravityXT");

#[freefall_test::test]
fn fresh_device_offers_an_access_point_named_after_its_mac() {
    let (mut sim, tb) = setup_sim(Config::default(), None);
    tb.esp32.set_mac([0x24, 0x0A, 0xC4, 0xAB, 0xCD, 0xEF]);
    let (prefix, password) = FRESH_AP;
    let ssid = format!("{prefix}_ABCDEF");

    // Only that name and password get a client on.
    let mut client = WifiClient::new(&mut sim, "someone_elses_wifi", password);
    sim.run_for(Duration::from_secs(10));
    assert!(!client.associated(), "joined with the wrong network name");
    client.set_network(&ssid, "not the password");
    sim.run_for(Duration::from_secs(10));
    assert!(!client.associated(), "joined with the wrong password");
    client.set_network(&ssid, password);
    assert!(
        sim.run_until(Duration::from_secs(30), || client.address().is_some()),
        "client never joined {ssid}"
    );

    assert_eq!(client.device_address(), Some(Ipv4Addr::new(192, 168, 4, 1)));
    let address = client.address().unwrap();
    assert_eq!(address.octets()[..3], [192, 168, 4], "{address}");
    assert_ne!(address, Ipv4Addr::new(192, 168, 4, 1));
    assert_eq!(
        client.http().unwrap().get(&mut sim, "/api/status").status,
        200
    );
}

/// The stack is torn down and rebuilt on the access point interface, and
/// everything comes back up on it.
#[freefall_test::test]
fn losing_the_network_for_good_falls_back_to_the_access_point() {
    let config = station_config("HomeNet", "correct horse");
    let (mut sim, tb) = setup_sim(Config::default(), Some(&config));
    let network = WifiNetwork::new(
        &mut sim,
        "HomeNet",
        "correct horse",
        Ipv4Addr::new(192, 168, 1, 1),
    );
    wait_for_join(&mut sim, &network, Duration::from_secs(30));

    // The firmware retries for a minute before giving up on the network.
    network.lock().unwrap().set_in_range(false);
    sim.run_for(Duration::from_secs(90));

    let (_client, http) = join_access_point(&mut sim);
    assert_eq!(http.get(&mut sim, "/api/status").status, 200);
    // Locally only: the stored configuration still names the network.
    assert!(read_device_config(&tb.flash).unwrap().wifi_config.mode == WifiMode::Station);
    // And it keeps working, idle in between.
    sim.run_for(Duration::from_secs(60));
    assert_eq!(http.get(&mut sim, "/api/status").status, 200);
}

#[freefall_test::test]
fn a_stored_network_never_in_range_falls_back_to_the_access_point() {
    let config = station_config("HomeNet", "correct horse");
    let (mut sim, _tb) = setup_sim(Config::default(), Some(&config));
    let wifi = WifiConfig::default();
    let client = WifiClient::new(&mut sim, wifi.ssid.as_str(), wifi.password.as_str());

    // Still trying the stored network.
    sim.run_for(Duration::from_secs(30));
    assert!(
        !client.associated(),
        "access point up while still trying the network"
    );

    assert!(
        sim.run_until(Duration::from_secs(60), || client.http().is_some()),
        "never fell back to the access point"
    );
    assert_eq!(
        client.http().unwrap().get(&mut sim, "/api/status").status,
        200
    );
}

#[freefall_test::test]
fn a_wifi_change_over_the_api_moves_the_device_to_that_network() {
    let (mut sim, _tb) = setup_sim(Config::default(), None);
    let network = WifiNetwork::new(
        &mut sim,
        "BackyardNet",
        "smoke signals",
        Ipv4Addr::new(10, 0, 0, 1),
    );
    let (_client, http) = join_access_point(&mut sim);
    sim.run_for(Duration::from_secs(5));
    assert!(!network.lock().unwrap().device_joined());

    let mut config = http.get(&mut sim, "/api/config").json();
    config["wifi_config"] = json!({
        "station_mode": true,
        "ssid": "BackyardNet",
        "password": "smoke signals",
    });
    // The network restarts as it is applied: the response may not make it.
    let body = config.to_string();
    let _ = http.request(
        &mut sim,
        freefall_tb::http::Method::POST,
        "/api/config",
        &[("Content-Type", "application/json")],
        Some(body.as_bytes()),
    );
    let http = wait_for_join(&mut sim, &network, Duration::from_secs(60));
    let config = http.get(&mut sim, "/api/config").json();
    assert_eq!(config["wifi_config"]["station_mode"], true);
    assert_eq!(config["wifi_config"]["ssid"], "BackyardNet");
}

/// The kernel fails any run in which the firmware busy-loops, so this is
/// the network task idling with no client, while serving one, and after.
#[freefall_test::test]
fn network_task_idles_before_and_after_serving_a_client() {
    let (mut sim, _tb) = setup_sim(Config::default(), None);
    sim.run_for(Duration::from_secs(60));
    let (_client, http) = join_access_point(&mut sim);
    for _ in 0..5 {
        assert_eq!(http.get(&mut sim, "/api/status").status, 200);
    }
    sim.run_for(Duration::from_secs(60));
    assert_eq!(http.get(&mut sim, "/api/history").status, 200);
    sim.run_for(Duration::from_secs(60));
}

#[freefall_test::test]
fn mdns_answers_a_hostname_changed_over_the_api() {
    let (mut sim, _tb) = setup_sim(Config::default(), None);
    let (client, http) = join_access_point(&mut sim);
    let device = client.device_address().unwrap();
    let mut config = http.get(&mut sim, "/api/config").json();
    config["mdns_hostname"] = json!("smoker");
    post_config(&mut sim, &http, &config);

    let resolver = MdnsResolver::new(client.host());
    assert_eq!(resolver.resolve(&mut sim, "smoker.local"), Some(device));
    assert_eq!(
        resolver.resolve(&mut sim, &default_mdns_name()),
        None,
        "still answers the old name"
    );
}

/// The `/api/wifi_scan` results, as `(ssid, password_protected,
/// signal_strength)` sorted by SSID: the endpoint promises no order.
fn wifi_scan(sim: &mut Sim, http: &freefall_tb::http::HttpClient) -> Vec<(String, bool, i64)> {
    let response = http.get(sim, "/api/wifi_scan");
    assert_eq!(response.status, 200);
    let mut results: Vec<_> = response
        .json()
        .as_array()
        .expect("scan results are an array")
        .iter()
        .map(|ap| {
            (
                ap["ssid"].as_str().unwrap().to_string(),
                ap["password_protected"].as_bool().unwrap(),
                ap["signal_strength"].as_i64().unwrap(),
            )
        })
        .collect();
    results.sort();
    results
}

/// From the access point, a scan reports only the strongest networks, up
/// to the endpoint's limit, and which of them need a password.
#[freefall_test::test]
fn wifi_scan_from_the_access_point_reports_the_strongest_networks() {
    let (mut sim, _tb) = setup_sim(Config::default(), None);
    // Twelve networks, two more than the limit, from -40 dBm down to -84
    for n in 0..13u8 {
        let password = if n == 3 { "" } else { "correct horse" };
        let network = WifiNetwork::new(
            &mut sim,
            &format!("Net{n:02}"),
            password,
            Ipv4Addr::new(192, 168, 10 + n, 1),
        );
        network
            .lock()
            .unwrap()
            .set_signal_strength(-40 - 4 * n as i8);
    }
    let (_client, http) = join_access_point(&mut sim);

    let expected: Vec<_> = (0..10u8)
        .map(|n| (format!("Net{n:02}"), n != 3, -40 - 4 * i64::from(n)))
        .collect();
    assert_eq!(wifi_scan(&mut sim, &http), expected);

    // The access point keeps serving through the scan.
    assert_eq!(http.get(&mut sim, "/api/status").status, 200);
}

/// Joined to a network, a scan reports it and its neighbors without
/// dropping the connection.
#[freefall_test::test]
fn wifi_scan_while_joined_keeps_the_connection() {
    let config = station_config("HomeNet", "correct horse");
    let (mut sim, _tb) = setup_sim(Config::default(), Some(&config));
    let network = WifiNetwork::new(
        &mut sim,
        "HomeNet",
        "correct horse",
        Ipv4Addr::new(192, 168, 1, 1),
    );
    let neighbour = WifiNetwork::new(&mut sim, "Neighbour", "", Ipv4Addr::new(192, 168, 2, 1));
    neighbour.lock().unwrap().set_signal_strength(-80);
    let http = wait_for_join(&mut sim, &network, Duration::from_secs(30));

    assert_eq!(
        wifi_scan(&mut sim, &http),
        vec![
            ("HomeNet".to_string(), true, -50),
            ("Neighbour".to_string(), false, -80),
        ]
    );
    assert!(network.lock().unwrap().device_joined());
    assert_eq!(http.get(&mut sim, "/api/status").status, 200);
}
