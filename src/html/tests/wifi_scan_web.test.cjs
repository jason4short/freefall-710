const test = require('node:test');
const assert = require('node:assert/strict');
const FreeFallApp = require('../app.js');

// Just enough of an element for the SSID picker: children, text, `hidden`
// and click handlers.
function element() {
  const el = {
    children: [],
    hidden: false,
    listeners: {},
    _text: '',
    get textContent() { return this._text || this.children.map(c => c.textContent).join(''); },
    set textContent(text) { this._text = text; this.children = []; },
    get firstChild() { return this.children[0]; },
    append(...children) { this.children.push(...children); },
    appendChild(child) { this.children.push(child); return child; },
    addEventListener(type, listener) { this.listeners[type] = listener; },
    contains(other) { return other === this || this.children.some(c => c.contains?.(other)); },
  };
  return el;
}

function fixture(savedSsid, networks) {
  global.document = { createElement: element };
  const app = Object.create(FreeFallApp.prototype);
  const ssid = element();
  ssid.value = savedSsid;
  const ssidList = element();
  ssidList.hidden = true;
  const toggle = () => ({ input: { checked: false }, label: { textContent: '' } });
  app.configControls = {
    wifi: { ssid, ssidList, scan: element(), mode: toggle(), authMode: toggle(), password: { value: '' } },
  };
  app.api = { getWifiScan: async () => networks };
  app.showStatus = message => { app.message = message; };
  return app;
}

const names = list => list.children.filter(row => !row.hidden).map(row => row.firstChild.textContent);

const NETWORKS = [
  { ssid: 'Cafe', password_protected: false, signal_strength: -80 },
  { ssid: 'HomeNet', password_protected: true, signal_strength: -50 },
  { ssid: 'HomeNet', password_protected: true, signal_strength: -70 },
  { ssid: '', password_protected: true, signal_strength: -40 },
];

test('a scan shows every network found, whatever SSID is already in the field', async (t) => {
  t.after(() => { delete global.document; });
  // The saved SSID is the device's own access point, which no scan finds.
  const app = fixture('Gravity800-1234', NETWORKS);
  await app.scanWifiNetworks();
  const list = app.configControls.wifi.ssidList;
  assert.equal(list.hidden, false);
  // Strongest first, one row per SSID, hidden networks left out.
  assert.deepEqual(names(list), ['HomeNet', 'Cafe']);
});

test('typing narrows the list, and a click on a row fills the field', async (t) => {
  t.after(() => { delete global.document; });
  const app = fixture('', NETWORKS);
  await app.scanWifiNetworks();
  const wifi = app.configControls.wifi;

  wifi.ssid.value = 'home';
  app.filterWifiSSIDList(wifi.ssid.value);
  assert.deepEqual(names(wifi.ssidList), ['HomeNet']);

  wifi.ssid.value = 'nothing like it';
  app.filterWifiSSIDList(wifi.ssid.value);
  assert.equal(wifi.ssidList.hidden, true);

  // Reopening the picker shows everything again, not the last filter.
  app.openWifiSSIDPicker();
  assert.deepEqual(names(wifi.ssidList), ['HomeNet', 'Cafe']);
  wifi.ssidList.children[1].listeners.click();
  assert.equal(wifi.ssid.value, 'Cafe');
  // Picking a network switches to station mode and matches its security.
  assert.equal(wifi.mode.input.checked, true);
  assert.equal(wifi.authMode.input.checked, false);
  assert.equal(wifi.password.disabled, true);
  assert.equal(wifi.ssidList.hidden, true);
});
