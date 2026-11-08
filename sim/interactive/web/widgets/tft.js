"use strict";

// A pixel display, such as a TFT: the board's image, a PNG. The state gives
// the image's version; when it changes, the image is loaded again from the
// widget's data URL. While the display shows nothing it is black, and with
// the backlight off the image shows only faintly.
Widgets.tft = (element, description, send, dataUrl) => {
  const { width, height } = description;
  element.innerHTML = `<div class="screen" style="aspect-ratio: ${width} / ${height}">
    <img width="${width}" height="${height}" alt="Display" hidden></div>`;
  const image = element.querySelector("img");
  let shown = null;

  return (state) => {
    element.classList.toggle("lit", state.backlight);
    const version = state.on ? state.version : null;
    if (version === shown) return;
    shown = version;
    image.hidden = version === null;
    if (version !== null) image.src = `${dataUrl}?v=${version}`;
  };
};

const tftStyle = document.createElement("style");
tftStyle.textContent = `
  .tft { background: #111; border: 6px solid #0b0b0b; border-radius: 6px; padding: 6px; line-height: 0; }
  .tft .screen { background: #000; border-radius: 2px; }
  .tft img { display: block; width: 100%; height: auto; border-radius: 2px;
             filter: brightness(0.18); transition: filter .15s; image-rendering: pixelated; }
  .tft.lit img { filter: none; }
`;
document.head.appendChild(tftStyle);
