/**
 * timechart.js — A minimal multi-series time series chart library
 * No dependencies. Vanilla Canvas 2D.
 *
 * Usage:
 *   const chart = new TimeChart(canvas, config);
 *   chart.update(samples);    // replace all data and redraw
 *   chart.addSample(sample);  // append one sample and redraw
 *   chart.clear();            // clear all data
 *   chart.sortSamples();      // re-sort plotted samples chronologically and redraw
 *   chart.resize();           // force redraw (if you resize the canvas manually)
 *   chart.getSamples();       // snapshot of plotted samples (for export)
 *   chart.getSeriesNames();   // configured series names
 *   chart.destroy();          // disconnect ResizeObserver
 *
 * ── Config ────────────────────────────────────────────────────────────────────
 * {
 *   series: {
 *     "CPU Temp": { color: "#e74c3c", dash: [],     yAxis: "left",  smooth: true  },
 *     "Fan":      { color: "#3498db", dash: [6, 3], yAxis: "right", smooth: false },
 *   },
 *
 *   // Y-axis range. Omit (or set to null) for auto-scaling.
 *   // Supply { min, max } to pin the scale and disable auto-scaling.
 *   yLeft:  null,                  // auto-scale
 *   yRight: { min: 0, max: 100 },  // fixed 0–100
 *
 *   padding:        { top: 12, right: 60, bottom: 24, left: 60 },  // optional; bottom is x-axis only — legend height added automatically
 *   xMinSpan:       0,             // minimum X-axis span in ms (e.g. 60000 for 1 min)
 *   maxSamples:     500,
 *
 *   font:           "11px monospace",  // any CSS font string
 *   background:     "#f5f5f5",         // area outside the plot axes
 *   plotBackground: "#ffffff",         // area inside the plot axes
 *   gridColor:      "#e0e0e0",
 *   axisColor:      "#555555",
 * }
 *
 * ── Sample ────────────────────────────────────────────────────────────────────
 * {
 *   time: <ms timestamp | Date>,
 *   "CPU Temp": 72.4,
 *   "Fan": 65,
 *   // Omit a key (or set null/undefined) to leave a gap in that series line.
 * }
 */

