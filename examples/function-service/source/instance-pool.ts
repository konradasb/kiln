/** The instances of all functions: their number, their reuse and their end. */

/** A VM that serves the requests for one function, one after the other. */
export interface Instance {
  /** Ends the VM, and removes its files. */
  end(): Promise<void>;
}

/** The limits of an {@link InstancePool}. */
export interface PoolLimits {
  /** The maximum number of instances of all functions together. */
  maxInstances: number;
  /** How long an instance waits for its next request, in milliseconds. */
  idleMs: number;
}

/** The maximum number of instances is serving requests. */
export class BusyError extends Error {}

interface IdleInstance<Kind> {
  functionName: string;
  instance: Kind;
  timer: NodeJS.Timeout;
}

/** Starts an instance when a request needs one, and ends it when it has been idle for some time. */
export class InstancePool<Kind extends Instance> {
  readonly #start: (functionName: string) => Promise<Kind>;
  readonly #limits: PoolLimits;
  readonly #reportError: (error: unknown) => void;
  /** The idle instances. The one that has been idle for the longest time is the first. */
  readonly #idle: IdleInstance<Kind>[] = [];
  /** The number of instances that exist, are being started or are being ended. */
  #count = 0;

  /**
   * Creates a pool without instances. `start` starts an instance of a function, and `reportError`
   * receives the errors that belong to no request.
   */
  constructor(
    start: (functionName: string) => Promise<Kind>,
    limits: PoolLimits,
    reportError: (error: unknown) => void,
  ) {
    this.#start = start;
    this.#limits = limits;
    this.#reportError = reportError;
  }

  /**
   * Calls `action` with an instance of the function that serves no other request.
   *
   * After an error the instance is ended, because its state is unknown.
   */
  async use<Result>(
    functionName: string,
    action: (instance: Kind) => Promise<Result>,
  ): Promise<Result> {
    const instance = this.#takeIdle(functionName) ?? (await this.#startNew(functionName));
    let result: Result;
    try {
      result = await action(instance);
    } catch (error) {
      await this.#end(instance);
      throw error;
    }
    this.#keep(functionName, instance);
    return result;
  }

  /** Ends all instances. No action may be running or start any more. */
  async close(): Promise<void> {
    const idle = this.#idle.splice(0);
    for (const { timer } of idle) {
      clearTimeout(timer);
    }
    await Promise.all(idle.map(({ instance }) => this.#end(instance)));
  }

  #takeIdle(functionName: string): Kind | undefined {
    // The last one was used most recently, so the others can reach the end of their idle time.
    const position = this.#idle.findLastIndex((idle) => idle.functionName === functionName);
    return position < 0 ? undefined : this.#remove(position);
  }

  async #startNew(functionName: string): Promise<Kind> {
    if (this.#count >= this.#limits.maxInstances) {
      if (this.#idle.length === 0) {
        throw new BusyError("all instances are serving requests");
      }
      await this.#end(this.#remove(0));
    }
    this.#count += 1;
    try {
      return await this.#start(functionName);
    } catch (error) {
      this.#count -= 1;
      throw error;
    }
  }

  #keep(functionName: string, instance: Kind): void {
    const timer = setTimeout(() => {
      const position = this.#idle.findIndex((idle) => idle.instance === instance);
      this.#end(this.#remove(position)).catch(this.#reportError);
    }, this.#limits.idleMs);
    this.#idle.push({ functionName, instance, timer });
  }

  #remove(position: number): Kind {
    const [idle] = this.#idle.splice(position, 1);
    if (idle === undefined) {
      throw new RangeError(`there is no idle instance ${position}`);
    }
    clearTimeout(idle.timer);
    return idle.instance;
  }

  async #end(instance: Kind): Promise<void> {
    try {
      await instance.end();
    } finally {
      this.#count -= 1;
    }
  }
}
