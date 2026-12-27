//! Starts the VMs of the large word at the end of the main page, as soon as it is visible. A pointer
//! restarts the VMs that it touches.

import { isMotionWelcome, onNewLook, play, whenVisible } from "./playback.ts";

/** How much slower than in reality the VMs start. */
const SLOWDOWN = 20;

/** The distance from the pointer at which a VM restarts, in dots. */
const REACH = 1.6;

const wordmark = document.querySelector<HTMLElement>(".wordmark");
const drawing = wordmark?.querySelector("svg");
const speed = wordmark?.querySelector<HTMLElement>(".speed");

if (isMotionWelcome && wordmark && drawing && speed) {
  const canvas = document.createElement("canvas");
  const context = canvas.getContext("2d");
  const columns = drawing.viewBox.baseVal.width;
  const interval = (1000 / Number(wordmark.dataset["rate"])) * SLOWDOWN;
  const startup = Number(wordmark.dataset["answer"]) * SLOWDOWN;
  /** Each VM, with the path that has the size and the colour of its dot, in the order of the start. */
  const vms = [...drawing.querySelectorAll("path")]
    .flatMap((row) => {
      const size = Number(row.getAttribute("stroke-width"));
      const dots = (row.getAttribute("d") ?? "").matchAll(/M([\d.]+) ([\d.]+)/g);
      return [...dots].map(([, x, y]) => ({
        x: Number(x),
        y: Number(y),
        size,
        row,
        runsAt: 0,
      }));
    })
    // The front is diagonal, as the light on the logo.
    .sort((a, b) => a.x - a.y / 2 - (b.x - b.y / 2));
  for (const [index, vm] of vms.entries()) vm.runsAt = (index + 1) * interval;
  /** The time of the last drawing, and that at which all VMs run. */
  let now = 0;
  let end = vms.length * interval;
  let stop = (): void => {};

  const draw = () => {
    if (context === null) return;
    const pitch = canvas.width / columns;
    // One path for all dots of a row, because they have the same colour.
    const paths = new Map<SVGPathElement, Path2D>();
    for (const { x, y, size, row, runsAt } of vms) {
      const progress = Math.max(0, Math.min(1, 1 - (runsAt - now) / startup));
      const radius = (progress * pitch * size) / 2;
      const path = paths.get(row) ?? new Path2D();
      paths.set(row, path);
      path.moveTo(x * pitch + radius, y * pitch);
      path.arc(x * pitch, y * pitch, radius, 0, 2 * Math.PI);
    }
    context.clearRect(0, 0, canvas.width, canvas.height);
    for (const [row, path] of paths) {
      context.fillStyle = getComputedStyle(row).stroke;
      context.fill(path);
    }
  };
  /** Draws until all VMs run. */
  const run = () => {
    stop();
    const before = now;
    stop = play((elapsed) => {
      now = before + elapsed;
      draw();
      return now < end;
    });
  };

  drawing.after(canvas);
  wordmark.classList.add("live");
  onNewLook(canvas, () => {
    canvas.width = Math.round(canvas.clientWidth * window.devicePixelRatio);
    canvas.height = Math.round(canvas.clientHeight * window.devicePixelRatio);
    draw();
  });
  speed.textContent = `Shown ${SLOWDOWN} times slower.`;
  speed.hidden = false;
  whenVisible(canvas, () => {
    run();
    canvas.addEventListener("pointermove", ({ offsetX, offsetY }) => {
      const scale = columns / canvas.clientWidth;
      const isStill = now >= end;
      for (const vm of vms) {
        const distance = Math.hypot(vm.x - offsetX * scale, vm.y - offsetY * scale);
        if (distance > REACH || vm.runsAt > now) continue;
        vm.runsAt = now + startup;
        end = vm.runsAt;
      }
      if (isStill && now < end) run();
    });
  });
}
