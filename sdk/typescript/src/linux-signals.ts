/** The numbers of signals in a Linux guest, which differ from those of macOS. */

const NUMBERS: Partial<Record<NodeJS.Signals, number>> = {
  SIGHUP: 1,
  SIGINT: 2,
  SIGQUIT: 3,
  SIGILL: 4,
  SIGTRAP: 5,
  SIGABRT: 6,
  SIGIOT: 6,
  SIGBUS: 7,
  SIGFPE: 8,
  SIGKILL: 9,
  SIGUSR1: 10,
  SIGSEGV: 11,
  SIGUSR2: 12,
  SIGPIPE: 13,
  SIGALRM: 14,
  SIGTERM: 15,
  SIGSTKFLT: 16,
  SIGCHLD: 17,
  SIGCONT: 18,
  SIGSTOP: 19,
  SIGTSTP: 20,
  SIGTTIN: 21,
  SIGTTOU: 22,
  SIGURG: 23,
  SIGXCPU: 24,
  SIGXFSZ: 25,
  SIGVTALRM: 26,
  SIGPROF: 27,
  SIGWINCH: 28,
  SIGIO: 29,
  SIGPOLL: 29,
  SIGPWR: 30,
  SIGSYS: 31,
  SIGUNUSED: 31,
};

const LAST_NUMBER = 31;

/** Returns the number of a signal in Linux. A number is one in Linux already. */
export function linuxSignal(signal: NodeJS.Signals | number): number {
  const number = typeof signal === "number" ? signal : NUMBERS[signal];
  if (number === undefined || !Number.isInteger(number) || number < 1 || number > LAST_NUMBER) {
    throw new RangeError(`the guest agent cannot send the signal ${signal}`);
  }
  return number;
}
