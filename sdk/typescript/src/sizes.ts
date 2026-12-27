/** Amounts of memory and storage, which the API represents as text with a unit. */

const EXPONENTS = { K: 10, M: 20, G: 30, T: 40 };

/** Returns the number of bytes in a size such as `512MiB`. */
export function parseSize(text: string): number {
  const match = /^([0-9]+) ?(?:([KMGT])i)?B$/.exec(text);
  if (match === null) {
    throw new RangeError(`${JSON.stringify(text)} is not a size, such as 512MiB`);
  }
  const unit = match[2] as keyof typeof EXPONENTS | undefined;
  return Number(match[1]) * 2 ** (unit === undefined ? 0 : EXPONENTS[unit]);
}

/** Returns a number of bytes as the API writes it, with the largest unit that fits. */
export function formatSize(size: number): string {
  for (const [unit, exponent] of Object.entries(EXPONENTS).reverse()) {
    if (size > 0 && size % 2 ** exponent === 0) {
      return `${size / 2 ** exponent}${unit}iB`;
    }
  }
  return `${size}B`;
}
