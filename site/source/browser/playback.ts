//! What the animations of the main page have in common. Without this script, with reduced motion and
//! on paper, every drawing shows its last state.

/** Whether the visitor accepts motion. */
export const isMotionWelcome = !window.matchMedia("(prefers-reduced-motion: reduce)").matches;

/**
 * Calls a function for every frame, with the milliseconds since the first one, until it returns
 * false. Returns a function that stops the animation.
 */
export function play(draw: (elapsed: number) => boolean): () => void {
  let start: number | undefined;
  const step = (now: number) => {
    start ??= now;
    if (draw(now - start)) frame = requestAnimationFrame(step);
  };
  let frame = requestAnimationFrame(step);
  return () => cancelAnimationFrame(frame);
}

/** Calls a function once, when most of an element is visible. */
export function whenVisible(element: Element, action: () => void): void {
  const observer = new IntersectionObserver(
    (entries) => {
      if (!entries.some((entry) => entry.isIntersecting)) return;
      observer.disconnect();
      action();
    },
    { threshold: 0.6 },
  );
  observer.observe(element);
}

/** Calls a function when the size of a canvas or the colours of the page change. */
export function onNewLook(canvas: Element, draw: () => void): void {
  new ResizeObserver(draw).observe(canvas);
  new MutationObserver(draw).observe(document.documentElement, { attributeFilter: ["data-theme"] });
  window.matchMedia("(prefers-color-scheme: dark)").addEventListener("change", draw);
}

/** Shows the buttons of a drawing, unless the visitor prefers no motion. */
export function showControls(section: Element): void {
  const controls = section.querySelector<HTMLElement>(".controls");
  if (controls !== null) controls.hidden = !isMotionWelcome;
}

/** Calls a function for each click on a button of a drawing. */
export function onClick(section: Element, button: string, action: () => void): void {
  section.querySelector(`.controls .${button}`)?.addEventListener("click", action);
}
