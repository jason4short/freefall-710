"use strict";

// A rotary knob: turned with the arrow buttons, the scroll wheel, dragging,
// or the arrow keys. Each turn says how fast it was, so the firmware's
// acceleration behaves as with a real knob.
Widgets.knob = (element, description, send) => {
  element.innerHTML = `
    <div style="display:flex;align-items:center;gap:10px">
      <button data-turn="-1" title="Turn down">◀</button>
      <div class="dial" title="Scroll or drag to turn"></div>
      <button data-turn="1" title="Turn up">▶</button>
    </div>
    <div class="hint" style="text-align:center">Hold a button for as long as you would press it.<br>Scroll or drag on the knob, or use the arrow keys.</div>`;
  const dial = element.querySelector(".dial");
  let angle = 0;
  let lastTurn = 0;
  // The interval spaces the detents of one turn (several arrive at once from
  // a fast drag). Slower than 300 ms apart, the firmware treats detents as
  // separate clicks anyway.
  const turn = (detents) => {
    const now = performance.now();
    const interval_ms = Math.min(now - lastTurn, 300) / Math.abs(detents);
    lastTurn = now;
    angle += detents * 15;
    dial.style.transform = `rotate(${angle}deg)`;
    send({ detents, interval_ms });
  };
  for (const button of element.querySelectorAll("[data-turn]")) {
    button.addEventListener("click", () => turn(Number(button.dataset.turn)));
  }
  dial.addEventListener("wheel", (e) => {
    e.preventDefault();
    turn(e.deltaY < 0 ? 1 : -1);
  }, { passive: false });
  let dragY = null;
  dial.addEventListener("pointerdown", (e) => { dragY = e.clientY; dial.setPointerCapture(e.pointerId); });
  dial.addEventListener("pointerup", () => { dragY = null; });
  dial.addEventListener("pointermove", (e) => {
    if (dragY === null) return;
    const steps = Math.trunc((dragY - e.clientY) / 12);
    if (steps !== 0) {
      dragY -= steps * 12;
      turn(steps);
    }
  });
  document.addEventListener("keydown", (e) => {
    if (["INPUT", "SELECT"].includes(e.target.tagName)) return;
    if (e.key === "ArrowUp" || e.key === "ArrowRight") { turn(1); e.preventDefault(); }
    if (e.key === "ArrowDown" || e.key === "ArrowLeft") { turn(-1); e.preventDefault(); }
  });
  return () => {};
};

const knobStyle = document.createElement("style");
knobStyle.textContent = `
  .knob .dial {
    width: 76px; height: 76px; border-radius: 50%; position: relative; cursor: ns-resize; touch-action: none;
    background: radial-gradient(circle at 35% 30%, #555b65, #23262b 70%); border: 2px solid var(--line);
  }
  .knob .dial::after {
    content: ""; position: absolute; left: 50%; top: 6px; width: 4px; height: 16px; margin-left: -2px;
    background: var(--accent); border-radius: 2px;
  }
`;
document.head.appendChild(knobStyle);
