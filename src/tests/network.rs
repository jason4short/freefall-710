use core::net::{Ipv4Addr, SocketAddrV4};

use freefall_sim_kernel::{Config, Duration};
use freefall_tb::mdns::{MDNS_GROUP, MDNS_PORT, MdnsResolver, QueryKind};
use freefall_tb::wifi::{WifiClient, WifiNetwork};

use super::setup_sim;
use crate::device_config::{DeviceConfig, WifiConfig, WifiMode};

#[freefall_test::test]
fn access_point_serves_status_and_page() {
    let (mut sim, _tb) = setup_sim(Config::default(), None);
    // The firmware's default network: its own access point
    let wifi = WifiConfig::default();
    let client = WifiClient::new(&mut sim, wifi.ssid.as_str(), wifi.password.as_str());
    assert!(
        sim.run_until(Duration::from_secs(30), || client.http().is_some()),
        "client never got an address from the access point"
    );
    let http = client.http().unwrap();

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
fn wrong_password_never_associates() {
    let (mut sim, _tb) = setup_sim(Config::default(), None);
    let wifi = WifiConfig::default();
    let client = WifiClient::new(&mut sim, wifi.ssid.as_str(), "not the password");
    sim.run_for(Duration::from_secs(30));
    assert!(!client.associated());
    assert!(client.address().is_none());
}

#[freefall_test::test]
fn station_joins_network_and_rejoins_after_outage() {
    let config = DeviceConfig {
        wifi_config: WifiConfig::new(WifiMode::Station, "HomeNet", "correct horse").unwrap(),
        ..DeviceConfig::default()
    };
    let (mut sim, _tb) = setup_sim(Config::default(), Some(&config));
    let network = WifiNetwork::new(
        &mut sim,
        "HomeNet",
        "correct horse",
        Ipv4Addr::new(192, 168, 1, 1),
    );
    let has_address = || network.lock().unwrap().device_address().is_some();
    assert!(
        sim.run_until(Duration::from_secs(30), has_address),
        "firmware never joined the network"
    );
    let http = network.lock().unwrap().http().unwrap();
    assert_eq!(http.get(&mut sim, "/api/status").status, 200);

    // Out of range, the firmware drops off the network
    network.lock().unwrap().set_in_range(false);
    sim.run_for(Duration::from_secs(1));
    assert!(!network.lock().unwrap().device_joined());

    // Back in range within its reconnect window, it rejoins
    sim.run_for(Duration::from_secs(10));
    network.lock().unwrap().set_in_range(true);
    assert!(
        sim.run_until(Duration::from_secs(30), has_address),
        "firmware never rejoined the network"
    );
    let http = network.lock().unwrap().http().unwrap();
    assert_eq!(http.get(&mut sim, "/api/status").status, 200);
}

#[freefall_test::test]
fn raw_tcp_exchange() {
    let (mut sim, _tb) = setup_sim(Config::default(), None);
    let wifi = WifiConfig::default();
    let client = WifiClient::new(&mut sim, wifi.ssid.as_str(), wifi.password.as_str());
    assert!(sim.run_until(Duration::from_secs(30), || {
        client.device_address().is_some()
    }));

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
    let wifi = WifiConfig::default();
    let client = WifiClient::new(&mut sim, wifi.ssid.as_str(), wifi.password.as_str());
    assert!(sim.run_until(Duration::from_secs(30), || client.address().is_some()));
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
    let config = DeviceConfig {
        wifi_config: WifiConfig::new(WifiMode::Station, "HomeNet", "correct horse").unwrap(),
        ..DeviceConfig::default()
    };
    let (mut sim, _tb) = setup_sim(Config::default(), Some(&config));
    let network = WifiNetwork::new(
        &mut sim,
        "HomeNet",
        "correct horse",
        Ipv4Addr::new(192, 168, 1, 1),
    );
    assert!(sim.run_until(Duration::from_secs(30), || {
        network.lock().unwrap().device_address().is_some()
    }));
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
