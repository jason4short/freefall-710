"use strict";

// Temperature sensors: a number each, a "plugged in" box for those that can
// be unplugged, and a choice of source for those that have one.
Widgets.temperatures = (element, description, send) => {
  const rows = description.sensors.map((sensor, index) => {
    const row = html(`<div class="row"><span>${escape(sensor.label)}</span>
      ${sensor.pluggable ? '<label class="check" title="plugged in"><input type="checkbox" class="plugged"><span class="check-text">plugged in</span></label>' : "<span></span>"}
      ${sensor.sources
        ? `<select class="source" title="Where the temperature comes from">${sensor.sources
            .map((name, i) => `<option value="${i}">${escape(name)}</option>`).join("")}</select>`
        : "<span></span>"}
      <input type="number" class="temp" step="1" value="${sensor.suggested_c}"></div>`);
    const plugged = row.querySelector(".plugged");
    const temp = row.querySelector(".temp");
    const source = row.querySelector(".source");
    source?.addEventListener("change", () => send({ sensor: index, source: Number(source.value) }));
    const update = () => {
      const value = Number(temp.value);
      if (!Number.isFinite(value)) return;
      send({ sensor: index, temp_c: plugged && !plugged.checked ? null : value });
    };
    plugged?.addEventListener("change", update);
    temp.addEventListener("change", update);
    temp.addEventListener("input", update);
    element.appendChild(row);
    return { plugged, temp, source };
  });
  return (state) => {
    rows.forEach(({ plugged, temp, source }, index) => {
      const temp_c = state.temp_c[index];
      if (source && document.activeElement !== source) source.value = String(state.source[index]);
      if (plugged && document.activeElement !== plugged) plugged.checked = temp_c !== null;
      temp.disabled = temp_c === null;
      if (temp_c !== null && document.activeElement !== temp) temp.value = Math.round(temp_c * 10) / 10;
    });
  };
};
