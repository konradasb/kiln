//! Runs the programs of the guests on the first screen while the wall is visible. A click on a VM
//! crashes the kernel of its guest. From time to time, one of them crashes by itself.

import { GuestScreen } from "./guest-screen.ts";
import { HOST_VMS } from "./host-vms.ts";
import { isMotionWelcome, onClick, showControls } from "./playback.ts";

/** The time between two pictures in seconds. */
const FRAME_SECONDS = 1 / 30;

/** The longest time that the programs make up for, after the browser was busy. */
const LONGEST_STEP_SECONDS = 0.1;

/** The time in which all VMs start, in seconds. */
const OPENING_SECONDS = 0.9;

/** The time until the first crash without a click, and between two of them, in seconds. */
const [FIRST_CRASH, NEXT_CRASH] = [4, 7];

/** The moment that the wall shows without motion, in seconds. */
const STILL_SECONDS = 4;

const section = document.querySelector<HTMLElement>(".hero");
const wall = section?.querySelector<HTMLElement>(".host");
const title = section?.querySelector<HTMLElement>(".host-state");
const status = section?.querySelector("[role=status]");
const pause = section?.querySelector<HTMLButtonElement>(".pause");

if (section && wall && title && status && pause) {
  const screens = [...wall.querySelectorAll<HTMLElement>("[data-vm]")].flatMap((tile, index) => {
    const canvas = tile.querySelector("canvas");
    const vm = HOST_VMS[Number(tile.dataset["vm"])];
    return canvas && vm ? [new GuestScreen(tile, canvas, vm.program, index + 1)] : [];
  });
  /** A phone does not show all VMs. */
  const visible = () => screens.filter(({ tile }) => tile.offsetParent !== null);
  const nameOf = ({ tile }: GuestScreen) => tile.dataset["name"] ?? "";
  const initialTitle = title.textContent;

  let isVisible = false;
  let isPaused = false;
  let frame = 0;
  let before: number | undefined;
  let untilCrash = FIRST_CRASH;
  let lastCrashed: GuestScreen | undefined;

  const showState = () => {
    const all = visible();
    const crashed = all.filter(({ isCrashed }) => isCrashed);
    const [first] = crashed;
    if (first === undefined) {
      title.textContent = initialTitle;
      return;
    }
    const subject = crashed.length === 1 ? nameOf(first) : `${crashed.length} guests`;
    title.textContent = `${subject} crashed. The other VMs keep running.`;
  };
  const crash = (screen: GuestScreen | undefined) => {
    if (screen === undefined) return;
    screen.crash();
    lastCrashed = screen;
    untilCrash = NEXT_CRASH;
    showState();
  };
  /** Returns a running guest, but not the one that crashed last. */
  const anyGuest = () => {
    const running = visible().filter((screen) => !screen.isCrashed && screen !== lastCrashed);
    return running[Math.floor(Math.random() * running.length)];
  };
  const step = (now: number) => {
    frame = requestAnimationFrame(step);
    const seconds = (now - (before ?? now)) / 1000;
    // Half of the frames of a screen with 60 Hz are enough, and save its battery.
    if (before !== undefined && seconds < FRAME_SECONDS * 0.9) return;
    before = now;
    const due = Math.min(LONGEST_STEP_SECONDS, seconds);
    for (const screen of visible()) screen.advance(due);
    untilCrash -= due;
    if (untilCrash <= 0) crash(anyGuest());
    showState();
  };
  /** Continues the programs, unless they are paused or not visible. */
  const run = () => {
    if (isVisible && !isPaused) {
      if (frame === 0) frame = requestAnimationFrame(step);
      return;
    }
    cancelAnimationFrame(frame);
    frame = 0;
    before = undefined;
  };
  const setPaused = (paused: boolean) => {
    isPaused = paused;
    pause.textContent = paused ? "Resume" : "Pause";
    run();
  };
  const crashByHand = (screen: GuestScreen | undefined) => {
    if (isPaused) setPaused(false);
    crash(screen);
    status.textContent = title.textContent;
  };

  wall.classList.add("live");
  if (isMotionWelcome) {
    wall.addEventListener("click", ({ target }) => {
      const tile = target instanceof Element ? target.closest("[data-vm]") : null;
      crashByHand(screens.find((screen) => screen.tile === tile));
    });
    onClick(section, "start", () => crashByHand(anyGuest()));
    pause.addEventListener("click", () => setPaused(!isPaused));
    showControls(section);
    section.querySelector(".hint")?.removeAttribute("hidden");
    // The VMs start from the middle of the wall outwards.
    const { left, width } = wall.getBoundingClientRect();
    for (const [index, screen] of screens.entries()) {
      const box = screen.tile.getBoundingClientRect();
      const distance = Math.abs(box.left + box.width / 2 - left - width / 2) / width;
      screen.startAfter(0.1 + OPENING_SECONDS * (distance * 1.4 + (index % 4) * 0.08));
    }
    new IntersectionObserver((entries) => {
      isVisible = entries.at(-1)?.isIntersecting === true;
      run();
    }).observe(wall);
  } else {
    for (const screen of visible()) {
      for (let time = 0; time < STILL_SECONDS; time += FRAME_SECONDS) screen.advance(FRAME_SECONDS);
    }
  }
  new ResizeObserver(() => {
    for (const screen of visible()) screen.resize();
  }).observe(wall);
}
