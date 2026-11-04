"use strict";

// What the board drives: a light for on/off outputs, a bar for fractions, a
// light and frequency for tones.
Widgets.outputs = (element, description) => {
  const cells = description.outputs.map((label) => {
    const row = html(`<div class="row"><span>${escape(label)}</span><span class="value"></span><span></span></div>`);
    element.appendChild(row);
    return row.querySelector(".value");
  });
  return (state) => {
    state.values.forEach((value, index) => {
      const cell = cells[index];
      if ("level" in value) {
        cell.innerHTML = `<span class="led ${value.level ? "on" : ""}"></span>${value.level ? "on" : "off"}`;
      } else if ("fraction" in value) {
        const pct = Math.round(value.fraction * 100);
        cell.innerHTML = `<span class="bar"><div style="width:${pct}%"></div></span>${pct}%`;
      } else if ("tone_hz" in value) {
        const on = value.tone_hz !== null;
        cell.innerHTML = `<span class="led ${on ? "on" : ""}"></span>${on ? `${value.tone_hz} Hz` : "silent"}`;
      }
    });
  };
};
