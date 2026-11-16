"use strict";

// The page's core: builds the front panel from the widgets /panel lists,
// each drawn by the renderer registered for its kind (web/widgets/*.js),
// and polls /view to update them, the WiFi section and the log. Nothing
// here knows which controller is being simulated.

/** Widget renderers, by kind. Each is `(element, description, send, dataUrl) => update`,
 *  where `send(input)` hands the widget an input, `dataUrl` is where its bulk
 *  data (if it has any, such as a display's image) is fetched from, and
 *  `update(state)` shows its state. */
const Widgets = {};

const post = (input) =>
  fetch("/input", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(input) });

/** Makes an element from HTML. */
function html(markup) {
  const template = document.createElement("template");
  template.innerHTML = markup.trim();
  return template.content.firstElementChild;
}

const escape = (text) => String(text).replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]);

const updaters = {};

async function start() {
  const panel = await (await fetch("/panel")).json();
  document.getElementById("title").textContent = `${panel.title} simulator`;
  document.title = `${panel.title} simulator`;
  for (const widget of panel.widgets) {
    const render = Widgets[widget.kind];
    if (!render) {
      console.error(`no renderer for widget kind ${widget.kind}`);
      continue;
    }
    const element = document.createElement("div");
    element.className = `widget ${widget.kind}`;
    document.querySelector(`[data-area="${widget.area}"]`).appendChild(element);
    updaters[widget.id] = render(element, widget.description, (input) =>
      post({ target: "widget", id: widget.id, input }), `/data/${encodeURIComponent(widget.id)}`);
  }
  setUpControls();
  poll();
}

function setUpControls() {
  document.getElementById("speed").addEventListener("change", (e) =>
    post({ target: "speed", speed: Number(e.target.value) }));
  document.getElementById("wifi-add").addEventListener("submit", (e) => {
    e.preventDefault();
    const ssid = document.getElementById("wifi-ssid");
    const password = document.getElementById("wifi-password");
    const signal = document.getElementById("wifi-signal");
    post({ target: "wifi", input: { add: {
      ssid: ssid.value, password: password.value, signal_strength: Number(signal.value),
    } } });
    ssid.value = password.value = "";
    signal.value = signal.defaultValue;
  });
}

function formatTime(s) {
  const h = Math.floor(s / 3600), m = Math.floor(s / 60) % 60, sec = (s % 60).toFixed(1);
  return `${h}:${String(m).padStart(2, "0")}:${sec.padStart(4, "0")}`;
}

function showWifi(wifi) {
  const device = wifi.device;
  document.getElementById("wifi-device").textContent =
    device.mode === "access point"
      ? `Device runs access point "${device.ssid}" (password "${device.password}")` +
        (device.client_address ? `; the browser's client has address ${device.client_address}` : "")
    : device.mode === "station"
      ? `Device is a station on "${device.ssid}": ` +
        (!device.connected ? "not connected" : device.address ? `connected, address ${device.address}` : "connected, waiting for an address")
    : "Device's WiFi is off";

  const table = document.getElementById("wifi-networks");
  if (!wifi.networks.length) {
    table.innerHTML = "";
    return;
  }
  const signature = JSON.stringify(wifi.networks);
  if (table.dataset.signature === signature) return;
  table.dataset.signature = signature;
  table.innerHTML = "<tr><th>Network</th><th>Password</th><th>Router</th><th>In range</th><th>Signal (dBm)</th><th></th></tr>";
  wifi.networks.forEach((network, index) => {
    const row = html(`<table><tr>
      <td>${escape(network.ssid)}</td><td>${network.password ? escape(network.password) : '<span class="muted">open</span>'}</td><td>${network.router}</td>
      <td><input type="checkbox" ${network.in_range ? "checked" : ""}></td>
      <td><input type="number" class="rssi" min="-127" max="0" step="1" value="${network.signal_strength}"></td>
      <td>${network.joined ? '<span class="ok">device joined</span>' : ""}</td></tr></table>`).querySelector("tr");
    row.querySelector("input[type=checkbox]").addEventListener("change", (e) =>
      post({ target: "wifi", input: { network: index, in_range: e.target.checked } }));
    const rssi = row.querySelector("input.rssi");
    rssi.addEventListener("change", () => {
      if (!rssi.checkValidity() || rssi.value === "") {
        rssi.value = network.signal_strength;
        return;
      }
      post({ target: "wifi", input: { network: index, signal_strength: Number(rssi.value) } });
    });
    table.appendChild(row);
  });
}

const logElement = document.getElementById("log");
let logAfter = null;

function showLog(lines) {
  if (!lines.length) return;
  const atBottom = logElement.scrollTop + logElement.clientHeight >= logElement.scrollHeight - 4;
  logElement.textContent += lines.map(([, line]) => line).join("\n") + "\n";
  if (logElement.textContent.length > 400000) logElement.textContent = logElement.textContent.slice(-300000);
  logAfter = lines[lines.length - 1][0];
  if (atBottom) logElement.scrollTop = logElement.scrollHeight;
}

async function poll() {
  try {
    const view = await (await fetch(`/view${logAfter === null ? "" : `?log_after=${logAfter}`}`)).json();
    if (view.time_s === undefined) return;
    for (const [id, widgetState] of Object.entries(view.panel)) updaters[id]?.(widgetState);
    document.getElementById("time").textContent = formatTime(view.time_s);

    const speed = document.getElementById("speed");
    if (document.activeElement !== speed) {
      if (![...speed.options].some((o) => Number(o.value) === view.speed)) {
        speed.add(new Option(`${view.speed}×`, view.speed));
      }
      speed.value = String(view.speed);
    }

    const link = document.getElementById("app-link");
    link.href = `${location.protocol}//${location.hostname}:${view.app.port}/`;
    link.textContent = link.href;
    const appState = document.getElementById("app-state");
    appState.textContent = view.app.reachable ? "" : "(unreachable right now)";
    appState.className = view.app.reachable ? "ok" : "warn";

    const halted = document.getElementById("halted");
    halted.hidden = !view.halted;
    halted.textContent = view.halted ? `Simulation halted: ${view.halted}. Restart the simulator to carry on.` : "";

    showWifi(view.wifi);
    showLog(view.log);
  } catch (e) {
    // The simulator restarting, or stopped: keep trying.
  } finally {
    setTimeout(poll, 100);
  }
}
