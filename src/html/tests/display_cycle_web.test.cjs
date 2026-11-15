const test = require('node:test');
const assert = require('node:assert/strict');
const FreeFallApp = require('../app.js');

function fixture() {
  const input = () => ({ value: '1', checked: true });
  const toggle = () => ({ input: input(), label: { textContent: '' } });
  const calibration = () => ({ t0: input(), r0: input(), beta: input() });
  const app = Object.create(FreeFallApp.prototype);
  app.configControls = {
    lidSwitch: toggle(), displayAutoCycle: toggle(), tempUnit: toggle(),
    wifi: { mode: toggle(), authMode: toggle(), ssid: input(), password: input(), mdnsHostname: input() },
    feedbackSource: { thermocouple: toggle(), probe: Array.from({ length: 4 }, toggle), combine: input() },
    pid: Object.fromEntries(['proportional', 'integral', 'derivative', 'integralLimit', 'ffGain', 'ffOffset'].map(k => [k, input()])),
    tcCal: { scale: input(), offset: input() },
    ntcCal: Object.fromEntries(['board', 'probe0', 'probe1', 'probe2', 'probe3'].map(k => [k, calibration()])),
    build: Object.fromEntries(['hw_model', 'version', 'commit', 'branch', 'time', 'mac'].map(k => [k, { textContent: '' }])),
  };
  app.tempUnitLabels = [];
  app.setCalCurve = () => {};
  app.readCalCurve = () => [];
  app.showStatus = message => { app.message = message; };
  app.plot = { clear() {} };
  return app;
}

test('configuration load honors enabled/disabled cycling and defaults old responses on', async () => {
  for (const value of [true, false, undefined]) {
    const app = fixture();
    const cal = { t0_c: 25, r0_ohm: 10000, beta: 4104 };
    app.api = { getConfig: async () => ({
      display_auto_cycle: value, lid_switch_enable: true, temp_unit_f: false,
      wifi_config: { station_mode: true, ssid: 'test' },
      feedback_thermocouple: true, feedback_probe: [false, false, false, false],
      feedback_combine: 'average', gain_p: 5, gain_i: 0.5, gain_d: 1,
      integral_limit: 100, ff_gain: 0, ff_offset: 0,
      thermocouple_cal: { scale: 1, offset: 0, cal_curve: [] },
      board_ntc_cal: cal, probe_cal: [cal, cal, cal, cal],
    }) };
    await app.updateConfig();
    assert.equal(app.message, undefined);
    assert.equal(app.configControls.displayAutoCycle.input.checked, value ?? true);
    assert.equal(app.configControls.displayAutoCycle.label.textContent, value === false ? 'Off' : 'On');
  }
});

test('saving configuration sends explicit true and false cycling values', async () => {
  for (const value of [false, true]) {
    const app = fixture();
    app.configControls.displayAutoCycle.input.checked = value;
    let saved;
    app.api = { setConfig: async config => { saved = config; } };
    await app.saveConfig();
    assert.equal(saved.display_auto_cycle, value);
    assert.equal(app.message, 'Configuration saved successfully');
  }
});