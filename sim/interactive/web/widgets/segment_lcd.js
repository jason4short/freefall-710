"use strict";

// A segment LCD: the board's SVG drawing of its panel. Its segments are the
// elements of class "seg"; the state lists the ids of those lit.
Widgets.segment_lcd = (element, description) => {
  element.innerHTML = description.svg;
  const svg = element.querySelector("svg");
  svg.setAttribute("role", "img");
  svg.setAttribute("aria-label", "Display");
  const segments = [...svg.querySelectorAll(".seg")];
  return (state) => {
    element.classList.toggle("lit", state.backlight);
    const lit = new Set(state.lit);
    for (const segment of segments) segment.classList.toggle("on", lit.has(segment.id));
  };
};

const style = document.createElement("style");
style.textContent = `
  .segment_lcd { background: #111; border: 6px solid #0b0b0b; border-radius: 6px; padding: 6px; line-height: 0; }
  .segment_lcd svg { display: block; width: 100%; height: auto; background: var(--lcd-glass); border-radius: 2px; }
  .segment_lcd .seg { fill: currentColor; color: transparent; }
  .segment_lcd.lit .seg { color: var(--seg-unlit-backlit); }
  .segment_lcd .seg.on { color: var(--seg-on-dark); }
  .segment_lcd.lit .seg.on { color: var(--seg-on); filter: drop-shadow(0 0 1.6px var(--seg-glow)); }
`;
document.head.appendChild(style);
