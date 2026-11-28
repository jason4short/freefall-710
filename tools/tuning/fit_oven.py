#!/usr/bin/env python3
"""Fit a two-node oven model to a logged heat run.

Model (SI, temperatures in C):
    element:  Ce dTe/dt = P*relay - Ge (Te - Tc)
    cabinet:  Cc dTc/dt = Ge (Te - Tc) - (Ua + door) (Tc - Tamb)
    sensor:   tau dTs/dt = Tc - Ts            (the reported chamber temperature)

P is fixed (default 800 W; only the ratios matter). The fit adjusts Cc, Ua, Ce,
Ge and tau by coordinate descent to minimise the RMS error against `temp`.

Input: a log from log_cook.sh ("HH:MM:SS masterbuilt/710/<topic> <payload>").
Uses the `temp`, `relay` and `door` topics; ambient defaults to the first reading.

    tools/tuning/fit_oven.py tools/tuning/data/2026-11-27_run1_150F.log
    tools/tuning/fit_oven.py run.log --from 17:18:00 --to 17:45:00 --ambient-f 62

Feed the result to tune_pid.mjs. Stdlib only.
"""

import argparse
import math


def seconds(hms):
    h, m, s = map(int, hms.split(":"))
    return h * 3600 + m * 60 + s


def load(path, t_from=None, t_to=None):
    temps, relay, door = [], [], []
    for line in open(path):
        parts = line.split(maxsplit=2)
        if len(parts) < 3:
            continue
        t, topic, payload = seconds(parts[0]), parts[1], parts[2].strip()
        if (t_from is not None and t < t_from) or (t_to is not None and t > t_to):
            continue
        key = topic.rsplit("masterbuilt/710/", 1)[-1]
        if key == "temp" and payload != "null":
            temps.append((t, (float(payload) - 32) / 1.8))
        elif key == "relay":
            relay.append((t, payload == "true"))
        elif key == "door":
            door.append((t, payload == "open"))
    return temps, relay, door


def state_at(events, t):
    on = False
    for tt, v in events:
        if tt > t:
            break
        on = v
    return on


def rms_error(params, temps, relay, door, amb, power, door_ua):
    cc, ua, ce, ge, tau = params
    te = tc = ts = amb
    t, end, i, err, n = temps[0][0], temps[-1][0], 0, 0.0, 0
    while t <= end:
        on = state_at(relay, t)
        q = ge * (te - tc)
        te += ((power if on else 0.0) - q) / ce
        tc += (q - (ua + (door_ua if state_at(door, t) else 0.0)) * (tc - amb)) / cc
        ts += (tc - ts) / tau
        while i < len(temps) and temps[i][0] <= t:
            err += (temps[i][1] - ts) ** 2
            n += 1
            i += 1
        t += 1
    return math.sqrt(err / max(n, 1))


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("log")
    ap.add_argument("--from", dest="t_from", help="start time HH:MM:SS")
    ap.add_argument("--to", dest="t_to", help="end time HH:MM:SS")
    ap.add_argument("--ambient-f", type=float, help="outside air, F (default: first reading)")
    ap.add_argument("--power-w", type=float, default=800.0)
    ap.add_argument("--door-ua", type=float, default=40.0, help="extra loss with the door open, W/C")
    a = ap.parse_args()
    temps, relay, door = load(a.log, a.t_from and seconds(a.t_from), a.t_to and seconds(a.t_to))
    if len(temps) < 10 or not relay:
        raise SystemExit("need temp and relay readings in the log")
    amb = (a.ambient_f - 32) / 1.8 if a.ambient_f is not None else temps[0][1]

    names = ["Cc J/K", "Ua W/K", "Ce J/K", "Ge W/K", "sensor tau s"]
    p = [3000.0, 2.0, 800.0, 10.0, 20.0]
    best = rms_error(p, temps, relay, door, amb, a.power_w, a.door_ua)
    step = [0.3] * 5
    for _ in range(80):
        improved = False
        for k in range(5):
            for f in (1 + step[k], 1 / (1 + step[k])):
                q = p[:]
                q[k] *= f
                if q[4] < 1:
                    continue
                e = rms_error(q, temps, relay, door, amb, a.power_w, a.door_ua)
                if e < best:
                    best, p, improved = e, q, True
        if not improved:
            step = [s * 0.6 for s in step]
        if max(step) < 0.01:
            break

    print(f"RMS error {best:.2f} C over {len(temps)} readings, ambient {amb * 1.8 + 32:.0f} F, P {a.power_w:.0f} W")
    for name, v in zip(names, p):
        print(f"  {name:13s} {v:9.2f}")
    print(f"  element lag  {p[2] / p[3]:9.0f} s (Ce/Ge)")
    for f in (150, 225):
        duty = p[1] * ((f - 32) / 1.8 - amb) / a.power_w
        print(f"  hold {f} F needs ~{duty * 100:.0f}% duty (linear loss; real ovens lose more when hot)")
    print(f"\ntune_pid.mjs --oven '{{\"Cc\":{p[0]:.0f},\"Ua\":{p[1]:.2f},\"Ce\":{p[2]:.0f},\"Ge\":{p[3]:.2f},\"tauS\":{p[4]:.0f}}}'")


if __name__ == "__main__":
    main()
