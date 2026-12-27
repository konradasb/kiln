//! Series for tests.

use serde_json::{Value, json};

use super::{
    ANSWER, CLONES, COLD_BOOT, FORK_ONE, FORK_TEN, HEADLINE_HOST, HostResults, MIGRATION, OVERHEAD,
    PAUSE, RESTORE, RUNS, SNAPSHOT,
};

/// Returns a metric with the medians of the first VMMs, and intervals of 10% on both sides.
pub(crate) fn metric(name: &str, better: &str, medians: &[f64]) -> Value {
    let vmms = ["kiln", "firecracker", "cloud-hypervisor"];
    let result = |(vmm, median): (&str, &f64)| {
        json!({
            "vmm": vmm,
            "samples": vec![median; RUNS],
            "estimate": { "median": median, "low": median * 0.9, "high": median * 1.1 },
        })
    };
    let results: Vec<_> = vmms.into_iter().zip(medians).map(result).collect();
    json!({ "metric": name, "unit": "ms", "better": better, "results": results })
}

/// Returns the metrics of the chart.
pub(crate) fn chart_metrics() -> Vec<Value> {
    vec![
        metric(RESTORE, "lower", &[4.04, 6.06, 12.12]),
        metric(SNAPSHOT, "lower", &[250.0, 11_000.0, 10_000.0]),
        metric(OVERHEAD, "lower", &[1.0, 3.0, 2.0]),
        metric(ANSWER, "lower", &[2.0, 4.0, 6.0]),
        metric(PAUSE, "lower", &[2.0, 4.0, 6.0]),
        metric(CLONES, "lower", &[2.0, 4.0, 6.0]),
        metric(COLD_BOOT, "lower", &[2.0, 4.0, 6.0]),
        metric(MIGRATION, "lower", &[2.0, 4.0, 6.0]),
        metric(FORK_ONE, "lower", &[7.16]),
        metric(FORK_TEN, "lower", &[43.4]),
    ]
}

/// Returns the content of a file with these metrics.
pub(crate) fn document(metrics: &[Value]) -> Value {
    json!({
        "host": {
            "processor": "Test",
            "cpus": 96,
            "clock": ["cpu1/cpufreq/scaling_governor=performance"],
            "kernel": "6.12.122",
            "versions": ["kiln 1.0.0", "Firecracker v1.0", "cloud-hypervisor v2.0"],
        },
        "metrics": metrics,
    })
}

/// Returns the results of a host with these metrics.
pub(crate) fn results(metrics: &[Value]) -> HostResults {
    HostResults::parse(HEADLINE_HOST, &document(metrics).to_string()).unwrap()
}
