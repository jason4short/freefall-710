
(function (root, factory) {
  if (typeof module !== "undefined" && module.exports) {
    module.exports = factory();
  } else {
    root.FreeFallApp = factory();
  }
})(typeof globalThis !== "undefined" ? globalThis : this, function () {
  function try_get(obj, key) {
    if (!(key in obj)) {
      throw new Error(`Object missing field: ${key}`);
    }
    return obj[key];
  }

  const CAL_CURVE_MAX_POINTS = 16;

  const CAL_CURVE_PRESETS = {
    "Gravity 560": [
      { temp_c: 10.0, offset_c: 0.0 },
      { temp_c: 107.0, offset_c: 16.667 },
      { temp_c: 204.0, offset_c: 16.667 },
      { temp_c: 316.0, offset_c: 0.0 }
    ],
    "Gravity 800": [
      { temp_c: 10.0, offset_c: 0.0 },
      { temp_c: 107.0, offset_c: 16.667 },
      { temp_c: 204.0, offset_c: 16.667 },
      { temp_c: 316.0, offset_c: 22.778 }
    ],
    "Gravity 1150": [
      { temp_c: 37.7778, offset_c: -3.8889 },
      { temp_c: 54.4444, offset_c: -5.5556 },
      { temp_c: 107.2222, offset_c: -13.8889 },
      { temp_c: 135.0, offset_c: -19.4444 },
      { temp_c: 162.7778, offset_c: -27.7778 },
      { temp_c: 190.5556, offset_c: -33.3333 },
      { temp_c: 329.4444, offset_c: -33.3333 },
      { temp_c: 357.2222, offset_c: -41.6667 },
      { temp_c: 371.1111, offset_c: -33.3333 }
    ],
    "Gravity XT": [
      { temp_c: 37.7778, offset_c: -3.8889 },
      { temp_c: 54.4444, offset_c: -5.5556 },
      { temp_c: 107.2222, offset_c: -13.8889 },
      { temp_c: 135.0, offset_c: -19.4444 },
      { temp_c: 162.7778, offset_c: -27.7778 },
      { temp_c: 190.5556, offset_c: -33.3333 },
      { temp_c: 329.4444, offset_c: -33.3333 },
      { temp_c: 357.2222, offset_c: -41.6667 },
      { temp_c: 371.1111, offset_c: 33.3333 }
    ]
  };

  // First descendant with the given class (the ubiquitous element lookup here).
  const first = (el, cls) => el.getElementsByClassName(cls)[0];

  // Apply control on Enter key in the associated input boxes
  const addOnEnterListener = (input, apply) => {
    input.addEventListener('keydown', (e) => {
      if (e.key === 'Enter') {
        e.preventDefault();
        apply();
      }
    });
  };

  function getChartCardShrinkAmount() {
    const probe = document.createElement('div');
    probe.style.position = 'absolute';
    probe.style.visibility = 'hidden';
    probe.style.width = 'calc(var(--chart-card-max-height) - var(--chart-card-min-height))';
    document.documentElement.appendChild(probe);
    const px = probe.getBoundingClientRect().width;
    probe.remove();
    return px * 0.5;
  }

  // Four-step signal meter for the WiFi dropdown.
  const signalMeter = (dbm) => {
    const level = dbm >= -65 ? 4 : dbm >= -75 ? 3 : dbm >= -80 ? 2 : 1;
    return "▰".repeat(level) + "▱".repeat(4 - level);
  };

  function inputModifiedListener(control) {
    control.controlModifiedTime = Date.now();
    if (control.controlInput) control.controlInput.classList.toggle("modified", true);
    if (control.controlInputHour) control.controlInputHour.classList.toggle("modified", true);
    if (control.controlInputMinute) control.controlInputMinute.classList.toggle("modified", true);
  }

  function nameInputModifiedListener(control) {
    control.nameModifiedTime = Date.now();
    control.nameInput.classList.toggle("modified", true);
  }

  class FreeFallApp {
    constructor(api_uri, update_period, elements) {
      this.apiUri = api_uri;
      this.api = new FreeFallAPI(api_uri);
      this.update_period = update_period;
      this.tempUnit = 'F'; // Default to Fahrenheit, will be updated when config is fetched
      this.wifiScanned = false; // Whether a scan has populated the SSID list this page load
      this.inputTimeout = 30000;
      this.historyThreshold = 60000; // 1 minute history reload threshold

      // Populate object with element references
      try {
        this.statusBar = try_get(elements, "statusBar");
        this.tabBar = try_get(elements, "tabBar");
        this.tabButtons = try_get(elements, "tabButtons");
        this.stickyTop = try_get(elements, "stickyTop");
        this.chart = try_get(elements, "chart");
        this.chartDownload = try_get(elements, "chartDownload");
        const se = try_get(elements, "controlStatusElements");
        const pe = try_get(se, "probe");

        const powerToggle = try_get(se, "powerToggle");
        const fanPauseToggle = try_get(se, "fanPauseToggle");
        const grillTempStatus = try_get(se, "grillTempStatus");
        const grillTempControl = try_get(se, "grillTempControl");
        const timerStatus = try_get(se, "timerStatus");
        const timerControl = try_get(se, "timerControl");
        const thermocoupleStatus = try_get(se, "thermocoupleStatus");
        const fanStatus = try_get(se, "fanStatus");

        this.controlStatusControls = {
          power: {
            input: first(powerToggle, "toggle-switch").getElementsByTagName("input")[0],
            label: first(powerToggle, "toggle-label"),
          },
          fanPause: {
            input: first(fanPauseToggle, "toggle-switch").getElementsByTagName("input")[0],
            label: first(fanPauseToggle, "toggle-label"),
          },
          lid: {
            statusValue: first(try_get(se, "lidStatus"), "card-value"),
            statusUnit: null,
          },
          grillTemp: {
            statusValue: first(grillTempStatus, "card-value"),
            statusUnit: first(grillTempStatus, "card-unit"),
            controlInput: first(grillTempControl, "card-value"),
            controlUnit: first(grillTempControl, "card-unit"),
            controlApply: first(grillTempControl, "apply-btn"),
            controlDisable: first(grillTempControl, "disable-btn"),
            controlModifiedTime: null,
          },
          timer: {
            statusValue: first(timerStatus, "card-value"),
            statusUnit: null,
            controlInputHour: timerControl.getElementsByClassName("card-value")[0],
            controlInputMinute: timerControl.getElementsByClassName("card-value")[1],
            controlUnit: null,
            controlApply: first(timerControl, "apply-btn"),
            controlDisable: first(timerControl, "disable-btn"),
            controlModifiedTime: null,
          },
          probes: pe.map((p, index) => ({
            alarmTemp: null,
            statusValue: first(p.status, "card-value"),
            statusUnit: first(p.status, "card-unit"),
            statusSub: first(p.status.parentElement, "card-sub"),
            controlInput: first(p.control, "card-value"),
            controlUnit: first(p.control, "card-unit"),
            nameInput: first(p.control, "card-name-input"),
            controlApply: first(p.control, "apply-btn"),
            controlDisable: first(p.control, "disable-btn"),
            defaultName: `Probe ${index + 1}`,
            controlModifiedTime: null,
            nameModifiedTime: null,
          })),
          thermocouple: {
            statusValue: first(thermocoupleStatus, "card-value"),
            statusUnit: first(thermocoupleStatus, "card-unit"),
          },
          fan: {
            statusValue: first(fanStatus, "card-value"),
            statusUnit: first(fanStatus, "card-unit"),
          }
        };

        this.configControls = try_get(elements, "configElements");
        let lidSwitchToggle = try_get(this.configControls, "lidSwitch");
        this.configControls.lidSwitch = {
          input: first(lidSwitchToggle, "toggle-switch").getElementsByTagName("input")[0],
          label: first(lidSwitchToggle, "toggle-label"),
        };
        let tempUnitToggle = try_get(this.configControls, "tempUnit");
        let displayAutoCycleToggle = try_get(this.configControls, "displayAutoCycle");
        this.configControls.displayAutoCycle = {
          input: first(displayAutoCycleToggle, "toggle-switch").getElementsByTagName("input")[0],
          label: first(displayAutoCycleToggle, "toggle-label"),
        };

        this.configControls.tempUnit = {
          input: first(tempUnitToggle, "toggle-switch").getElementsByTagName("input")[0],
          label: first(tempUnitToggle, "toggle-label"),
        };
        let wifiModeToggle = try_get(this.configControls.wifi, "mode");
        this.configControls.wifi.mode = {
          input: first(wifiModeToggle, "toggle-switch").getElementsByTagName("input")[0],
          label: first(wifiModeToggle, "toggle-label"),
        };
        let wifiAuthToggle = try_get(this.configControls.wifi, "authMode");
        this.configControls.wifi.authMode = {
          input: first(wifiAuthToggle, "toggle-switch").getElementsByTagName("input")[0],
          label: first(wifiAuthToggle, "toggle-label"),
        };
        let feedbackSourceToggles = try_get(this.configControls, "feedbackSource");
        this.configControls.feedbackSource = {
          thermocouple: {
            input: first(feedbackSourceToggles.thermocouple, "toggle-switch").getElementsByTagName("input")[0],
            label: first(feedbackSourceToggles.thermocouple, "toggle-label"),
          },
          probe: feedbackSourceToggles.probe.map(toggle => ({
            input: first(toggle, "toggle-switch").getElementsByTagName("input")[0],
            label: first(toggle, "toggle-label"),
          })),
          combine: feedbackSourceToggles.combine,
        };

        this.spinnerButtons = try_get(elements, "spinnerButtons");
        this.tempUnitLabels = try_get(elements, "tempUnitLabels");
      } catch (error) {
        console.error("Initialization Error:", error);
        return;
      }

      // Create time cart
      this.plot = new TimeChart(chart, {
        temperatureUnit: () => this.tempUnit,
        onViewChange: range => {
          const start = document.getElementById("chartZoomStart"), end = document.getElementById("chartZoomEnd");
          const span = range ? range.max - range.min : 0;
          start.disabled = end.disabled = span <= 0;
          start.value = span > 0 ? Math.round((range.start - range.min) / span * 1000) : 0;
          end.value = span > 0 ? Math.round((range.end - range.min) / span * 1000) : 1000;
          this.updateChartRangeTrack(start, end);
          document.getElementById("chartZoomRange").textContent = range
            ? `${new Date(range.start).toLocaleString()} – ${new Date(range.end).toLocaleString()}`
            : "Scroll to zoom · drag time handles to select a window";
        },
        yLeft: { minSpan: 25 }, // Auto-scale with a minimum 25°F span
        yRight: { min: -5, max: 105 },
        xMinSpan:       10 * 60 * 1000, // 10 minutes
        padding:        { top: 5, right: 30, bottom: 30, left: 30  },  // optional
        maxSamples:     10000,

        font:           "0.7rem sans-serif",  // any CSS font string (family required)
        background:     "#161b22",         // area outside the plot axes
        plotBackground: "#161b22",         // area inside the plot axes
        gridColor:      "#30363d",
        axisColor:      "#8b949e",
        emptyMessage:   "Loading…",  // shown until the history endpoint responds
        // `top: true` paints a series last. "Grill Temperature" and
        // "Thermocouple Temperature" carry the *same number* whenever the thermocouple
        // is the only feedback source - the normal case - so without this the grill
        // line was completely hidden beneath the grey thermocouple line. Declaration
        // order is left alone because it drives the legend and the CSV columns, where
        // the grill temperature belongs first.
        series: {
           "Grill Temperature":          { color: '#e74c3c', dash: [],     yAxis: 'left', top: true },
           "Grill Set Temperature":       { color: '#e74c3c', dash: [6, 3], yAxis: 'left',  smooth: false, top: true },
           "Thermocouple Temperature":    { color: '#95a5a6', dash: [],     yAxis: 'left'  },
           "Fan Speed":                   { color: '#9b59b6', dash: [],     yAxis: 'right' },
           "Probe 1 Temperature":         { color: '#3498db', dash: [],     yAxis: 'left'  },
           "Probe 1 Target Temperature":  { color: '#3498db', dash: [6, 3], yAxis: 'left',  smooth: false },
           "Probe 2 Temperature":         { color: '#2ecc71', dash: [],     yAxis: 'left'  },
           "Probe 2 Target Temperature":  { color: '#2ecc71', dash: [6, 3], yAxis: 'left',  smooth: false },
           "Probe 3 Temperature":         { color: '#f39c12', dash: [],     yAxis: 'left'  },
           "Probe 3 Target Temperature":  { color: '#f39c12', dash: [6, 3], yAxis: 'left',  smooth: false },
           "Probe 4 Temperature":         { color: '#1abc9c', dash: [],     yAxis: 'left'  },
           "Probe 4 Target Temperature":  { color: '#1abc9c', dash: [6, 3], yAxis: 'left',  smooth: false }
        }
      });
      const inspectSelect = document.getElementById("chartInspect");
      const zoomStart = document.getElementById("chartZoomStart"), zoomEnd = document.getElementById("chartZoomEnd");
      const changeZoom = event => {
        const range = this.plot.getTimeWindow();
        if (!range) return;
        const span = range.max - range.min;
        if (Number(zoomStart.value) >= Number(zoomEnd.value)) {
          if (event.target === zoomStart) zoomStart.value = Math.max(0, Number(zoomEnd.value) - 1);
          else zoomEnd.value = Math.min(1000, Number(zoomStart.value) + 1);
        }
        this.plot.setTimeWindow(range.min + span * Number(zoomStart.value) / 1000,
          range.min + span * Number(zoomEnd.value) / 1000);
      };
      zoomStart.addEventListener("input", changeZoom);
      zoomEnd.addEventListener("input", changeZoom);
      document.getElementById("chartZoomReset").addEventListener("click", () => this.plot.resetZoom());
      this.updateChartRangeTrack(zoomStart, zoomEnd);
      for (const name of this.plot.getSeriesNames()) {
        const option = document.createElement("option");
        option.value = name; option.textContent = name;
        inspectSelect.appendChild(option);
      }
      inspectSelect.addEventListener("change", () => this.plot.setInspectSeries(inspectSelect.value));
      this.chartDownload.addEventListener("click", () => this.downloadChartData());

      // Set up handlers for scroll/shrinking of the UI
      window.addEventListener("scroll", () => {
        this.updateChartCardShrink();
        this.updateTabSelection();
      }, { passive: true });
      window.addEventListener("resize", () => {
        this.chartCardShinkDistance = getChartCardShrinkAmount();
        this.updateChartCardShrink();
        this.updateTabSelection();
      });

      this.stickyResizeObserver = new ResizeObserver(() => {
        document.documentElement.style.setProperty(
          '--sticky-height', `${this.stickyTop.offsetHeight}px`);
      });
      this.stickyResizeObserver.observe(this.stickyTop);

      // Initial update of scroll position
      this.chartCardShinkDistance = getChartCardShrinkAmount();
      this.updateChartCardShrink();
      this.updateTabSelection();

      // Initialize spinner buttons
      this.spinnerButtons.forEach(button => {
        const target = document.getElementById(button.dataset.target);
        let zeroPad = target.classList.contains("zero-pad");
        button.addEventListener("click", () => {
          if (button.textContent === "+") {
            target.stepUp();
          } else {
            target.stepDown();
          }
          if (zeroPad) {
            target.value = Number(target.value).toString().padStart(2, '0');
          }
          target.dispatchEvent(new Event('change'));
        });

        if (zeroPad) {
          target.addEventListener("input", () => {
            target.value = Number(target.value).toString().padStart(2, '0');
          });
        }
      });

      // Register input modified listeners
      for (const e of ['input', 'change']) {
        this.controlStatusControls.grillTemp.controlInput.addEventListener(e, () => inputModifiedListener(this.controlStatusControls.grillTemp));
        this.controlStatusControls.timer.controlInputHour.addEventListener(e, () => inputModifiedListener(this.controlStatusControls.timer));
        this.controlStatusControls.timer.controlInputMinute.addEventListener(e, () => inputModifiedListener(this.controlStatusControls.timer));
        this.controlStatusControls.probes.forEach((probe) => probe.controlInput.addEventListener(e, () => inputModifiedListener(probe)));
        this.controlStatusControls.probes.forEach((probe) => probe.nameInput.addEventListener(e, () => nameInputModifiedListener(probe)));
      }

      // Register control button handlers
      this.controlStatusControls.power.input.addEventListener('change', (e) => this.applyPowerState(e.target.checked));
      this.controlStatusControls.fanPause.input.addEventListener('change', (e) => this.applyFanPauseState(e.target.checked));
      this.controlStatusControls.grillTemp.controlDisable.addEventListener('click', () => this.applyGrillTempControl(this.controlStatusControls.grillTemp, true));
      this.controlStatusControls.grillTemp.controlApply.addEventListener('click', () => this.applyGrillTempControl(this.controlStatusControls.grillTemp, false));
      addOnEnterListener(this.controlStatusControls.grillTemp.controlInput, () => this.applyGrillTempControl(this.controlStatusControls.grillTemp, false));
      this.controlStatusControls.timer.controlDisable.addEventListener('click', () => this.applyTimerControl(this.controlStatusControls.timer, true));
      this.controlStatusControls.timer.controlApply.addEventListener('click', () => this.applyTimerControl(this.controlStatusControls.timer, false));
      addOnEnterListener(this.controlStatusControls.timer.controlInputHour, () => this.applyTimerControl(this.controlStatusControls.timer, false));
      addOnEnterListener(this.controlStatusControls.timer.controlInputMinute, () => this.applyTimerControl(this.controlStatusControls.timer, false));
      this.controlStatusControls.probes.forEach((probe, index) => {
        probe.controlDisable.addEventListener('click', () => this.applyProbeTempControl(probe, index, true));
        probe.controlApply.addEventListener('click', () => this.applyProbeTempControl(probe, index, false));
        addOnEnterListener(probe.controlInput, () => this.applyProbeTempControl(probe, index, false));
        addOnEnterListener(probe.nameInput, () => this.applyProbeTempControl(probe, index, false));
      })

      // Register config button handlers
      this.configControls.lidSwitch.input.addEventListener('change', () => this.updateLidSwitchToggleLabel());
      this.configControls.displayAutoCycle.input.addEventListener('change', () => this.updateDisplayAutoCycleToggleLabel());
      this.configControls.tempUnit.input.addEventListener('change', () => this.updateTempUnitToggleLabel());
      this.configControls.wifi.mode.input.addEventListener('change', () => this.updateWifiModeToggleLabel());
      this.configControls.wifi.authMode.input.addEventListener('change', () => this.updateWifiAuthToggleLabel());
      this.configControls.feedbackSource.thermocouple.input.addEventListener('change', () => this.updateConfigToggleLabel(this.configControls.feedbackSource.thermocouple, "Off", "On"));
      this.configControls.feedbackSource.probe.forEach(p => p.input.addEventListener('change', () => this.updateConfigToggleLabel(p, "Off", "On")));
      this.configControls.wifi.ssid.addEventListener('click', () => this.openWifiSSIDPicker());
      this.configControls.wifi.ssid.addEventListener('input', () =>
        this.filterWifiSSIDList(this.configControls.wifi.ssid.value));
      this.configControls.wifi.ssid.addEventListener('keydown', (e) => {
        if (e.key === 'Escape') this.closeWifiSSIDList();
      });
      document.addEventListener('click', (e) => {
        const wifi = this.configControls.wifi;
        if (e.target !== wifi.ssid && !wifi.scan.contains(e.target)
            && !wifi.ssidList.contains(e.target)) {
          this.closeWifiSSIDList();
        }
      });
      this.configControls.wifi.scan.addEventListener('click', () => this.scanWifiNetworks());
      this.configControls.wifi.passwordVisibility.addEventListener('click', () => this.configControls.wifi.password.type = this.configControls.wifi.password.type === 'password' ? 'text' : 'password');
      this.configControls.reboot.addEventListener('click', () => {
        this.api.reboot().then(() => {
          this.showStatus("Reboot command sent");
        }).catch(error => {
          this.showStatus(`Error sending reboot command: ${error.message}`, "error");
        });
      });
      const calCurve = this.configControls.tcCal.curve;
      calCurve.addFirst.addEventListener('click', () => {
        this.addCalCurveRow(null, calCurve.rows.firstElementChild).getElementsByTagName("input")[0].focus();
      });
      for (const name of Object.keys(CAL_CURVE_PRESETS)) {
        calCurve.presets.add(new Option(name, name));
      }
      calCurve.presets.addEventListener('change', () => {
        this.setCalCurve(CAL_CURVE_PRESETS[calCurve.presets.value]);
        calCurve.presets.selectedIndex = 0;
      });
      this.configControls.firmwareUpload.addEventListener('click', () => this.uploadFirmware());
      this.configControls.save.addEventListener('click', () => this.saveConfig());
    }

    async start() {
      // Start UI updates
      await this.updateConfig();
      this.lastUpdateTime = null;
      await this.updateControlStatus();
      setInterval(() => this.updateControlStatus(), this.update_period * 1000);
    }

    // Status bar helper method
    showStatus(message, type = "success") {
      console.log(`[${type}] ${message}`);
      this.statusBar.textContent = message;
      this.statusBar.className = `status-bar ${type}`;
      this.statusBar.classList.remove("hidden");
      setTimeout(() => { this.statusBar.className = 'status-bar hidden'; }, (type === 'success' ? 3000 : 30000));
    }

    // Scroll update handlers
    updateChartCardShrink() {
      const past = -this.stickyTop.previousElementSibling.getBoundingClientRect().bottom;
      const p = Math.min(Math.max(past / this.chartCardShinkDistance, 0), 1);
      this.plot.setShowLegend(p < 0.6);
      document.documentElement.style.setProperty('--chart-card-shrink-pct', p);
    }

    updateTabSelection() {
      const tabBottom = this.tabBar.getBoundingClientRect().bottom + 1;
      let foundActive = false;
      this.tabButtons.forEach((button, i) => {
        const section = document.getElementById(button.dataset.target);
        if (section.getBoundingClientRect().bottom <= tabBottom) {
          button.classList.remove("active");
        } else if (!foundActive) {
          button.classList.add("active");
          foundActive = true;
        } else {
          button.classList.remove("active");
        }
      });
    }

    buildSample(time, status) {
      const t = (v) => this.tempCtoConfigUnit(v);
      const sample = {
        "time": time,
        "Grill Temperature": t(status.current_temp_c),
        "Grill Set Temperature": t(status.set_temp_c),
        "Fan Speed": status.fan_speed_pct,
        "Thermocouple Temperature": t(status.thermocouple_temp_c),
      };
      for (let i = 0; i < status.probe_set_temp_c.length; i++) {
        sample[`Probe ${i + 1} Temperature`] = t(status.probe_temp_c[i]);
        sample[`Probe ${i + 1} Target Temperature`] = t(status.probe_set_temp_c[i]);
      }
      return sample;
    }

    // Periodic update task
    async updateControlStatus() {
      let refresh_history = false;
      let refresh_duration = null;
      if (this.lastUpdateTime === null)  {
        refresh_history = true;
      } else {
        refresh_history = ((Date.now() - this.lastUpdateTime) > this.historyThreshold);
        refresh_duration = ((Date.now() - this.update_period) - this.lastUpdateTime);
      }

      let updateSucceeded = true;
      const statusData = await this.api.getStatus().then(statusData => {
        try {
          this.updateTempUnitLabels();
          this.setPowerState(statusData.power_on);
          this.setFanPauseState(statusData.fan_pause);
          this.updateTempStatus(this.controlStatusControls.grillTemp, statusData.current_temp_c);
          this.updateTimerStatus(this.controlStatusControls.timer, statusData.timer_remaining_s);
          this.controlStatusControls.probes.forEach((probe, index) => this.updateTempStatus(probe, statusData.probe_temp_c[index]));
          this.controlStatusControls.probes.forEach((probe, index) => this.updateProbeName(probe, statusData.probe_name[index]));
          this.updateTempStatus(this.controlStatusControls.thermocouple, statusData.thermocouple_temp_c);
          this.controlStatusControls.fan.statusValue.textContent = statusData.fan_speed_pct.toFixed(0);
          this.updateLidStatus(this.controlStatusControls.lid, statusData.lid_open);
          this.updateTempControl(this.controlStatusControls.grillTemp, statusData.set_temp_c);
          this.updateTimerControl(this.controlStatusControls.timer, statusData.timer_duration_s);
          this.controlStatusControls.probes.forEach((probe, index) => this.updateTempControl(probe, statusData.probe_set_temp_c[index]));
        } catch (error) {
          this.showStatus(`Error updating status: ${error.message}`, "error");
        }
        return statusData;
      }).catch(error => {
        this.showStatus(`Error fetching status: ${error.message}`, "error");
        updateSucceeded = false;
      });

      this.plot.addSample(this.buildSample(Date.now(), statusData));
      if (updateSucceeded) {
        this.lastUpdateTime = Date.now();
      }

      if (refresh_history) {
        const snapshotTime = Date.now();
        await this.api.getHistory(refresh_duration).then(historyData => {
          try {
            // /api/history is returned newest-first; reverse so addSample receives
            // them in chronological order.
            for (const sample of historyData.reverse()) {
              const sampleTime = snapshotTime - sample.age * 1000;
              this.plot.addSample(this.buildSample(sampleTime, sample, sample), false);
            }
            this.plot.sortSamples();
          } catch (error) {
            this.showStatus(`Error updating history: ${error.message}`, "error");
          }
        }).catch(error => {
          this.showStatus(`Error fetching history: ${error.message}`, "error");
        });
      }
    }

    setPowerState(on) {
      this.controlStatusControls.power.input.checked = on;
      this.controlStatusControls.power.label.textContent = on ? "ON" : "OFF";
      this.controlStatusControls.power.label.classList.toggle("alarm", !on);
    }

    applyPowerState(on) {
      this.setPowerState(on);
      this.api.setControl({'power_on': on}).then(() => {
        this.showStatus(`Power state set`);
      }).catch(error => {
        this.showStatus(`Error setting power state: ${error.message}`, "error");
      });
    }

    setFanPauseState(paused) {
      this.controlStatusControls.fanPause.input.checked = paused;
      this.controlStatusControls.fanPause.label.textContent = paused ? "Paused" : "Pause";
      this.controlStatusControls.fanPause.label.classList.toggle("alarm", paused);
    }

    applyFanPauseState(paused) {
      this.setFanPauseState(paused);
      this.api.setControl({'fan_pause': paused}).then(() => {
        this.showStatus(paused ? `Fan paused` : `Fan resumed`);
      }).catch(error => {
        this.showStatus(`Error setting fan pause: ${error.message}`, "error");
      });
    }

    tempCtoConfigUnit(temp_c) {
      if (temp_c === null || temp_c === undefined) {
        return null;
      } else if (this.tempUnit === 'C') {
        return temp_c;
      } else if (this.tempUnit === 'F') {
        return ((temp_c * 9) / 5) + 32;
      } else {
        return null;
      }
    }

    formatTemp(temp) {
      if (temp === null || temp === undefined) {
        return '--';
      } else {
        return this.tempCtoConfigUnit(temp).toFixed(1);
      }
    }

    updateTempStatus(control, temp) {
      control.statusValue.textContent = this.formatTemp(temp);
      control.statusValue.classList.toggle(
        "alarm",
        (temp !== null) && (control.alarmTemp !== undefined) && (control.alarmTemp !== null) && (temp >= control.alarmTemp));
    }

    updateTempControl(control, temp) {
      // Only update the input if it's not in a modified state
      if ((control.controlModifiedTime === null) ||
          ((Date.now() - control.controlModifiedTime) > this.inputTimeout)) {
        control.controlInput.value = this.formatTemp(temp);
        control.controlInput.classList.toggle("modified", false);
        control.controlModifiedTime = null;
      }

      // Always update alarm temp
      if (control.alarmTemp !== undefined) {
        control.alarmTemp = temp;
      }
    }

    applyGrillTempControl(control, disable) {
      let value = null
      if (!disable && (control.controlInput.value !== null) && (control.controlInput.value.toString().trim() !== '')) {
        value = Number(control.controlInput.value.toString().trim())
        if (!Number.isFinite(value)) {
          value = null;
        } else if (this.tempUnit === 'F') {
          value = ((value - 32) * 5) / 9;
        }
      }

      this.api.setControl({'set_temp_c': value}).then(() => {
        control.controlInput.classList.toggle("modified", false);
        control.controlModifiedTime = null;
        this.updateTempControl(control, value);
        this.showStatus(`Grill temperature set`);
      }).catch(error => {
        this.showStatus(`Error setting grill temperature: ${error.message}`, "error");
      });
    }

    updateProbeName(control, name) {
      control.statusSub.textContent = `${name || control.defaultName} temperature`;

      // Only update the input if it's not in a modified state
      if ((control.nameModifiedTime === null) ||
          ((Date.now() - control.nameModifiedTime) > this.inputTimeout)) {
        control.nameInput.value = name || '';
        control.nameInput.classList.toggle("modified", false);
        control.nameModifiedTime = null;
      }
    }

    applyProbeTempControl(control, probe_idx, disable) {
      let value = null
      if (!disable && (control.controlInput.value !== null) && (control.controlInput.value.toString().trim() !== '')) {
        value = Number(control.controlInput.value.toString().trim())
        if (!Number.isFinite(value)) {
          value = null;
        } else if (this.tempUnit === 'F') {
          value = ((value - 32) * 5) / 9;
        }
      }

      const payload = { 'probe_set_temp_c': { [probe_idx]: value } };
      let name = null;
      if (!disable) {
        // Apply sets the name alongside the temperature; an empty box clears it.
        const trimmed = control.nameInput.value.toString().trim();
        name = trimmed === '' ? null : trimmed;
        payload.probe_name = { [probe_idx]: name };
      }

      this.api.setControl(payload).then(() => {
        control.controlInput.classList.toggle("modified", false);
        control.controlModifiedTime = null;
        this.updateTempControl(control, value);
        if (!disable) {
          this.updateProbeName(control, name);
          control.nameInput.classList.toggle("modified", false);
          control.nameModifiedTime = null;
        }
        this.showStatus(`Probe temperature set`);
      }).catch(error => {
        this.showStatus(`Error setting probe temperature: ${error.message}`, "error");
      });
    }

    updateTimerStatus(control, time) {
      let time_str = '';
      if (time === null || time === undefined) {
        time_str = '--:--:--';
      } else {
        const hours = Math.floor(time / 3600);
        const minutes = Math.floor((time % 3600) / 60);
        const seconds = Math.floor(time % 60);
        time_str = `${hours.toString().padStart(2, '0')}:${minutes.toString().padStart(2, '0')}:${seconds.toString().padStart(2, '0')}`;
      }
      control.statusValue.textContent = time_str;
      control.statusValue.classList.toggle("alarm", (time !== null) && (time == 0));
    }

    updateTimerControl(control, time) {
      if ((control.controlModifiedTime === null) ||
          ((Date.now() - control.controlModifiedTime) > this.inputTimeout)) {
        // Only update the input if it's not in a modified state
        if (time === null || time === undefined) {
          control.controlInputHour.value = "";
          control.controlInputMinute.value = "";
        } else {
          control.controlInputHour.value = Math.floor(time / 3600).toString().padStart(2, '0');
          control.controlInputMinute.value = Math.floor((time % 3600) / 60).toString().padStart(2, '0');
        }
        control.controlInputHour.classList.toggle("modified", false);
        control.controlInputMinute.classList.toggle("modified", false);
        control.controlModifiedTime = null;
      }
    }

    applyTimerControl(control, disable) {
      let value = null
      if (!disable) {
        let hours = ((control.controlInputHour.value === null) || (control.controlInputHour.value.toString().trim() === '')) ? 0 : Number(control.controlInputHour.value.toString().trim());
        let minutes = ((control.controlInputMinute.value === null) || (control.controlInputMinute.value.toString().trim() === '')) ? 0 : Number(control.controlInputMinute.value.toString().trim());
        if (!((hours === 0) && (minutes == 0)) && Number.isFinite(hours) && Number.isFinite(minutes)) {
          value = ((hours * 60) + minutes) * 60;
        }
      }

      this.api.setControl({'timer_duration_s': value}).then(() => {
        control.controlInputHour.classList.toggle("modified", false);
        control.controlInputMinute.classList.toggle("modified", false);
        control.controlModifiedTime = null;
        this.updateTimerControl(control, value);
        this.showStatus(`Timer set`);
      }).catch(error => {
        this.showStatus(`Error setting timer: ${error.message}`, "error");
      });
    }

    updateLidStatus(control, state) {
      control.statusValue.textContent = state ? "Open" : "Closed";
      control.statusValue.classList.toggle("alarm", state);
    }

    updateChartRangeTrack(start, end) {
      const track = document.getElementById("chartTimeTrack");
      track.style.setProperty("--range-start", `${Number(start.value) / 10}%`);
      track.style.setProperty("--range-end", `${Number(end.value) / 10}%`);
      // Keep the start thumb reachable when the two handles overlap at the end.
      start.style.zIndex = Number(start.value) > 980 ? '2' : '0';
    }

    updateConfigToggleLabel(control, labelFalse, labelTrue) {
      control.label.textContent = control.input.checked ? labelTrue : labelFalse;
    }
    updateLidSwitchToggleLabel() { this.updateConfigToggleLabel(this.configControls.lidSwitch, "Off", "On"); }
    updateDisplayAutoCycleToggleLabel() { this.updateConfigToggleLabel(this.configControls.displayAutoCycle, "Off", "On"); }
    updateTempUnitToggleLabel() { this.updateConfigToggleLabel(this.configControls.tempUnit, "°C", "°F"); }
    updateWifiModeToggleLabel() {
      this.updateConfigToggleLabel(this.configControls.wifi.mode, "Access Point", "Station");
    }
    updateWifiAuthToggleLabel() {
      this.updateConfigToggleLabel(this.configControls.wifi.authMode, "Open", "WPA2");
      this.configControls.wifi.password.disabled = !this.configControls.wifi.authMode.input.checked;
    }

    // Fill the SSID panel from a scan. Each row is a button so it is tappable and
    // focusable for free; the name and the indicators are separate spans so they land
    // in their own columns instead of depending on glyph widths to line up.
    populateWifiSSIDOptions(networks) {
      const wifi = this.configControls.wifi;
      wifi.ssidList.textContent = "";
      const seen = new Set();
      // Strongest first, and only one entry per SSID: a mesh network shows up once per
      // access point, and the scan itself comes back in no particular order.
      for (const network of [...networks].sort((a, b) => b.signal_strength - a.signal_strength)) {
        // A blank SSID is a hidden network, which can only be joined by typing its name.
        if (!network.ssid || seen.has(network.ssid)) continue;
        seen.add(network.ssid);
        const row = document.createElement("button");
        row.type = "button";
        const name = document.createElement("span");
        name.textContent = network.ssid;
        const meta = document.createElement("span");
        meta.textContent =
          `${signalMeter(network.signal_strength)}${network.password_protected ? " 🔒" : ""}`;
        row.append(name, meta);
        row.addEventListener('click', () => {
          wifi.mode.input.checked = true;
          this.updateWifiModeToggleLabel();
          wifi.ssid.value = network.ssid;
          wifi.authMode.input.checked = network.password_protected;
          this.updateWifiAuthToggleLabel();
          this.closeWifiSSIDList();
        });
        wifi.ssidList.appendChild(row);
      }
    }

    // Show the panel, unless there is nothing to show.
    openWifiSSIDList() {
      const list = this.configControls.wifi.ssidList;
      list.hidden = !Array.from(list.children).some(row => !row.hidden);
    }

    closeWifiSSIDList() {
      this.configControls.wifi.ssidList.hidden = true;
    }

    filterWifiSSIDList(typed = "") {
      const wifi = this.configControls.wifi;
      const wanted = typed.trim().toLowerCase();
      for (const row of wifi.ssidList.children) {
        row.hidden = !row.firstChild.textContent.toLowerCase().includes(wanted);
      }
      this.openWifiSSIDList();
    }

    // The first tap on the SSID field runs a scan, so the list fills itself without the
    // user having to find the scan button; later taps just reopen what that scan found.
    // A failed scan leaves the flag clear, so the next tap tries again.
    openWifiSSIDPicker() {
      const wifi = this.configControls.wifi;
      // `scan.disabled` marks a scan already in flight - it will open the list itself.
      if (this.wifiScanned || wifi.scan.disabled) {
        this.filterWifiSSIDList();
        return;
      }
      this.scanWifiNetworks();
    }

    async scanWifiNetworks() {
      const wifi = this.configControls.wifi;
      wifi.scan.disabled = true;
      this.showStatus("Scanning for WiFi networks…");
      try {
        const networks = await this.api.getWifiScan();
        this.populateWifiSSIDOptions(networks);
        this.wifiScanned = true;
        this.showStatus(`Found ${networks.length} WiFi network${networks.length === 1 ? "" : "s"}`);
        this.filterWifiSSIDList();
      } catch (error) {
        this.showStatus(`Error scanning for WiFi networks: ${error.message}`, "error");
      } finally {
        wifi.scan.disabled = false;
      }
    }

    updateTempUnitLabels() {
      this.tempUnitLabels.forEach(label => {
        label.textContent = `°${this.tempUnit}`;
      });
    }

    async updateConfig() {
      await this.api.getConfig().then(configData => {
        try {
          this.configControls.lidSwitch.input.checked = configData.lid_switch_enable;
          this.updateLidSwitchToggleLabel();
          this.configControls.displayAutoCycle.input.checked = configData.display_auto_cycle ?? true;
          this.updateDisplayAutoCycleToggleLabel();
          this.configControls.tempUnit.input.checked = configData.temp_unit_f;
          this.updateTempUnitToggleLabel();
          this.tempUnit = configData.temp_unit_f ? 'F' : 'C';
          this.updateTempUnitLabels();
          this.configControls.wifi.mode.input.checked = configData.wifi_config.station_mode;
          this.updateWifiModeToggleLabel();
          this.configControls.wifi.authMode.input.checked = configData.wifi_config.password_set;
          this.updateWifiAuthToggleLabel();
          this.configControls.feedbackSource.thermocouple.input.checked = configData.feedback_thermocouple;
          this.updateConfigToggleLabel(this.configControls.feedbackSource.thermocouple, "Off", "On");
          this.configControls.feedbackSource.probe.forEach((p, idx) => {
            p.input.checked = configData.feedback_probe[idx];
            this.updateConfigToggleLabel(p, "Off", "On");
          });
          this.configControls.feedbackSource.combine.value = configData.feedback_combine;
          this.configControls.wifi.ssid.value = configData.wifi_config.ssid;
          this.configControls.wifi.password.value = null;
          this.configControls.wifi.mdnsHostname.value = configData.mdns_hostname;
          this.configControls.build.hw_model.textContent = configData.hw_model;
          this.configControls.build.version.textContent = configData.version;
          this.configControls.build.commit.textContent = configData.build_sha;
          this.configControls.build.branch.textContent = configData.build_branch;
          this.configControls.build.time.textContent = configData.build_time;
          this.configControls.build.mac.textContent = configData.mac_address;
          this.configControls.pid.proportional.value = configData.gain_p.toFixed(4);
          this.configControls.pid.integral.value = configData.gain_i.toFixed(4);
          this.configControls.pid.derivative.value = configData.gain_d.toFixed(4);
          this.configControls.pid.integralLimit.value = configData.integral_limit.toFixed(4);
          this.configControls.pid.ffGain.value = configData.ff_gain.toFixed(4);
          this.configControls.pid.ffOffset.value = configData.ff_offset.toFixed(4);
          this.configControls.tcCal.scale.value = configData.thermocouple_cal.scale;
          this.configControls.tcCal.offset.value = configData.thermocouple_cal.offset;
          this.setCalCurve(configData.thermocouple_cal.cal_curve);
          this.configControls.ntcCal.board.t0.value = configData.board_ntc_cal.t0_c;
          this.configControls.ntcCal.board.r0.value = configData.board_ntc_cal.r0_ohm;
          this.configControls.ntcCal.board.beta.value = configData.board_ntc_cal.beta;
          for (const idx of [0, 1, 2, 3]) {
            this.configControls.ntcCal[`probe${idx}`].t0.value = configData.probe_cal[idx].t0_c;
            this.configControls.ntcCal[`probe${idx}`].r0.value = configData.probe_cal[idx].r0_ohm;
            this.configControls.ntcCal[`probe${idx}`].beta.value = configData.probe_cal[idx].beta;
          }
        } catch (error) {
          this.showStatus(`Error updating config: ${error.message}`, "error");
        }
        return configData;
      }).catch(error => {
        this.showStatus(`Error fetching config: ${error.message}`, "error");
      });
    }

    async saveConfig() {
      const feedbackThermocouple = this.configControls.feedbackSource.thermocouple.input.checked;
      const feedbackProbe = this.configControls.feedbackSource.probe.map(p => p.input.checked);
      if (!feedbackThermocouple && !feedbackProbe.some(selected => selected)) {
        this.showStatus("Select at least one temperature feedback source", "error");
        return;
      }

      let calCurve;
      try {
        calCurve = this.readCalCurve();
      } catch (error) {
        this.showStatus(error.message, "error");
        return;
      }
      // Show the points as they are sent, with empty rows dropped
      this.setCalCurve(calCurve);

      let wifi_config = {
          station_mode: this.configControls.wifi.mode.input.checked,
          ssid: this.configControls.wifi.ssid.value,
      };
      if (!this.configControls.wifi.authMode.input.checked) {
        wifi_config.password = "";
      }
      else if (this.configControls.wifi.password.value != "") {
        wifi_config.password = this.configControls.wifi.password.value;
      }

      const newConfigData = {
        lid_switch_enable: this.configControls.lidSwitch.input.checked,
        display_auto_cycle: this.configControls.displayAutoCycle.input.checked,
        temp_unit_f: this.configControls.tempUnit.input.checked,
        feedback_thermocouple: feedbackThermocouple,
        feedback_probe: feedbackProbe,
        feedback_combine: this.configControls.feedbackSource.combine.value,
        wifi_config: wifi_config,
        mdns_hostname: this.configControls.wifi.mdnsHostname.value,
        gain_p: Number(this.configControls.pid.proportional.value),
        gain_i: Number(this.configControls.pid.integral.value),
        gain_d: Number(this.configControls.pid.derivative.value),
        integral_limit: Number(this.configControls.pid.integralLimit.value),
        ff_gain: Number(this.configControls.pid.ffGain.value),
        ff_offset: Number(this.configControls.pid.ffOffset.value),
        thermocouple_cal: {
          scale: Number(this.configControls.tcCal.scale.value),
          offset: Number(this.configControls.tcCal.offset.value),
          cal_curve: calCurve
        },
        board_ntc_cal: {
          t0_c: Number(this.configControls.ntcCal.board.t0.value),
          r0_ohm: Number(this.configControls.ntcCal.board.r0.value),
          beta: Number(this.configControls.ntcCal.board.beta.value)
        },
        probe_cal: [0, 1, 2, 3].map(idx => ({
          t0_c: Number(this.configControls.ntcCal[`probe${idx}`].t0.value),
          r0_ohm: Number(this.configControls.ntcCal[`probe${idx}`].r0.value),
          beta: Number(this.configControls.ntcCal[`probe${idx}`].beta.value)
        }))
      };
      await this.api.setConfig(newConfigData).then(() => {
        this.tempUnit = newConfigData.temp_unit_f ? 'F' : 'C';
        this.showStatus("Configuration saved successfully");
        this.plot.clear();
        this.lastUpdateTime = new Date(0);
      }).catch(error => {
        this.showStatus(`Error saving config: ${error.message}`, "error");
      });
    }


    // Add a thermocouple calibration curve row, optionally filled from a {temp_c, offset_c} point.
    addCalCurveRow(point = null, before = null) {
      const curve = this.configControls.tcCal.curve;
      const row = curve.rowTemplate.content.firstElementChild.cloneNode(true);
      const [temp, offset] = row.getElementsByTagName("input");
      if (point) {
        temp.value = Number(point.temp_c);
        offset.value = Number(point.offset_c);
      }
      const [remove, add] = row.getElementsByTagName("button");
      add.addEventListener('click', () => {
        this.addCalCurveRow(null, row.nextElementSibling).getElementsByTagName("input")[0].focus();
      });
      remove.addEventListener('click', () => {
        row.remove();
        this.updateCalCurveState();
      });
      temp.addEventListener('input', () => this.updateCalCurveState());
      curve.rows.insertBefore(row, before);
      this.updateCalCurveState();
      return row;
    }

    setCalCurve(points) {
      this.configControls.tcCal.curve.rows.replaceChildren();
      points.forEach(point => this.addCalCurveRow(point));
      this.updateCalCurveState();
    }

    // Disable the add buttons when the curve is full and flag rows whose temperature
    // is not above the previous filled row's
    updateCalCurveState() {
      const curve = this.configControls.tcCal.curve;
      const full = curve.rows.children.length >= CAL_CURVE_MAX_POINTS;
      curve.addFirst.disabled = full;
      let prevTemp = null;
      for (const row of curve.rows.children) {
        row.querySelector(".cal-curve-add").disabled = full;
        const tempValue = row.getElementsByTagName("input")[0].value;
        const temp = tempValue === "" ? null : Number(tempValue);
        row.classList.toggle("out-of-order", temp !== null && prevTemp !== null && temp <= prevTemp);
        if (temp !== null) prevTemp = temp;
      }
    }

    // Read the curve rows as points, skipping empty rows. Throws on half-filled rows or
    // temperatures that are not strictly increasing, rather than silently reordering them.
    readCalCurve() {
      const points = [];
      for (const row of this.configControls.tcCal.curve.rows.children) {
        const [temp, offset] = row.getElementsByTagName("input");
        if (temp.value === "" && offset.value === "") continue;
        if (temp.value === "" || offset.value === "") {
          throw new Error("Each correction curve point needs both a temperature and a correction");
        }
        points.push({ temp_c: Number(temp.value), offset_c: Number(offset.value) });
      }
      for (let i = 1; i < points.length; i++) {
        if (points[i].temp_c === points[i - 1].temp_c) {
          throw new Error(`Correction curve has more than one point at ${points[i].temp_c} °C`);
        }
        if (points[i].temp_c < points[i - 1].temp_c) {
          throw new Error("Correction curve points must be in order of increasing temperature");
        }
      }
      return points;
    }

    async uploadFirmware() {
      const file = this.configControls.firmwareFile.files && this.configControls.firmwareFile.files[0];
      if (!file) { this.showStatus("Select a firmware .bin file first.", "error"); return; }

      this.configControls.firmwareFile.disabled = true;
      this.configControls.firmwareUpload.disabled = true;
      this.configControls.firmwareUpload.textContent = "Uploading 0%";

      try {
        await new Promise((resolve, reject) => {
          const xhr = new XMLHttpRequest();
          xhr.open('POST', `${this.apiUri}/ota`);
          xhr.setRequestHeader('Content-Type', 'application/octet-stream');
          xhr.upload.onprogress = (e) => {
            if (e.lengthComputable) {
              this.configControls.firmwareUpload.textContent = `Uploading ${Math.round((e.loaded / e.total) * 100)}%`;
            }
          };
          xhr.upload.onload = () => { this.configControls.firmwareUpload.textContent = "Verifying..."; };
          xhr.onload = () => {
            if (xhr.status >= 200 && xhr.status < 300) { resolve(); return; }
            // The device replies with a short text/plain (or no) body; surface that,
            // but not HTML error pages from a proxy / static dev server / wrong host.
            const ct = (xhr.getResponseHeader('Content-Type') || '').toLowerCase();
            const body = (xhr.responseText || '').trim();
            const detail = body && (ct === '' || ct.startsWith('text/plain')) ? `: ${body}` : '';
            reject(new Error(`HTTP ${xhr.status}${detail}`));
          };
          xhr.onerror = () => reject(new Error("connection lost during upload"));
          xhr.send(file);
        });

        this.configControls.firmwareUpload.textContent = "Rebooting...";
        this.showStatus("Firmware updated. Device is rebooting; this page will reload shortly.", "success");
        setTimeout(() => window.location.reload(), 20000);
      } catch (e) {
        this.configControls.firmwareUpload.textContent = "Upload";
        this.showStatus('Firmware update failed: ' + e.message, "error");
        this.configControls.firmwareUpload.disabled = false;
        this.configControls.firmwareFile.disabled = false;
      }
    }

    downloadChartData() {
      const samples = this.plot.getSamples();
      if (!samples.length) {
        this.showStatus('No chart data to download yet.', 'error');
        return;
      }
      const series = this.plot.getSeriesNames();

      // Quote a CSV field only when it contains a comma, quote, or newline.
      const escape = (v) => {
        const s = String(v);
        return /[",\n\r]/.test(s) ? '"' + s.replace(/"/g, '""') + '"' : s;
      };

      // All temperature series are plotted in °F; fan speed is a percentage.
      const unitFor = (name) => name === 'Fan Speed' ? ' (%)' : ` (°${this.tempUnit})`;
      const rows = [['Time', ...series.map(n => n + unitFor(n))].map(escape).join(',')];
      for (const sample of samples) {
        const cells = [new Date(sample.time).toISOString()];
        for (const name of series) {
          const v = sample[name];
          cells.push(v == null ? '' : v);
        }
        rows.push(cells.map(escape).join(','));
      }

      const blob = new Blob([rows.join('\r\n')], { type: 'text/csv' });
      const url = URL.createObjectURL(blob);
      const stamp = new Date().toISOString().replace(/[:.]/g, '-').slice(0, 19);
      const a = document.createElement('a');
      a.href = url;
      a.download = `freefall-${stamp}.csv`;
      document.body.appendChild(a);
      a.click();
      document.body.removeChild(a);
      URL.revokeObjectURL(url);
    }
  }

  return FreeFallApp;
});