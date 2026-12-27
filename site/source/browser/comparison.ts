//! Lets the bars of the comparison grow when they scroll into view, once. The bars of a duration
//! start together and grow at one speed, so their length at each moment is the elapsed time.

import { isMotionWelcome, play } from "./playback.ts";

/** The time in which the longest bar of an operation grows. */
const LONGEST_MS = 1000;

/** The part of a row that has to be visible. */
const VISIBLE = 0.2;

/** A VMM in an operation. */
interface Bar {
  item: HTMLElement;
  /** The result as a part of the longest one. */
  share: number;
  value: HTMLElement;
  result: string;
}

function barsOf(row: Element): Bar[] {
  return [...row.querySelectorAll<HTMLElement>(".bars li")].flatMap((item): Bar[] => {
    const value = item.querySelector("b");
    if (value === null) return [];
    const share = Number(item.style.getPropertyValue("--share"));
    return [{ item, share, value, result: value.textContent }];
  });
}

/** Returns a part of a result, with the decimals and the unit of the result. */
function partOf(result: string, part: number): string {
  return result.replace(/^[\d.]+/, (number) =>
    (Number(number) * part).toFixed(number.split(".")[1]?.length ?? 0),
  );
}

function start(row: HTMLElement): void {
  const bars = barsOf(row);
  const isDuration = row.dataset["kind"] === "duration";
  // The comparison is complete when Kiln and the better one of the others have finished.
  const [kiln = 1, ...others] = bars.map(({ share }) => (isDuration ? share : 1));
  const decided = Math.max(kiln, Math.min(...others));
  for (const { value } of bars) value.style.minWidth = `${value.offsetWidth}px`;
  play((elapsed) => {
    const time = Math.min(1, elapsed / LONGEST_MS);
    for (const { item, share, value, result } of bars) {
      const progress = isDuration ? Math.min(1, time / share) : 1 - (1 - time) ** 3;
      item.style.setProperty("--progress", String(progress));
      if (isDuration) value.textContent = progress < 1 ? partOf(result, progress) : result;
    }
    row.classList.toggle("undecided", time < decided);
    return time < 1;
  });
}

if (isMotionWelcome) {
  const observer = new IntersectionObserver(
    (entries) => {
      for (const { isIntersecting, target } of entries) {
        if (!isIntersecting || !(target instanceof HTMLElement)) continue;
        observer.unobserve(target);
        start(target);
      }
    },
    { threshold: VISIBLE },
  );
  for (const row of document.querySelectorAll<HTMLElement>(".comparison > li")) {
    // A row that is visible already, for example after a reload, stays as it is.
    const { top, bottom, height } = row.getBoundingClientRect();
    if (height > 0 && top < window.innerHeight && bottom > 0) continue;
    row.classList.add("undecided");
    for (const { item } of barsOf(row)) item.style.setProperty("--progress", "0");
    observer.observe(row);
  }
}
