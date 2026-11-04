"use strict";

// Push buttons: held for as long as the pointer is down on one.
Widgets.buttons = (element, description, send) => {
  element.innerHTML = `<div style="display:flex;gap:8px;flex-wrap:wrap;justify-content:center"></div>`;
  const row = element.firstElementChild;
  let held = null;
  const buttons = description.buttons.map((label, index) => {
    const button = html(`<button>${escape(label)}</button>`);
    const press = (e) => {
      e.preventDefault();
      if (held !== null) return;
      held = index;
      button.classList.add("held");
      button.setPointerCapture?.(e.pointerId);
      send({ held: index });
    };
    const release = () => {
      if (held !== index) return;
      held = null;
      button.classList.remove("held");
      send({ held: null });
    };
    button.addEventListener("pointerdown", press);
    button.addEventListener("pointerup", release);
    button.addEventListener("pointercancel", release);
    button.addEventListener("lostpointercapture", release);
    row.appendChild(button);
    return button;
  });
  return (state) => {
    buttons.forEach((button, index) => button.classList.toggle("held", state.held === index));
  };
};
