const test = require('node:test');
const assert = require('node:assert/strict');
const TimeChart = require('../src/html/timechart.js');

test('shared time track reflects selection and keeps overlapping start thumb reachable', () => {
  const FreeFallApp = require('../src/html/app.js');
  const properties = {};
  global.document = { getElementById: () => ({ style: { setProperty: (key, value) => { properties[key] = value; } } }) };
  try {
    const app = Object.create(FreeFallApp.prototype);
    const start = { value: '250', style: {} }, end = { value: '750' };
    app.updateChartRangeTrack(start, end);
    assert.equal(properties['--range-start'], '25%');
    assert.equal(properties['--range-end'], '75%');
    assert.equal(start.style.zIndex, '0');
    start.value = '990'; app.updateChartRangeTrack(start, end);
    assert.equal(start.style.zIndex, '2');
  } finally { delete global.document; }
});

function fixture() {
  const chart = Object.create(TimeChart.prototype);
  chart._cfg = { series: { Temperature: { yAxis: 'left', color: 'red' }, Fan: { yAxis: 'right', color: 'purple' } } };
  chart._hidden = new Set();
  chart._inspectSeries = null;
  chart._geometry = { W: 200, H: 150, px0: 20, px1: 180, py0: 10, py1: 110, tMin: 0, tMax: 100,
    leftRange: { min: 0, max: 200 }, rightRange: { min: 0, max: 100 } };
  chart._inspectionSamples = [
    { time: 0, Temperature: 100, Fan: 10 },
    { time: 50, Temperature: 120, Fan: 90 },
    { time: 100, Temperature: 140, Fan: 20 },
  ];
  return chart;
}

test('snaps to actual nearest sample using each series axis in screen space', () => {
  const chart = fixture();
  assert.equal(chart._nearestPoint({ x: 101, y: 21 }).name, 'Fan');
  const point = chart._nearestPoint({ x: 101, y: 51 });
  assert.equal(point.name, 'Temperature');
  assert.equal(point.time, 50);
  assert.equal(point.value, 120);
});

test('respects trace selection, hidden traces, bounds and missing/nonfinite values', () => {
  const chart = fixture();
  chart._inspectSeries = 'Temperature';
  assert.equal(chart._nearestPoint({ x: 101, y: 21 }).name, 'Temperature');
  chart._hidden.add('Temperature');
  assert.equal(chart._nearestPoint({ x: 101, y: 21 }), null);
  chart._inspectSeries = null;
  assert.equal(chart._nearestPoint({ x: 1, y: 21 }), null);
  chart._inspectionSamples = [{ time: 50, Temperature: null, Fan: NaN }];
  assert.equal(chart._nearestPoint({ x: 100, y: 50 }), null);
  chart._inspectionSamples = [];
  assert.equal(chart._nearestPoint({ x: 100, y: 50 }), null);
});

test('search matches exhaustive nearest-point result with sparse data', () => {
  const chart = fixture();
  chart._inspectionSamples = Array.from({ length: 101 }, (_, i) => ({ time: i, Temperature: i % 7 ? null : i * 2, Fan: i % 3 ? undefined : i }));
  for (let x = 20; x <= 180; x += 7) {
    for (let y = 10; y <= 110; y += 11) {
      const p = chart._nearestPoint({ x, y });
      const actual = (p.x - x) ** 2 + (p.y - y) ** 2;
      let expected = Infinity;
      for (const s of chart._inspectionSamples) for (const name of ['Temperature', 'Fan']) {
        if (!Number.isFinite(s[name])) continue;
        const px = 20 + s.time * 1.6;
        const py = 110 - s[name] * (name === 'Fan' ? 1 : 0.5);
        expected = Math.min(expected, (px - x) ** 2 + (py - y) ** 2);
      }
      assert.ok(Math.abs(actual - expected) < 1e-8);
    }
  }
});

test('pointer redraw requests are coalesced and draw overlay only', () => {
  const chart = fixture();
  let callback, requests = 0, draws = 0;
  global.requestAnimationFrame = fn => { callback = fn; requests++; return 1; };
  chart._hoverFrame = null;
  chart._drawHover = () => draws++;
  chart._scheduleHover(); chart._scheduleHover();
  assert.equal(requests, 1);
  callback(); assert.equal(draws, 1); assert.equal(chart._hoverFrame, null);
  delete global.requestAnimationFrame;
});

