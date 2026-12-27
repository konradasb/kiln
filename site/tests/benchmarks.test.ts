//! The rules for claims, and the precision of the numbers.

import assert from "node:assert/strict";
import { test } from "node:test";
import { type Metric, standingOf, type Vmm } from "../source/benchmarks/results.ts";
import { duration, factor, headline, measurement } from "../source/benchmarks/rounding.ts";

type Interval = readonly [low: number, median: number, high: number];

function metricOf(better: Metric["better"], intervals: Partial<Record<Vmm, Interval>>): Metric {
  const results = Object.entries(intervals).map(([vmm, [low, median, high]]) => ({
    vmm: vmm as Vmm,
    samples: [],
    estimate: { low, median, high },
  }));
  return { metric: "test", unit: "ms", better, results };
}

test("Kiln is ahead only if its interval is separate from all others", () => {
  const metric = metricOf("lower", {
    kiln: [9, 10, 11],
    firecracker: [19, 20, 21],
    "cloud-hypervisor": [29, 30, 31],
  });
  assert.deepEqual(standingOf(metric), { kind: "ahead", factor: 2, rival: "firecracker" });
});

test("Overlapping intervals are level, also if the median of Kiln is better", () => {
  const metric = metricOf("lower", { kiln: [9, 10, 12], firecracker: [11, 20, 21] });
  assert.deepEqual(standingOf(metric), { kind: "level", rival: "firecracker" });
});

test("Kiln is behind if one other VMM is better", () => {
  const metric = metricOf("lower", {
    kiln: [19, 20, 21],
    firecracker: [29, 30, 31],
    "cloud-hypervisor": [9, 10, 11],
  });
  assert.deepEqual(standingOf(metric), { kind: "behind", factor: 2, rival: "cloud-hypervisor" });
});

test("A higher throughput is better", () => {
  const metric = metricOf("higher", { kiln: [29, 30, 31], firecracker: [19, 20, 21] });
  assert.deepEqual(standingOf(metric), { kind: "ahead", factor: 1.5, rival: "firecracker" });
});

test("An operation without another result has no comparison", () => {
  assert.deepEqual(standingOf(metricOf("lower", { kiln: [1, 2, 3] })), { kind: "alone" });
});

test("The numbers have the precision of the README", () => {
  assert.equal(measurement(0.414), "0.41");
  assert.equal(measurement(3.18), "3.2");
  assert.equal(measurement(219.4), "219");
  assert.equal(headline(23.3), "23");
  assert.equal(duration(4712), "4.7 s");
  assert.equal(factor(1.724), "1.72");
  assert.equal(factor(41.2), "41");
});
