"use strict";

// Switches the board senses, such as a lid switch: one checkbox each, checked
// for the switch's "on" state.
Widgets.switches = (element, description, send) => {
  const boxes = description.switches.map((s, index) => {
    const row = html(`<div class="row"><span>${escape(s.label)}</span>
      <label class="check"><input type="checkbox"> ${escape(s.states[1])}</label><span></span></div>`);
    const box = row.querySelector("input");
    box.addEventListener("change", () => send({ switch: index, on: box.checked }));
    element.appendChild(row);
    return box;
  });
  return (state) => {
    boxes.forEach((box, index) => {
      if (document.activeElement !== box) box.checked = state.on[index];
    });
  };
};