test('zoom clamps to history, enforces minimum span, preserves history and resets', () => {
  const chart = fixture();
  chart._samples = [{ time: 0 }, { time: 100000 }, { time: 200000 }];
  chart._view = null;
  chart._draw = () => {};
  chart.setTimeWindow(50000, 100000);
  assert.deepEqual(chart._view, { start: 50000, end: 100000 });
  chart._samples.push({ time: 300000 });
  assert.equal(chart.getTimeWindow().end, 100000);
  chart.setTimeWindow(-10000, 10000);
  assert.deepEqual(chart._view, { start: 0, end: 20000 });
  chart.setTimeWindow(100000, 100001);
  assert.equal(chart._view.end - chart._view.start, 10000);
  chart.setTimeWindow(0, 999999);
  assert.equal(chart._view, null);
  chart.setTimeWindow(50000, 100000); chart.resetZoom();
  assert.equal(chart._view, null);
  assert.equal(chart._samples.length, 4);
});

test('canvas lifecycle draws overlay, clears on leave, handles resize/empty and cleans up', () => {
  let fills = 0, cleared = 0, removed = false;
  const ctx = new Proxy({ measureText: text => ({ width: text.length * 6 }),
    fillText: () => fills++, clearRect: () => cleared++ }, {
    get: (target, key) => key in target ? target[key] : () => {},
  });
  class Canvas {
    constructor() { this.style = {}; this.events = {}; this.clientWidth = 400; this.clientHeight = 240; this.width = 400; this.height = 240; this.offsetLeft = 8; this.offsetTop = 8; }
    getContext() { return ctx; }
    getBoundingClientRect() { return { left: 0, top: 0 }; }
    addEventListener(name, callback) { this.events[name] = callback; }
    removeEventListener(name) { delete this.events[name]; }
    setAttribute() {}
    remove() { removed = true; }
  }
  global.HTMLCanvasElement = Canvas;
  global.document = { createElement: () => new Canvas() };
  global.window = { devicePixelRatio: 2 };
  global.requestAnimationFrame = () => 1;
  global.cancelAnimationFrame = () => {};
  try {
    const canvas = new Canvas(); canvas.parentElement = { appendChild() {} };
    const chart = new TimeChart(canvas, { series: { T: { color: 'red' } }, temperatureUnit: () => 'C' });
    chart.update([{ time: 1000, T: 25 }, { time: 2000, T: 30 }]);
    assert.equal(chart._overlay.width, 800);
    const g = chart._geometry;
    canvas.events.pointermove({ clientX: g.px0, clientY: (g.py0 + g.py1) / 2 });
    const before = fills; chart._drawHover(); assert.ok(fills >= before + 3);
    canvas.events.pointerleave(); chart._drawHover(); assert.equal(chart._pointer, null);
    chart.setInspectSeries('T'); assert.equal(chart._inspectSeries, 'T');
    chart.update([{ time: 0, T: 100 }, { time: 20000, T: 25 }, { time: 40000, T: 30 }]);
    chart.setTimeWindow(15000, 35000);
    assert.equal(chart._geometry.tMin, 15000);
    assert.equal(chart._geometry.tMax, 35000);
    assert.deepEqual(chart._inspectionSamples.map(s => s.time), [20000]);
    assert.ok(chart._geometry.leftRange.max < 100);
    let prevented = false;
    const zoomG = chart._geometry;
    canvas.events.wheel({ clientX: (zoomG.px0 + zoomG.px1) / 2, clientY: (zoomG.py0 + zoomG.py1) / 2,
      deltaY: -100, preventDefault() { prevented = true; } });
    assert.ok(prevented);
    assert.ok(chart._view.end - chart._view.start < 20000);
    chart.resetZoom(); assert.equal(chart._view, null);
    chart.resize(); chart.clear(); assert.equal(chart._geometry, null);
    chart.destroy(); assert.ok(removed); assert.ok(cleared > 0);
    assert.equal(canvas.events.pointermove, undefined);
  } finally {
    for (const key of ['HTMLCanvasElement', 'document', 'window', 'requestAnimationFrame', 'cancelAnimationFrame']) delete global[key];
  }
});