# Tuning the 710 heater from real data

How the PID gains were set, and how to redo it for another oven or season.

1. **Log a heat run.** Start from cold, set a temperature, let it warm up, overshoot
   and settle, ideally with a door opening:

   ```sh
   tools/tuning/log_cook.sh <broker-ip> > tools/tuning/data/my_run.log
   ```

2. **Fit the oven model** to the warm-up and coast (not hours of steady hold, where
   the element and cabinet capacities trade off against each other):

   ```sh
   tools/tuning/fit_oven.py tools/tuning/data/my_run.log --to 17:43:00
   ```

   On `data/2026-11-27_run1_150F.log` this gives 0.96 C RMS: element ~900 J/K behind
   ~4.3 W/K, cabinet ~4.4 kJ/K, sensor lag ~72 s, loss ~4.5 W/K. The 225 F runs needed
   ~35 % more loss (`Ua` ~5.75), since the oven loses more when hot.

3. **Sweep gains** on that model (the same simulation as `../thermal_bench.html`):

   ```sh
   node tools/tuning/tune_pid.mjs --oven '{"Cc":4775,"Ua":5.75,"Ce":804,"Ge":4.5,"tauS":75}'
   ```

4. **Try the winner live** without reflashing, and watch a run:

   ```sh
   mosquitto_pub -h <broker-ip> -t masterbuilt/710/set/pid \
     -m '{"id":"t","value":{"kp":3,"ki":0.35,"kd":5}}'
   ```

   Then make it the default in `src/heater.rs` (`DEFAULT_TUNING`) and update the
   closed-loop tests' oven.

## What the 2026-11-27 runs showed

| Run | Gains (Kp / Ki / Kd) | Result |
|---|---|---|
| 1, 62 → 150 F | 3 / 0.1 / 0 | 9.5 min warm-up, 14 F overshoot: the slow element keeps heating after the relay opens |
| 2, 86 → 225 F | 3 / 0.05 / 10 | no overshoot, stalled 4–10 F short (integral too weak) |
| 3, 88 → 225 F | 3 / 0.2 / 6, then 3 / 0.35 / 5 live | reached 225 F, no overshoot |

`data/` has runs 1 and 3 (MQTT topics with timestamps). Derivative acts on a 30 s
smoothed rise rate; without the smoothing the relay chatters on sensor noise.
