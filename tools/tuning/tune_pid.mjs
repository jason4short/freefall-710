#!/usr/bin/env node
// Sweep FreeFall 710 PID gains on an oven model and rank them.
//
// Runs the simulation code from ../thermal_bench.html (so the bench page and this
// sweep always agree): warm-ups from cold to 150 F and 225 F, then a 2 h hold, for
// every gain combination; reports overshoot, warm-up time, average miss and relay
// switches per hour.
//
//   node tools/tuning/tune_pid.mjs
//   node tools/tuning/tune_pid.mjs --oven '{"Cc":4775,"Ua":5.75,"Ce":804,"Ge":4.5,"tauS":75}'
//   node tools/tuning/tune_pid.mjs --kp 2,3,4 --ki 0.2,0.35,0.5 --kd 4,5,6 --top 8
//
// Oven parameters come from fit_oven.py; defaults are the bench's (fitted 2026-11-27).

import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import vm from "node:vm";

const args = Object.fromEntries(
  process.argv.slice(2).reduce((acc, a, i, all) => (a.startsWith("--") ? [...acc, [a.slice(2), all[i + 1]]] : acc), []),
);
const list = (s, d) => (s ? s.split(",").map(Number) : d);

// Pull the simulation core (parameters .. formatting) out of the bench page.
const html = readFileSync(join(dirname(fileURLToPath(import.meta.url)), "..", "thermal_bench.html"), "utf8");
const script = html.slice(html.indexOf("<script>") + 8, html.lastIndexOf("</script>"));
const core = script.slice(script.indexOf("// ---------- parameters"), script.indexOf("// ---------- formatting"));
const helpers = script.slice(script.indexOf("const DT="), script.indexOf("// ---------- parameters"));

const ctx = { Math, console, Object, isFinite, JSON };
vm.createContext(ctx);
vm.runInContext(
  `${helpers}
   function syncFreeze(){}
   const $=id=>({value:{ctlA:"stock",ctlB:"pid"}[id]});
   ${core}
   globalThis.api={M,T,S,SCEN,restart,stepOnce,get B(){return B},C2F,F2C};`,
  ctx,
);
const { M, T, S, restart, stepOnce, C2F, F2C } = ctx.api;
if (args.oven) Object.assign(M, JSON.parse(args.oven));

function run(setF) {
  S.scen = "empty";
  S.sv = setF;
  restart();
  const B = () => ctx.api.B;
  const setC = F2C(setF);
  let peak = -1e9, reached = null, switches = 0, last = false, miss = 0, n = 0;
  const steps = 3 * 3600 * 10; // 3 h at 0.1 s
  for (let k = 0; k < steps; k++) {
    stepOnce();
    const tc = B().plant.Tc;
    if (!isFinite(tc)) return null;
    if (B().relay !== last) { switches++; last = B().relay; }
    if (reached === null && tc >= setC - 0.3) reached = S.t;
    if (reached !== null) {
      peak = Math.max(peak, tc);
      if (S.t > reached + 1800) { miss += Math.abs(C2F(tc) - setF); n++; }
    }
  }
  return { warm: reached === null ? Infinity : reached / 60, over: reached === null ? 0 : C2F(peak) - setF, miss: n ? miss / n : Infinity, swh: switches / 3 };
}

const kps = list(args.kp, [2, 3, 4]);
const kis = list(args.ki, [0.2, 0.35, 0.5]);
const kds = list(args.kd, [3, 4, 5, 6, 8]);
const rows = [];
for (const kp of kps) for (const ki of kis) for (const kd of kds) {
  Object.assign(T, { kp, ki, kd, ff: true });
  const a = run(150), b = run(225);
  if (!a || !b) continue;
  // Overshoot hurts most, then holding accuracy, then warm-up time and relay wear.
  const score = Math.max(a.over, b.over) * 2 + (a.miss + b.miss) * 3 + (a.warm + b.warm) / 10 + Math.max(0, (a.swh + b.swh) / 2 - 60) / 5;
  rows.push({ kp, ki, kd, score, a, b });
}
rows.sort((x, y) => x.score - y.score);
const fmt = (r) =>
  `Kp ${r.kp} Ki ${r.ki} Kd ${r.kd} | 150F: warm ${r.a.warm.toFixed(0)}m over ${r.a.over.toFixed(1)}F miss ${r.a.miss.toFixed(1)}F` +
  ` | 225F: warm ${r.b.warm.toFixed(0)}m over ${r.b.over.toFixed(1)}F miss ${r.b.miss.toFixed(1)}F | ${((r.a.swh + r.b.swh) / 2).toFixed(0)} switches/h`;
console.log(`oven ${JSON.stringify({ Cc: M.Cc, Ua: M.Ua, Ce: M.Ce, Ge: M.Ge, tauS: M.tauS })}`);
rows.slice(0, Number(args.top || 6)).forEach((r) => console.log(fmt(r)));
console.log("\nApply live: mosquitto_pub -t masterbuilt/710/set/pid -m '{\"id\":\"t\",\"value\":{\"kp\":3,\"ki\":0.35,\"kd\":5}}'");
