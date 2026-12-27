//! Forks the VM of the first screen again, in real time or slower. The bands are animated by the
//! style sheet, and this script counts the clones.

import { onClick, play, showControls } from "./playback.ts";

/** The time for which only the parent is visible. */
const LEAD_MS = 600;

const hero = document.querySelector<HTMLElement>(".hero");
const bands = hero?.querySelector<HTMLElement>(".fork-bands");
const label = bands?.querySelector<HTMLElement>(".after");
const status = hero?.querySelector("[role=status]");

if (hero && bands && label && status) {
  const finalText = label.innerHTML;
  const starts = [...bands.querySelectorAll<HTMLElement>("li")].map((clone) =>
    Number.parseFloat(clone.style.getPropertyValue("--time")),
  );
  const last = starts.at(-1) ?? 0;
  let stop = () => {};

  const fork = (slowdown: number) => {
    stop();
    status.textContent = "";
    // On a phone, the buttons are below the drawing.
    bands.scrollIntoView({ behavior: "smooth", block: "nearest" });
    bands.style.setProperty("--slowdown", String(slowdown));
    bands.style.setProperty("--lead", `${LEAD_MS}ms`);
    bands.classList.add("rewound");
    // Reading a size applies the class, so the animations start from the beginning.
    void bands.offsetWidth;
    bands.classList.remove("rewound");
    stop = play((elapsed) => {
      const time = Math.max(0, elapsed - LEAD_MS) / slowdown;
      if (time >= last) {
        label.innerHTML = finalText;
        status.textContent = label.textContent;
        return false;
      }
      const running = starts.filter((start) => start <= time).length;
      label.textContent = `${running} of ${starts.length} clones, ${time.toFixed(1)}\u00a0ms`;
      return true;
    });
  };
  onClick(hero, "start", () => fork(1));
  onClick(hero, "slow", () => fork(60));
  showControls(hero);
}
