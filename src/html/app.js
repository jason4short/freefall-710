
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

  function inputModifiedListener(control) {
    control.controlModifiedTime = Date.now();
    if (control.controlInput) control.controlInput.classList.toggle("modified", true);
    if (control.controlInputHour) control.controlInputHour.classList.toggle("modified", true);
    if (control.controlInputMinute) control.controlInputMinute.classList.toggle("modified", true);
  }

  class FreeFallApp {
    constructor(api_uri, update_period, elements) {
      this.apiUri = api_uri;
      this.api = new FreeFallAPI(api_uri);
      this.update_period = update_period;
      this.tempUnit = 'F'; // Default to Fahrenheit, will be updated when config is fetched
      this.inputTimeout = 30000;
      this.historyThreshold = 60000; // 1 minute history reload threshold

      // Populate object with element references
      try {
        this.statusBar = try_get(elements, "statusBar");
        this.tabBar = try_get(elements, "tabBar");
        this.tabButtons = try_get(elements, "tabButtons");
        this.stickyTop = try_get(elements, "stickyTop");
        this.chart = try_get(elements, "chart");
        const se = try_get(elements, "controlStatusElements");
        const pe = try_get(se, "probe");

        this.controlStatusControls = {
          power: {
            input: try_get(se, "powerToggle").getElementsByClassName("toggle-switch")[0].getElementsByTagName("input")[0],
            label: try_get(se, "powerToggle").getElementsByClassName("toggle-label")[0],  
          },
          lid: {
            statusValue: try_get(se, "lidStatus").getElementsByClassName("card-value")[0],
            statusUnit: null,
          },
          grillTemp: {
            statusValue: try_get(se, "grillTempStatus").getElementsByClassName("card-value")[0],
            statusUnit: try_get(se, "grillTempStatus").getElementsByClassName("card-unit")[0],
            controlInput: try_get(se, "grillTempControl").getElementsByClassName("card-value")[0],
            controlUnit: try_get(se, "grillTempControl").getElementsByClassName("card-unit")[0],
            controlApply: try_get(se, "grillTempControl").getElementsByClassName("apply-btn")[0],
            controlDisable: try_get(se, "grillTempControl").getElementsByClassName("disable-btn")[0],
            controlModifiedTime: null,
          },
          timer: {
            statusValue: try_get(se, "timerStatus").getElementsByClassName("card-value")[0],
            statusUnit: null,
            controlInputHour: try_get(se, "timerControl").getElementsByClassName("card-value")[0],
            controlInputMinute: try_get(se, "timerControl").getElementsByClassName("card-value")[1],
            controlUnit: null,
            controlApply: try_get(se, "timerControl").getElementsByClassName("apply-btn")[0],
            controlDisable: try_get(se, "timerControl").getElementsByClassName("disable-btn")[0],
            controlModifiedTime: null,
          },
          probes: [
            {
              alarmTemp: null,
              statusValue:pe[0].status.getElementsByClassName("card-value")[0],
              statusUnit: pe[0].status.getElementsByClassName("card-unit")[0],
              controlInput: pe[0].control.getElementsByClassName("card-value")[0],
              controlUnit: pe[0].control.getElementsByClassName("card-unit")[0],
              controlApply: pe[0].control.getElementsByClassName("apply-btn")[0],
              controlDisable: pe[0].control.getElementsByClassName("disable-btn")[0],
              controlModifiedTime: null,
            },
            {
              alarmTemp: null,
              statusValue:pe[1].status.getElementsByClassName("card-value")[0],
              statusUnit: pe[1].status.getElementsByClassName("card-unit")[0],
              controlInput: pe[1].control.getElementsByClassName("card-value")[0],
              controlUnit: pe[1].control.getElementsByClassName("card-unit")[0],
              controlApply: pe[1].control.getElementsByClassName("apply-btn")[0],
              controlDisable: pe[1].control.getElementsByClassName("disable-btn")[0],
              controlModifiedTime: null,
            },
            {
              alarmTemp: null,
              statusValue:pe[2].status.getElementsByClassName("card-value")[0],
              statusUnit: pe[2].status.getElementsByClassName("card-unit")[0],
              controlInput: pe[2].control.getElementsByClassName("card-value")[0],
              controlUnit: pe[2].control.getElementsByClassName("card-unit")[0],
              controlApply: pe[2].control.getElementsByClassName("apply-btn")[0],
              controlDisable: pe[2].control.getElementsByClassName("disable-btn")[0],
              controlModifiedTime: null,
            },
            {
              alarmTemp: null,
              statusValue:pe[3].status.getElementsByClassName("card-value")[0],
              statusUnit: pe[3].status.getElementsByClassName("card-unit")[0],
              controlInput: pe[3].control.getElementsByClassName("card-value")[0],
              controlUnit: pe[3].control.getElementsByClassName("card-unit")[0],
              controlApply: pe[3].control.getElementsByClassName("apply-btn")[0],
              controlDisable: pe[3].control.getElementsByClassName("disable-btn")[0],
              controlModifiedTime: null,
            }
          ],
          fan: {
            statusValue: try_get(se, "fanStatus").getElementsByClassName("card-value")[0],
            statusUnit: try_get(se, "fanStatus").getElementsByClassName("card-unit")[0]
          }
        };

        this.configControls = {

        };

        this.spinnerButtons = try_get(elements, "spinnerButtons");
      } catch (error) {
        console.error("Initialization Error:", error);
        return;
      }

      // Create time cart
      this.plot = new TimeChart(chart, {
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
        series: {
           "Grill Temperature":          { color: '#e74c3c', dash: [],     yAxis: 'left'  },
           "Grill Set Temperature":       { color: '#e74c3c', dash: [6, 3], yAxis: 'left',  smooth: false },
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

      this.showStatus("Initializing FreeFall 800...");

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
      }

      // Register control button handlers
      this.controlStatusControls.power.input.addEventListener('change', (e) => this.applyPowerState(e.target.checked));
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
      })

      // Start UI updates
      this.lastUpdateTime = new Date(0);
      this.updateControlStatus();
      setInterval(() => this.updateControlStatus(), this.update_period * 1000);
    }

    // Status bar helper method
    showStatus(message, type = "success") {
      console.log(`[${type}] ${message}`);
      this.statusBar.textContent = message;
      this.statusBar.className = `status-bar ${type}`;
      this.statusBar.classList.remove("hidden");
      if (type === 'success') {
        setTimeout(() => { this.statusBar.className = 'status-bar hidden'; }, 3000);
      }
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

    // Periodic update task
    async updateControlStatus() {
      if ((Date.now() - this.lastUpdateTime) > this.historyThreshold) {
        const snapshotTime = Date.now();
        this.api.getHistory().then(historyData => {
          try {
            this.plot.clear();

            // /api/history is returned newest-first; reverse so addSample receives
            // them in chronological order.
            for (const sample of historyData.reverse()) {
              const sampleTime = snapshotTime - sample.age * 1000;
              this.plot.addSample({
                "time": sampleTime,
                "Grill Temperature": sample.current_temp_c == null ? null : sample.current_temp_c * 9 / 5 + 32,
                "Grill Set Temperature": sample.set_temp_c == null ? null : sample.set_temp_c * 9 / 5 + 32,
                "Probe 1 Temperature": sample.probe_temp_c[0] == null ? null : sample.probe_temp_c[0] * 9 / 5 + 32,
                "Probe 1 Target Temperature": sample.probe_set_temp_c[0] == null ? null : sample.probe_set_temp_c[0] * 9 / 5 + 32,
                "Probe 2 Temperature": sample.probe_temp_c[1] == null ? null : sample.probe_temp_c[1] * 9 / 5 + 32,
                "Probe 2 Target Temperature": sample.probe_set_temp_c[1] == null ? null : sample.probe_set_temp_c[1] * 9 / 5 + 32,
                "Probe 3 Temperature": sample.probe_temp_c[2] == null ? null : sample.probe_temp_c[2] * 9 / 5 + 32,
                "Probe 3 Target Temperature": sample.probe_set_temp_c[2] == null ? null : sample.probe_set_temp_c[2] * 9 / 5 + 32,
                "Probe 4 Temperature": sample.probe_temp_c[3] == null ? null : sample.probe_temp_c[3] * 9 / 5 + 32,
                "Probe 4 Target Temperature": sample.probe_set_temp_c[3] == null ? null : sample.probe_set_temp_c[3] * 9 / 5 + 32,
                "Fan Speed": sample.fan_speed_pct
              });
            }
          } catch (error) {
            this.showStatus(`Error updating history: ${error.message}`, "error");
          }
        }).catch(error => {
          this.showStatus(`Error fetching history: ${error.message}`, "error");
        });
      }
      const controlData = await this.api.getControl().then(controlData => {
        try {
          this.updateTempControl(this.controlStatusControls.grillTemp, controlData.set_temp_c);
          this.updateTimerControl(this.controlStatusControls.timer, controlData.timer_duration_s);
          this.controlStatusControls.probes.forEach((probe, index) => this.updateTempControl(probe, controlData.probe_set_temp_c[index]));
        } catch (error) {
          this.showStatus(`Error updating controls: ${error.message}`, "error");
        }
        return controlData;
      }).catch(error => {
        this.showStatus(`Error fetching controls: ${error.message}`, "error");
      });

      const statusData = await this.api.getStatus().then(statusData => {
        try {
          this.setPowerState(statusData.power_on);
          this.updateTempStatus(this.controlStatusControls.grillTemp, statusData.current_temp_c);
          this.updateTimerStatus(this.controlStatusControls.timer, statusData.timer_remaining_s);
          this.controlStatusControls.probes.forEach((probe, index) => this.updateTempStatus(probe, statusData.probe_temp_c[index]));
          this.controlStatusControls.fan.statusValue.textContent = statusData.fan_speed_pct.toFixed(0);
          this.updateLidStatus(this.controlStatusControls.lid, statusData.lid_open);
        } catch (error) {
          this.showStatus(`Error updating status: ${error.message}`, "error");
        }
        return statusData;
      }).catch(error => {
        this.showStatus(`Error fetching status: ${error.message}`, "error");
      });

      this.plot.addSample({
        "time": Date.now(),
        "Grill Temperature": this.tempCtoConfigUnit(statusData.current_temp_c),
        "Grill Set Temperature": this.tempCtoConfigUnit(controlData.set_temp_c),
        "Probe 1 Temperature": this.tempCtoConfigUnit(statusData.probe_temp_c[0]),
        "Probe 1 Target Temperature": this.tempCtoConfigUnit(controlData.probe_set_temp_c[0]),
        "Probe 2 Temperature": this.tempCtoConfigUnit(statusData.probe_temp_c[1]),
        "Probe 2 Target Temperature": this.tempCtoConfigUnit(controlData.probe_set_temp_c[1]),
        "Probe 3 Temperature": this.tempCtoConfigUnit(statusData.probe_temp_c[2]),
        "Probe 3 Target Temperature": this.tempCtoConfigUnit(controlData.probe_set_temp_c[2]),
        "Probe 4 Temperature": this.tempCtoConfigUnit(statusData.probe_temp_c[3]),
        "Probe 4 Target Temperature": this.tempCtoConfigUnit(controlData.probe_set_temp_c[3]),
        "Fan Speed": statusData.fan_speed_pct
      });
      this.lastUpdateTime = Date.now();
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

      this.api.setControl({'probe_set_temp_c': { [probe_idx]: value} }).then(() => {
        control.controlInput.classList.toggle("modified", false);
        control.controlModifiedTime = null;
        this.updateTempControl(control, value);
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
  }

  return FreeFallApp;
});