(function (root, factory) {
  if (typeof module !== "undefined" && module.exports) {
    module.exports = factory();
  } else {
    root.TimeChart = factory();
  }
})(typeof globalThis !== "undefined" ? globalThis : this, function () {

  // ─── Helpers ────────────────────────────────────────────────────────────────

  function niceInterval(range, targetTicks) {
    if (range === 0) return 1;
    const rough      = range / targetTicks;
    const magnitude  = Math.pow(10, Math.floor(Math.log10(rough)));
    const normalized = rough / magnitude;
    let nice;
    if      (normalized < 1.5) nice = 1;
    else if (normalized < 3.5) nice = 2;
    else if (normalized < 7.5) nice = 5;
    else                       nice = 10;
    return nice * magnitude;
  }

  function generateTicks(min, max, targetTicks) {
    const interval = niceInterval(max - min, targetTicks);
    const start    = Math.ceil(min / interval) * interval;
    const ticks    = [];
    for (let v = start; v <= max + interval * 0.001; v += interval)
      ticks.push(parseFloat(v.toPrecision(10)));
    return ticks;
  }

  function formatValue(v) {
    if (Math.abs(v) >= 1e6)  return v.toExponential(2);
    if (Math.abs(v) >= 1000) return v.toLocaleString(undefined, { maximumFractionDigits: 1 });
    if (Number.isInteger(v)) return String(v);
    return v.toPrecision(4).replace(/\.?0+$/, "");
  }

  function formatTime(ms, spanMs) {
    const d = new Date(ms);
    if (spanMs <= 2 * 60 * 1000)
      return d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", second: "2-digit" });
    if (spanMs <= 2 * 60 * 60 * 1000)
      return d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
    if (spanMs <= 2 * 24 * 60 * 60 * 1000)
      return d.toLocaleDateString([], { month: "short", day: "numeric" })
           + " " + d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
    return d.toLocaleDateString([], { month: "short", day: "numeric" });
  }

  function lerp(value, inMin, inMax, outMin, outMax) {
    if (inMin === inMax) return (outMin + outMax) / 2;
    return outMin + (value - inMin) / (inMax - inMin) * (outMax - outMin);
  }

  function padRange(min, max, fraction) {
    const span = max - min || 1;
    return { min: min - span * fraction, max: max + span * fraction };
  }

  // Monotone cubic Hermite (Fritsch–Carlson) through pts [[x,y], ...].
  // Prevents overshoot at step changes while staying smooth elsewhere.
  // Caller must have called beginPath().
  function smoothPath(ctx, pts) {
    if (pts.length === 0) return;
    ctx.moveTo(pts[0][0], pts[0][1]);
    if (pts.length < 3) {
      for (let i = 1; i < pts.length; i++) ctx.lineTo(pts[i][0], pts[i][1]);
      return;
    }

    const n = pts.length;
    const dx = new Array(n - 1);
    const m  = new Array(n - 1);
    for (let i = 0; i < n - 1; i++) {
      dx[i] = pts[i + 1][0] - pts[i][0];
      m[i]  = dx[i] !== 0 ? (pts[i + 1][1] - pts[i][1]) / dx[i] : 0;
    }

    const t = new Array(n);
    t[0]     = m[0];
    t[n - 1] = m[n - 2];
    for (let i = 1; i < n - 1; i++) {
      if (m[i - 1] * m[i] <= 0) {
        t[i] = 0;
      } else {
        t[i] = (m[i - 1] + m[i]) / 2;
        const maxAbs = 3 * Math.min(Math.abs(m[i - 1]), Math.abs(m[i]));
        if (Math.abs(t[i]) > maxAbs) t[i] = Math.sign(t[i]) * maxAbs;
      }
    }

    for (let i = 0; i < n - 1; i++) {
      const p1 = pts[i], p2 = pts[i + 1];
      const h  = dx[i] / 3;
      ctx.bezierCurveTo(
        p1[0] + h, p1[1] + t[i]     * h,
        p2[0] - h, p2[1] - t[i + 1] * h,
        p2[0],     p2[1],
      );
    }
  }

  // ─── TimeChart ───────────────────────────────────────────────────────────────

  class TimeChart {
    constructor(canvas, config) {
      if (!(canvas instanceof HTMLCanvasElement))
        throw new Error("TimeChart: first argument must be an HTMLCanvasElement");
      this._canvas  = canvas;
      this._ctx     = canvas.getContext("2d");
      this._cfg     = this._normalizeConfig(config || {});
      this._samples = [];
      this._view = null;
      this._onWheel = event => {
        const g = this._geometry;
        if (!g || !event.deltaY) return;
        const rect = canvas.getBoundingClientRect();
        const x = event.clientX - rect.left, y = event.clientY - rect.top;
        if (x < g.px0 || x > g.px1 || y < g.py0 || y > g.py1) return;
        event.preventDefault();
        const fraction = (x - g.px0) / (g.px1 - g.px0);
        const anchor = g.tMin + fraction * (g.tMax - g.tMin);
        const span = (g.tMax - g.tMin) * Math.exp(Math.sign(event.deltaY) * 0.2);
        this.setTimeWindow(anchor - span * fraction, anchor + span * (1 - fraction));
      };
      canvas.addEventListener("wheel", this._onWheel, { passive: false });
      /** Series the user has hidden by clicking the legend. */
      this._hidden = new Set();
      /** Legend hit boxes from the last draw, for click testing. */
      this._legendHits = [];
      this._inspectSeries = null;
      this._pointer = null;
      this._hoverFrame = null;
      // Separate overlay avoids repainting all history on every mouse movement.
      this._overlay = document.createElement("canvas");
      this._overlay.setAttribute("aria-hidden", "true");
      Object.assign(this._overlay.style, { position: "absolute", pointerEvents: "none" });
      canvas.parentElement.appendChild(this._overlay);
      this._onPointerMove = event => {
        const rect = canvas.getBoundingClientRect();
        this._pointer = { x: event.clientX - rect.left, y: event.clientY - rect.top };
        canvas.style.cursor = this._legendHitAt(event) ? "pointer" : "crosshair";
        this._scheduleHover();
      };
      this._onPointerLeave = () => { this._pointer = null; this._scheduleHover(); };
      canvas.addEventListener("pointermove", this._onPointerMove);
      canvas.addEventListener("pointerleave", this._onPointerLeave);
      canvas.addEventListener("pointercancel", this._onPointerLeave);

      // The legend is drawn onto the canvas, so there are no DOM nodes to bind to -
      // clicks are hit-tested against boxes recorded while drawing.
      canvas.addEventListener("click", (event) => {
        const name = this._legendHitAt(event);
        if (!name) return;
        if (this._hidden.has(name)) {
          this._hidden.delete(name);
        } else {
          this._hidden.add(name);
        }
        this._draw();
      });

      if (typeof ResizeObserver !== "undefined") {
        this._ro = new ResizeObserver(() => requestAnimationFrame(() => this._draw()));
        this._ro.observe(canvas);
      }
    }

    /// Which legend entry, if any, sits under a mouse event.
    _legendHitAt(event) {
      const rect = this._canvas.getBoundingClientRect();
      // Hit boxes are in CSS pixels, matching `getBoundingClientRect`; the canvas
      // backing store may be scaled by devicePixelRatio but the boxes are not.
      const x = event.clientX - rect.left;
      const y = event.clientY - rect.top;
      return (
        this._legendHits.find(
          (h) => x >= h.x && x <= h.x + h.w && y >= h.y - h.h / 2 && y <= h.y + h.h / 2
        )?.name ?? null
      );
    }

    // ── Public API ─────────────────────────────────────────────────────────────

    update(samples) {
      this._samples = samples.map(s => this._normalizeSample(s));
      this._trimSamples();
      this._draw();
    }

    addSample(sample, redraw = true) {
      this._samples.push(this._normalizeSample(sample));
      this._trimSamples();
      if (redraw) this._draw();
    }

    clear()   { this._samples = []; this._view = null; this._draw(); }
    resize()  { this._draw(); }

    // Re-sort the plotted samples into chronological order and redraw. Useful
    // after appending samples that arrived out of order (e.g. a late packet or a
    // backfill), which would otherwise draw as a line that jumps backwards.
    sortSamples() {
      this._samples.sort((a, b) => a.time - b.time);
      this._draw();
    }

    // Snapshot of the plotted data (shallow copies, chronological order) and the
    // configured series names — used for exporting the current chart to CSV.
    getSamples()     { return this._samples.map(s => ({ ...s })); }
    getSeriesNames() { return Object.keys(this._cfg.series); }

    setEmptyMessage(msg) { this._cfg.emptyMessage = msg; this._draw(); }
    setShowLegend(show) {
      show = !!show;
      if (show === this._cfg.showLegend) return;  // called every scroll event; skip no-op redraws
      this._cfg.showLegend = show;
      this._draw();
    }
    setInspectSeries(name) {
      this._inspectSeries = Object.hasOwn(this._cfg.series, name) ? name : null;
      this._scheduleHover();
    }

    getTimeWindow() {
      const times = this._samples.map(s => s.time).filter(Number.isFinite);
      if (!times.length) return null;
      let min = Infinity, max = -Infinity;
      for (const t of times) { min = Math.min(min, t); max = Math.max(max, t); }
      return { min, max, start: this._view ? this._view.start : min, end: this._view ? this._view.end : max };
    }

    setTimeWindow(start, end) {
      const bounds = this.getTimeWindow();
      if (!bounds || !Number.isFinite(start) || !Number.isFinite(end) || end <= start) return;
      const full = bounds.max - bounds.min;
      if (full <= 0) return;
      const span = Math.min(full, Math.max(Math.min(10000, full), end - start));
      start = Math.max(bounds.min, Math.min(bounds.max - span, start));
      this._view = span >= full ? null : { start, end: start + span };
      this._draw();
    }

    resetZoom() { this._view = null; this._draw(); }

    _scheduleHover() {
      if (this._hoverFrame != null) return;
      this._hoverFrame = requestAnimationFrame(() => {
        this._hoverFrame = null;
        this._drawHover();
      });
    }

    // Binary-search by time, then expand until horizontal distance alone exceeds
    // the best screen-space distance. No interpolation across gaps or curves.
    _nearestPoint(pointer) {
      const g = this._geometry;
      if (!g || pointer.x < g.px0 || pointer.x > g.px1 || pointer.y < g.py0 || pointer.y > g.py1) return null;
      const samples = this._inspectionSamples;
      const target = lerp(pointer.x, g.px0, g.px1, g.tMin, g.tMax);
      let low = 0, high = samples.length;
      while (low < high) {
        const mid = (low + high) >>> 1;
        if (samples[mid].time < target) low = mid + 1; else high = mid;
      }
      const names = Object.keys(this._cfg.series).filter(name =>
        !this._hidden.has(name) && (!this._inspectSeries || name === this._inspectSeries));
      let best = null, distance = Infinity;
      const visit = i => {
        const sample = samples[i];
        const x = lerp(sample.time, g.tMin, g.tMax, g.px0, g.px1);
        const dx2 = (x - pointer.x) ** 2;
        if (dx2 > distance) return false;
        for (const name of names) {
          const value = sample[name], series = this._cfg.series[name];
          const range = series.yAxis === "right" ? g.rightRange : g.leftRange;
          if (!Number.isFinite(value) || !range) continue;
          const y = lerp(value, range.min, range.max, g.py1, g.py0);
          if (y < g.py0 || y > g.py1) continue;
          const d = dx2 + (y - pointer.y) ** 2;
          if (d < distance) {
            distance = d;
            best = { name, value, time: sample.time, x, y, axis: series.yAxis, color: series.color };
          }
        }
        return true;
      };
      for (let i = low; i < samples.length && visit(i); i++);
      for (let i = low - 1; i >= 0 && visit(i); i--);
      return best;
    }

    _drawHover() {
      const overlay = this._overlay, ctx = overlay.getContext("2d");
      const dpr = window.devicePixelRatio || 1;
      ctx.setTransform(1, 0, 0, 1, 0, 0);
      ctx.clearRect(0, 0, overlay.width, overlay.height);
      const point = this._pointer && this._nearestPoint(this._pointer);
      if (!point) return;
      const g = this._geometry;
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      ctx.font = this._cfg.font;
      ctx.strokeStyle = point.color;
      ctx.lineWidth = 1;
      ctx.setLineDash([4, 3]);
      ctx.beginPath();
      ctx.moveTo(point.x, g.py0); ctx.lineTo(point.x, g.py1);
      ctx.moveTo(g.px0, point.y); ctx.lineTo(g.px1, point.y);
      ctx.stroke(); ctx.setLineDash([]);
      ctx.fillStyle = point.color;
      ctx.beginPath(); ctx.arc(point.x, point.y, 4, 0, Math.PI * 2); ctx.fill();
      const label = (text, x, y, align = "center") => {
        const width = Math.min(ctx.measureText(text).width + 10, g.W);
        let left = align === "right" ? x - width : align === "left" ? x : x - width / 2;
        left = Math.max(0, Math.min(g.W - width, left));
        const top = Math.max(0, Math.min(g.H - 18, y));
        ctx.fillStyle = this._cfg.background;
        ctx.fillRect(left, top, width, 18);
        ctx.strokeRect(left, top, width, 18);
        ctx.fillStyle = point.color; ctx.textAlign = "center"; ctx.textBaseline = "middle";
        ctx.fillText(text, left + width / 2, top + 9, width - 4);
      };
      label(new Date(point.time).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", second: "2-digit" }), point.x, g.py1 + 2);
      const unit = point.axis === "right" ? "%" : (this._cfg.temperatureUnit ? `°${this._cfg.temperatureUnit()}` : "");
      label(`${point.value.toFixed(2)}${unit}`, point.axis === "right" ? g.px1 : g.px0, point.y - 9,
        point.axis === "right" ? "left" : "right");
      label(point.name, (g.px0 + g.px1) / 2, g.py0 + 3);
    }

    destroy() {
      this._canvas.removeEventListener("wheel", this._onWheel);
      if (this._ro) this._ro.disconnect();
      if (this._hoverFrame != null) cancelAnimationFrame(this._hoverFrame);
      this._canvas.removeEventListener("pointermove", this._onPointerMove);
      this._canvas.removeEventListener("pointerleave", this._onPointerLeave);
      this._canvas.removeEventListener("pointercancel", this._onPointerLeave);
      this._overlay.remove();
    }

    // ── Config ─────────────────────────────────────────────────────────────────

    _normalizeConfig(cfg) {
      const DEFAULT_COLORS = [
        "#e74c3c","#3498db","#2ecc71","#f39c12",
        "#9b59b6","#1abc9c","#e67e22","#34495e",
      ];
      const series = {};
      let ci = 0;
      for (const [name, opts] of Object.entries(cfg.series || {})) {
        series[name] = {
          color:  opts.color  || DEFAULT_COLORS[ci++ % DEFAULT_COLORS.length],
          dash:   opts.dash   || [],
          yAxis:  opts.yAxis  || "left",
          smooth: opts.smooth !== false,
          // Painted last, so a series carrying identical values cannot hide it.
          // Must be carried through here: this normaliser drops anything it does not
          // name, which silently defeated the flag when it was first added.
          top:    !!opts.top,
        };
      }

      const parseYAxis = (v) => {
        if (!v) return null;
        if (typeof v.min === "number" && typeof v.max === "number")
          return { fixed: true, min: v.min, max: v.max };
        if (typeof v.minSpan === "number")
          return { fixed: false, minSpan: v.minSpan };
        return null;
      };

      return {
        series,
        yLeft:          parseYAxis(cfg.yLeft),
        yRight:         parseYAxis(cfg.yRight),
        padding:        { top: 12, right: 60, bottom: 24, left: 60, ...cfg.padding },
        xMinSpan:       cfg.xMinSpan       || 0,
        maxSamples:     cfg.maxSamples     || 1000,
        font:           cfg.font           || "11px monospace",
        background:     cfg.background     || "#f5f5f5",
        plotBackground: cfg.plotBackground || "#ffffff",
        gridColor:      cfg.gridColor      || "#e0e0e0",
        axisColor:      cfg.axisColor      || "#555555",
        emptyMessage:   cfg.emptyMessage   || "No data",
        showLegend:     cfg.showLegend !== false,
        temperatureUnit: cfg.temperatureUnit,
        onViewChange: cfg.onViewChange,
      };
    }

    _normalizeSample(s) {
      const out = { ...s };
      out.time  = s.time instanceof Date ? s.time.getTime() : Number(s.time);
      return out;
    }

    _trimSamples() {
      const max = this._cfg.maxSamples;
      if (this._samples.length > max)
        this._samples = this._samples.slice(this._samples.length - max);
    }

    // ── Drawing ────────────────────────────────────────────────────────────────

    _draw() {
      const canvas = this._canvas;
      const ctx    = this._ctx;
      const cfg    = this._cfg;

      const dpr  = window.devicePixelRatio || 1;
      const cssW = canvas.clientWidth  || canvas.width;
      const cssH = canvas.clientHeight || canvas.height;
      // Only reallocate the backing store when the size changes; other redraws
      // (scroll, new samples) reuse it. setTransform is absolute, so the scale
      // stays correct whether or not we resized this frame.
      if (canvas.width !== cssW * dpr || canvas.height !== cssH * dpr) {
        canvas.width  = cssW * dpr;
        canvas.height = cssH * dpr;
      }
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);

      const W = cssW, H = cssH;

      // Set font before legend measurement so measureText is accurate.
      ctx.font = cfg.font;

      // Compute how many rows the legend needs, then fold that height into pad.bottom
      // so the plot area automatically shrinks to make room.
      const seriesNames = Object.keys(cfg.series);
      // Hidden series still appear in the legend - that is how you unhide them - but
      // are excluded from drawing *and* from the axis ranges, so hiding a hot series
      // rescales the axis rather than leaving dead space above the rest.
      const visible = seriesNames.filter((n) => !this._hidden.has(n));
      // Paint order is deliberately *not* declaration order: a series marked `top` is
      // drawn last so it cannot be hidden by another carrying identical values. Kept
      // separate from `seriesNames`, which drives the legend and the axis ranges and
      // should stay in declaration order. `sort` is stable, so everything else keeps
      // its relative position.
      const paintOrder = [...visible].sort(
        (a, b) => (cfg.series[a].top ? 1 : 0) - (cfg.series[b].top ? 1 : 0)
      );
      const legendRows  = cfg.showLegend
        ? this._buildLegendRows(ctx, seriesNames, W, cfg.padding)
        : [];
      const pad = {
        ...cfg.padding,
        bottom: cfg.padding.bottom + (legendRows.length ? legendRows.length * 16 + 4 : 0),
      };

      const px0 = pad.left, py0 = pad.top;
      const py1 = H - pad.bottom;

      // Outer (canvas) background
      ctx.fillStyle = cfg.background;
      ctx.fillRect(0, 0, W, H);

      const hasData    = this._samples.length >= 2;
      const leftSeries = visible.filter(n => cfg.series[n].yAxis !== "right");
      const rightSeries = visible.filter(n => cfg.series[n].yAxis === "right");

      // Y ranges: fixed config takes priority, auto-scale from data, or fallback [0,1]
      const autoExtent = (names) => {
        let mn = Infinity, mx = -Infinity;
        for (const s of this._samples)
          for (const n of names)
            if ((!this._view || (s.time >= this._view.start && s.time <= this._view.end)) && Number.isFinite(s[n])) { mn = Math.min(mn, s[n]); mx = Math.max(mx, s[n]); }
        if (!isFinite(mn)) mn = 0;
        if (!isFinite(mx)) mx = 1;
        return padRange(mn, mx, 0.08);
      };

      const resolveRange = (axisCfg, names) => {
        if (axisCfg && axisCfg.fixed) return axisCfg;
        const range = autoExtent(names);
        const minSpan = axisCfg && axisCfg.minSpan;
        if (minSpan && (range.max - range.min) < minSpan) {
          const center = (range.min + range.max) / 2;
          return { min: center - minSpan / 2, max: center + minSpan / 2 };
        }
        return range;
      };

      const leftRange  = resolveRange(cfg.yLeft, leftSeries);
      const rightRange = rightSeries.length ? resolveRange(cfg.yRight, rightSeries) : null;

      // If no right-axis series, reclaim the right padding
      const px1 = W - (rightSeries.length ? pad.right : 12);

      // Plot-area background (inside the axes)
      ctx.fillStyle = cfg.plotBackground;
      ctx.fillRect(px0, py0, px1 - px0, py1 - py0);

      // Y grid + tick labels (always drawn)
      const yTicksLeft = generateTicks(leftRange.min, leftRange.max, 6);
      this._drawYAxis(ctx, yTicksLeft, leftRange, px0, px1, py0, py1, "left", cfg);

      if (rightRange) {
        const yTicksRight = generateTicks(rightRange.min, rightRange.max, 6);
        this._drawYAxis(ctx, yTicksRight, rightRange, px0, px1, py0, py1, "right", cfg);
      }

      // Time extents and X axis — only when data is present
      let tMin, tMax, spanMs;
      if (hasData) {
        let lo = Infinity, hi = -Infinity;
        for (const s of this._samples) {
          if (s.time < lo) lo = s.time;
          if (s.time > hi) hi = s.time;
        }
        tMax   = hi;
        tMin   = Math.min(lo, hi - cfg.xMinSpan);
        if (this._view) {
          const span = Math.min(hi - lo, this._view.end - this._view.start);
          if (span > 0) {
            const start = Math.max(lo, Math.min(hi - span, this._view.start));
            this._view = { start, end: start + span };
            tMin = start; tMax = start + span;
          } else this._view = null;
        }
        spanMs = tMax - tMin || 1;
        this._drawXAxis(ctx, tMin, tMax, spanMs, px0, px1, py0, py1, cfg);
      }

      // Plot border drawn after grid so it sits on top cleanly
      ctx.strokeStyle = cfg.axisColor;
      ctx.lineWidth   = 1;
      ctx.setLineDash([]);
      ctx.strokeRect(px0, py0, px1 - px0, py1 - py0);

      if (hasData) {
        // Series lines, clipped to the plot area
        ctx.save();
        ctx.beginPath();
        ctx.rect(px0, py0, px1 - px0, py1 - py0);
        ctx.clip();

        for (const name of paintOrder) {
          const serCfg = cfg.series[name];
          const yRange = serCfg.yAxis === "right" ? rightRange : leftRange;

          ctx.beginPath();
          ctx.strokeStyle = serCfg.color;
          ctx.lineWidth   = 1.5;
          ctx.setLineDash(serCfg.dash);

          const seg = [];
          const flushSeg = () => {
            if (!seg.length) return;
            if (serCfg.smooth) {
              smoothPath(ctx, seg);
            } else {
              ctx.moveTo(seg[0][0], seg[0][1]);
              for (let i = 1; i < seg.length; i++) ctx.lineTo(seg[i][0], seg[i][1]);
            }
            seg.length = 0;
          };
          for (const sample of this._samples) {
            const v = sample[name];
            if (v == null) { flushSeg(); continue; }
            seg.push([
              lerp(sample.time, tMin, tMax, px0, px1),
              lerp(v, yRange.min, yRange.max, py1, py0),
            ]);
          }
          flushSeg();
          ctx.stroke();
        }

        ctx.restore();
      } else {
        this._drawEmptyMessage(ctx, (px0 + px1) / 2, (py0 + py1) / 2, cfg);
      }

      ctx.setLineDash([]);

      if (cfg.showLegend) this._drawLegend(ctx, cfg, W, H, pad, legendRows);
      this._geometry = hasData ? { W, H, px0, px1, py0, py1, tMin, tMax, leftRange, rightRange } : null;
      this._inspectionSamples = this._samples.filter(s => Number.isFinite(s.time) && s.time >= tMin && s.time <= tMax).sort((a, b) => a.time - b.time);
      const overlay = this._overlay;
      overlay.width = canvas.width; overlay.height = canvas.height;
      Object.assign(overlay.style, { left: `${canvas.offsetLeft}px`, top: `${canvas.offsetTop}px`, width: `${W}px`, height: `${H}px` });
      this._drawHover();
      if (cfg.onViewChange) cfg.onViewChange(this.getTimeWindow());
    }

    _drawYAxis(ctx, ticks, range, px0, px1, py0, py1, side, cfg) {
      ctx.font         = cfg.font;
      ctx.fillStyle    = cfg.axisColor;
      ctx.textBaseline = "middle";
      const isLeft     = side === "left";
      const tickLen    = 5, labelGap = 4;

      for (const v of ticks) {
        const y = lerp(v, range.min, range.max, py1, py0);
        if (y < py0 - 1 || y > py1 + 1) continue;

        ctx.strokeStyle = cfg.gridColor;
        ctx.lineWidth   = 1;
        ctx.setLineDash([]);
        ctx.beginPath(); ctx.moveTo(px0, y); ctx.lineTo(px1, y); ctx.stroke();

        ctx.strokeStyle = cfg.axisColor;
        ctx.beginPath();
        if (isLeft) { ctx.moveTo(px0, y); ctx.lineTo(px0 - tickLen, y); }
        else        { ctx.moveTo(px1, y); ctx.lineTo(px1 + tickLen, y); }
        ctx.stroke();

        ctx.textAlign = isLeft ? "right" : "left";
        ctx.fillText(formatValue(v), isLeft ? px0 - tickLen - labelGap : px1 + tickLen + labelGap, y);
      }
    }

    _drawXAxis(ctx, tMin, tMax, spanMs, px0, px1, py0, py1, cfg) {
      ctx.font         = cfg.font;
      ctx.fillStyle    = cfg.axisColor;
      ctx.textAlign    = "center";
      ctx.textBaseline = "top";

      // Target a tick density based on label width, but niceInterval rounds to
      // a "nice" step that may land finer than requested — so also guard each
      // label at draw time and skip any that would collide with the previous.
      const labelW      = ctx.measureText(formatTime(tMax, spanMs)).width;
      const targetTicks = Math.max(2, Math.floor((px1 - px0) / (labelW + 24)));
      const interval    = niceInterval(spanMs, targetTicks);
      const start       = Math.ceil(tMin / interval) * interval;
      const tickLen     = 5;
      const minLabelGap = 12;

      let lastLabelRight = -Infinity;
      for (let t = start; t <= tMax + interval * 0.001; t += interval) {
        const x = lerp(t, tMin, tMax, px0, px1);
        if (x < px0 - 1 || x > px1 + 1) continue;

        ctx.strokeStyle = cfg.gridColor;
        ctx.lineWidth   = 1;
        ctx.setLineDash([]);
        ctx.beginPath(); ctx.moveTo(x, py0); ctx.lineTo(x, py1); ctx.stroke();

        ctx.strokeStyle = cfg.axisColor;
        ctx.beginPath(); ctx.moveTo(x, py1); ctx.lineTo(x, py1 + tickLen); ctx.stroke();

        const label = formatTime(t, spanMs);
        const halfW = ctx.measureText(label).width / 2;
        if (x - halfW >= lastLabelRight + minLabelGap) {
          ctx.fillText(label, x, py1 + tickLen + 3);
          lastLabelRight = x + halfW;
        }
      }
    }

    _buildLegendRows(ctx, names, W, pad) {
      const swatchW = 24, gap = 8, itemGap = 18;
      const availW  = W - pad.left - pad.right;
      const rows    = [];
      let row = [], rowW = 0;
      for (const name of names) {
        const itemW  = swatchW + gap + ctx.measureText(name).width;
        const needed = rowW > 0 ? rowW + itemGap + itemW : itemW;
        if (row.length > 0 && needed > availW) {
          rows.push({ items: row, width: rowW });
          row = []; rowW = 0;
        }
        row.push(name);
        rowW = rowW > 0 ? rowW + itemGap + itemW : itemW;
      }
      if (row.length) rows.push({ items: row, width: rowW });
      return rows;
    }

    _drawLegend(ctx, cfg, W, H, pad, rows) {
      const swatchW = 24, gap = 8, itemGap = 18, rowHeight = 16;
      ctx.font         = cfg.font;
      ctx.textBaseline = "middle";
      this._legendHits = [];

      const availW = W - pad.left - pad.right;

      // Anchor block to the bottom of the canvas, stacking rows upward.
      const startY = H - 4 - rowHeight / 2 - (rows.length - 1) * rowHeight;

      for (let ri = 0; ri < rows.length; ri++) {
        const { items, width } = rows[ri];
        const y = startY + ri * rowHeight;
        let x = pad.left + (availW - width) / 2;

        for (const name of items) {
          const s = cfg.series[name];
          const hidden = this._hidden.has(name);
          const textW = ctx.measureText(name).width;
          const itemW = swatchW + gap + textW;

          ctx.save();
          // Hidden entries stay legible but clearly off, rather than vanishing -
          // an entry you cannot see is an entry you cannot click to restore.
          if (hidden) ctx.globalAlpha = 0.35;
          ctx.strokeStyle = s.color; ctx.lineWidth = 2; ctx.setLineDash(s.dash);
          ctx.beginPath(); ctx.moveTo(x, y); ctx.lineTo(x + swatchW, y); ctx.stroke();

          ctx.fillStyle = cfg.axisColor;
          ctx.textAlign = "left";
          ctx.setLineDash([]);
          ctx.fillText(name, x + swatchW + gap, y);
          if (hidden) {
            // Struck through, so the state reads at a glance and does not rely on
            // colour alone.
            ctx.strokeStyle = cfg.axisColor;
            ctx.lineWidth = 1;
            ctx.beginPath();
            ctx.moveTo(x + swatchW + gap, y);
            ctx.lineTo(x + swatchW + gap + textW, y);
            ctx.stroke();
          }
          ctx.restore();

          this._legendHits.push({ name, x, y, w: itemW, h: rowHeight });
          x += itemW + itemGap;
        }
      }
    }

    _drawEmptyMessage(ctx, cx, cy, cfg) {
      ctx.save();
      ctx.fillStyle    = cfg.axisColor;
      ctx.font         = "bold 1.4rem sans-serif";
      ctx.textAlign    = "center";
      ctx.textBaseline = "middle";
      ctx.globalAlpha  = 0.85;
      ctx.fillText(cfg.emptyMessage, cx, cy);
      ctx.restore();
    }
  }

  return TimeChart;
});