//! The precision of the published numbers, which is the same as in the README
//! (`crates/xtask/src/readme/rounding.rs`).

/** Returns a value with one decimal, with two below 1, or with none from 100 on. */
export function measurement(value: number): string {
  if (value < 1) return value.toFixed(2);
  return value.toFixed(value < 100 ? 1 : 0);
}

/** Returns a value of at least 1 with one decimal, or with none from 10 on. */
export function headline(value: number): string {
  return value.toFixed(value < 10 ? 1 : 0);
}

/** Returns a duration with its unit, in seconds from 1,000 ms on. */
export function duration(milliseconds: number): string {
  if (milliseconds >= 1000) return `${measurement(milliseconds / 1000)} s`;
  return `${measurement(milliseconds)} ms`;
}

/** Returns a median with its unit, as in the benchmark files. */
export function quantity(value: number, unit: string): string {
  return unit === "ms" ? duration(value) : `${measurement(value)} ${unit}`;
}

/** Returns a factor between two values, with the precision of the table in docs/BENCHMARKS.md. */
export function factor(value: number): string {
  if (value < 2) return value.toFixed(2);
  return headline(value);
}
