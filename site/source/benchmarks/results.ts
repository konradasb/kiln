//! The published benchmark results. The rules for a claim are those of the README's chart
//! (`crates/xtask/src/readme/published_results.rs`): Kiln is ahead or behind only if the 95 %
//! intervals do not overlap.

import { readRepositoryFile } from "../repository.ts";

/** A VMM in the comparison. */
export type Vmm = "kiln" | "firecracker" | "cloud-hypervisor";

/** The VMMs, in the order of the README. */
export const VMMS: readonly Vmm[] = ["kiln", "firecracker", "cloud-hypervisor"];

/** The names of the VMMs for people. */
export const VMM_NAMES: Record<Vmm, string> = {
  kiln: "Kiln",
  firecracker: "Firecracker",
  "cloud-hypervisor": "Cloud Hypervisor",
};

/** The number of runs behind each median. */
export const RUNS = 30;

/** A median with its 95 % interval. */
export interface Estimate {
  median: number;
  low: number;
  high: number;
}

/** The runs of one VMM for one metric. */
export interface VmmResult {
  vmm: Vmm;
  samples: number[];
  estimate: Estimate;
}

/** The runs of all VMMs that support an operation. */
export interface Metric {
  metric: string;
  unit: string;
  better: "lower" | "higher";
  results: VmmResult[];
}

/** How Kiln compares with the better of the other VMMs. */
export type Standing =
  | { kind: "ahead"; factor: number; rival: Vmm }
  | { kind: "level"; rival: Vmm }
  | { kind: "behind"; factor: number; rival: Vmm }
  | { kind: "alone" };

/** A host of the published benchmarks. */
export interface HostDescription {
  key: "intel" | "amd" | "arm";
  name: string;
  instance: string;
  processor: string;
}

/** The hosts, in the order of the documentation. */
export const HOSTS: readonly HostDescription[] = [
  {
    key: "intel",
    name: "Intel",
    instance: "m7i.metal-24xl",
    processor: "Intel Xeon Platinum 8488C",
  },
  { key: "amd", name: "AMD", instance: "c8a.metal-24xl", processor: "AMD EPYC 9R45" },
  { key: "arm", name: "Graviton3", instance: "c7g.metal", processor: "AWS Graviton3" },
];

/** The results of one host. */
export class HostResults {
  readonly host: HostDescription;
  /** The versions of the VMMs, as the result page of the host states them. */
  readonly versions: string;
  private readonly metrics: Map<string, Metric>;

  constructor(host: HostDescription, versions: string, metrics: Metric[]) {
    this.host = host;
    this.versions = versions;
    this.metrics = new Map(metrics.map((metric) => [metric.metric, metric]));
  }

  /** Returns a metric. A missing one fails the build, because a page would lack its fact. */
  metric(name: string): Metric {
    const metric = this.metrics.get(name);
    if (metric === undefined) throw new Error(`${this.host.name} has no results for "${name}"`);
    return metric;
  }

  /** Returns the median of a VMM. */
  median(name: string, vmm: Vmm = "kiln"): number {
    return resultOf(this.metric(name), vmm).estimate.median;
  }
}

/** Reads the results of a host. */
export function readHostResults(host: HostDescription): HostResults {
  const page = readRepositoryFile(`docs/benchmarks/aws-${host.key}.md`);
  const file = `docs/benchmarks/${factOf(page, "Raw data", /\(([\w-]+\.json)\)/)}`;
  const { metrics } = JSON.parse(readRepositoryFile(file)) as { metrics: Metric[] };
  for (const { metric, results } of metrics) {
    for (const { vmm, samples } of results) {
      if (samples.length !== RUNS) {
        throw new Error(`${file} has ${samples.length} runs of ${vmm} for "${metric}"`);
      }
    }
  }
  // The JSON file has no usable version: a build between two releases reports the last release.
  return new HostResults(host, factOf(page, "VMMs", /(.+)/), metrics);
}

/** Returns the results of a VMM for a metric. */
export function resultOf(metric: Metric, vmm: Vmm): VmmResult {
  const result = metric.results.find((candidate) => candidate.vmm === vmm);
  if (result === undefined) throw new Error(`"${metric.metric}" has no results of ${vmm}`);
  return result;
}

/** Compares Kiln with the better of the other VMMs. */
export function standingOf(metric: Metric): Standing {
  const kiln = resultOf(metric, "kiln").estimate;
  const others = metric.results.filter(({ vmm }) => vmm !== "kiln");
  const ranked = others.toSorted(
    (one, other) =>
      (one.estimate.median - other.estimate.median) * (metric.better === "lower" ? 1 : -1),
  );
  const best = ranked[0];
  if (best === undefined) return { kind: "alone" };
  const ratio =
    metric.better === "lower"
      ? best.estimate.median / kiln.median
      : kiln.median / best.estimate.median;
  if (others.every(({ estimate }) => beats(kiln, estimate, metric.better))) {
    return { kind: "ahead", factor: ratio, rival: best.vmm };
  }
  if (others.some(({ estimate }) => beats(estimate, kiln, metric.better))) {
    return { kind: "behind", factor: 1 / ratio, rival: best.vmm };
  }
  return { kind: "level", rival: best.vmm };
}

function beats(one: Estimate, other: Estimate, better: Metric["better"]): boolean {
  return better === "lower" ? one.high < other.low : one.low > other.high;
}

/** Finds a fact in the list at the start of a result page. */
function factOf(page: string, name: string, pattern: RegExp): string {
  const line = page.split("\n").find((text) => text.startsWith(`- ${name}: `));
  const fact = line === undefined ? undefined : pattern.exec(line.slice(name.length + 4))?.[1];
  if (fact === undefined) throw new Error(`A result page has no line "${name}"`);
  return fact;
}
