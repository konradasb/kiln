/** A signal that ends an operation after a time limit. */

/**
 * The signal of the time limit in each combined signal. A combined signal refers to its parts only
 * weakly. Without this map, the garbage collector could remove the time limit during the operation,
 * which would then wait without an end.
 */
const timeLimits = new WeakMap<AbortSignal, AbortSignal>();

/** Returns a signal that is aborted after the time limit, or together with `signal`. */
export function withTimeLimit(signal: AbortSignal | undefined, limitMs: number): AbortSignal {
  const timeLimit = AbortSignal.timeout(limitMs);
  if (signal === undefined) {
    return timeLimit;
  }
  const either = AbortSignal.any([signal, timeLimit]);
  timeLimits.set(either, timeLimit);
  return either;
}
