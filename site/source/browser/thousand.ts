//! Starts 1,000 VMs with each VMM, and lets them dance. The dance starts when the displays are
//! visible, waits while they are not, and ends after one round in the pose in which it began.

import { COLUMNS, ROWS } from "./dancer.ts";
import { DotCanvas } from "./dot-canvas.ts";
import { isMotionWelcome, onClick, onNewLook, showControls } from "./playback.ts";
import { TICK_MS, VmDisplay } from "./vm-display.ts";

/** The time for which the displays are empty, so that the start is visible. */
const LEAD_MS = 400;

/** The longest time that the simulation makes up for, after the browser was busy. */
const LONGEST_STEP_MS = 100;

/** A display on the page. */
interface Screen {
  rate: number;
  display: VmDisplay;
  canvas: DotCanvas;
  counter: Element;
  frameRate: string;
}

const section = document.querySelector<HTMLElement>(".thousand");
const wall = section?.querySelector<HTMLElement>(".wall");
const status = section?.querySelector("[role=status]");
const pause = section?.querySelector<HTMLButtonElement>(".pause");

if (isMotionWelcome && section && wall && status && pause) {
  const screens = [...wall.querySelectorAll<HTMLElement>("figure")].flatMap((figure): Screen[] => {
    const [canvas, counter] = [figure.querySelector("canvas"), figure.querySelector("output")];
    if (canvas === null || counter === null) return [];
    const rate = Number(figure.dataset["rate"]);
    const display = new VmDisplay(rate);
    const frameRate = figure.dataset["frames"] ?? "";
    return [{ rate, display, canvas: new DotCanvas(canvas, COLUMNS, ROWS), counter, frameRate }];
  });

  /** How much slower than in reality the 1,000 VMs start. */
  let slowdown = 1;
  let isVisible = false;
  let isPaused = false;
  let isAnnounced = true;
  let lead = LEAD_MS;
  let frame = 0;
  let before: number | undefined;
  let waiting = 0;

  const isOver = () => screens.every(({ display }) => display.isOver);
  const draw = () => {
    for (const { display, canvas, counter, frameRate } of screens) {
      canvas.draw(display.lit);
      counter.textContent = display.frames > 0 ? frameRate : `${display.started} VMs`;
    }
  };
  const advance = (milliseconds: number) => {
    const empty = Math.min(lead, milliseconds);
    lead -= empty;
    waiting += milliseconds - empty;
    for (; waiting >= TICK_MS; waiting -= TICK_MS) {
      // Once all of the 1,000 VMs run everywhere, the dance goes on at its normal speed.
      const isStarting = screens.some(({ display }) => display.frames === 0);
      for (const { display } of screens) {
        if (!display.isOver) display.advance(isStarting ? TICK_MS / slowdown : TICK_MS);
      }
      if (isStarting || isAnnounced) continue;
      isAnnounced = true;
      status.textContent = wall.dataset["result"] ?? "";
    }
  };
  const step = (now: number) => {
    frame = 0;
    advance(Math.min(LONGEST_STEP_MS, now - (before ?? now)));
    before = now;
    draw();
    run();
  };
  /** Continues the dance, unless it is paused, over or not visible. */
  const run = () => {
    pause.hidden = isOver();
    if (frame !== 0) return;
    if (isVisible && !isPaused && !isOver()) frame = requestAnimationFrame(step);
    else before = undefined;
  };
  const setPaused = (paused: boolean) => {
    isPaused = paused;
    pause.textContent = paused ? "Resume" : "Pause";
    run();
  };
  const restart = (factor: number) => {
    slowdown = factor;
    lead = LEAD_MS;
    isAnnounced = false;
    status.textContent = "";
    for (const screen of screens) screen.display = new VmDisplay(screen.rate);
    wall.scrollIntoView({ behavior: "smooth", block: "nearest" });
    draw();
    setPaused(false);
  };

  onClick(section, "start", () => restart(1));
  onClick(section, "slow", () => restart(10));
  pause.addEventListener("click", () => setPaused(!isPaused));
  wall.classList.add("live");
  draw();
  showControls(section);
  new IntersectionObserver(
    (entries) => {
      isVisible = entries.at(-1)?.isIntersecting === true;
      run();
    },
    { threshold: 0.3 },
  ).observe(wall);
  onNewLook(wall, draw);
}
