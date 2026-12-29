/** Signals that end an operation after a time limit, and pauses that a signal ends. */

import { setTimeout as sleep } from "node:timers/promises";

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

/** Pauses for a time. After an abort, it rejects with the reason of the signal. */
export async function pause(durationMs: number, signal?: AbortSignal): Promise<void> {
  try {
    await sleep(durationMs, undefined, { signal });
  } catch (error) {
    // Node.js rejects with an `AbortError` instead of the reason.
    signal?.throwIfAborted();
    throw error;
  }
}
