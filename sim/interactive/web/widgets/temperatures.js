"use strict";

// Temperature sensors: a number each, and a "plugged in" box for those that
// can be unplugged.
Widgets.temperatures = (element, description, send) => {
  const rows = description.sensors.map((sensor, index) => {
    const row = html(`<div class="row"><span>${escape(sensor.label)}</span>
      ${sensor.pluggable ? '<label class="check"><input type="checkbox" class="plugged"> plugged in</label>' : "<span></span>"}
      <input type="number" class="temp" step="1" value="${sensor.suggested_c}"></div>`);
    const plugged = row.querySelector(".plugged");
    const temp = row.querySelector(".temp");
    const update = () => {
      const value = Number(temp.value);
      if (!Number.isFinite(value)) return;
      send({ sensor: index, temp_c: plugged && !plugged.checked ? null : value });
    };
    plugged?.addEventListener("change", update);
    temp.addEventListener("change", update);
    temp.addEventListener("input", update);
    element.appendChild(row);
    return { plugged, temp };
  });
  return (state) => {
    rows.forEach(({ plugged, temp }, index) => {
      const temp_c = state.temp_c[index];
      if (plugged && document.activeElement !== plugged) plugged.checked = temp_c !== null;
      temp.disabled = temp_c === null;
      if (temp_c !== null && document.activeElement !== temp) temp.value = Math.round(temp_c * 10) / 10;
    });
  };
};
