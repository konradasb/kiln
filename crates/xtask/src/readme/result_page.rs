//! The pages with all results of a host, `docs/benchmarks/aws-*.md`.

use std::fmt::Write;

use super::published_results::{Host, HostResults, MetricResults, ResultsError, Vmm};
use super::rounding::exact;

/// A section of a page.
struct Section {
    /// The heading.
    title: &'static str,
    /// The explanation below the heading.
    note: &'static str,
    /// Whether the section contains the metric with this name.
    contains: fn(&str) -> bool,
}

/// The sections in the order of the page. A metric belongs to the first one that contains it.
const SECTIONS: [Section; 12] = [
    Section {
        title: "Boot, memory and density",
        note: "The guest has 512 MiB unless the metric states another size.",
        contains: |name| {
            [
                "Cold boot",
                "VMM startup",
                "Memory overhead",
                "Density",
                "Concurrent",
            ]
            .iter()
            .any(|start| name.starts_with(start))
        },
    },
    Section {
        title: "Live fork, 512 MiB",
        note: "Neither Firecracker nor Cloud Hypervisor supports live fork.",
        contains: |name| name.starts_with("Fork: "),
    },
    Section {
        title: "1,000 VMs from one snapshot",
        note: "1,000 guests of 512 MiB are restored, 100 at a time, and remain idle until the \
               last one has answered on vsock. The VMMs run on 39 CPUs, and the harness on 8 others.",
        contains: |name| name.contains("100 at a time") || name.contains("1,000 guests"),
    },
    Section {
        title: "Concurrent restores in jails",
        note: "Each jail has its own user, namespaces, control group and network card. Its process \
               waits for the restore request. The time ends when the guest answers on vsock. The \
               jails run on 39 CPUs, and the harness on 8 others.",
        contains: |name| name.contains("jail"),
    },
    Section {
        title: "Clone density",
        note: "All clones are of one guest, have answered once, and are idle. The total host memory \
               excludes the memory that exists once for all clones.",
        contains: |name| name.starts_with("50 "),
    },
    Section {
        title: "Snapshots, 4 GiB",
        note: "The guest has only booted, so most of its memory was never used.",
        contains: |name| name.ends_with("4 GiB"),
    },
    Section {
        title: "Snapshots, 512 MiB",
        note: "Cloud Hypervisor has no incremental snapshots.",
        contains: |name| {
            name.contains("napshot") || (!name.starts_with("API") && name.contains("estore"))
        },
    },
    Section {
        title: "Live migration",
        note: "A guest that has used 200 of its 512 MiB moves between two processes on this host, \
               over a Unix socket. Firecracker does not support live migration.",
        contains: |name| name.contains("ive migration"),
    },
    Section {
        title: "API calls",
        note: "Kiln creates the VM in `create`, and the other VMMs in `boot`. The sum of the two \
               calls is therefore the fair comparison.",
        contains: |name| name.starts_with("API: "),
    },
    Section {
        title: "Network",
        note: "The guest communicates with its host over a TAP device. With vhost-net, the kernel \
               of the host processes the packets of Kiln. The other VMMs do not support it.",
        contains: |name| name.starts_with("Network"),
    },
    Section {
        title: "Disk",
        note: "The disk is a file in host memory.",
        contains: |name| name.starts_with("Block: "),
    },
    Section {
        title: "Shared directories",
        note: "Firecracker has no shared directories. Cloud Hypervisor uses `virtiofsd` 1.15.0, \
               which has no release for aarch64.",
        contains: |name| name.starts_with("Shared directory: "),
    },
];

/// Returns the page of a host.
pub(super) fn page(host: &Host, results: &HostResults) -> Result<String, ResultsError> {
    let mut sections: [Vec<&MetricResults>; SECTIONS.len()] = Default::default();
    for metric in &results.metrics {
        let mut candidates = SECTIONS.iter().zip(&mut sections);
        let (_, section) = candidates
            .find(|(section, _)| (section.contains)(&metric.name))
            .ok_or_else(|| ResultsError::UnknownMetric {
                path: host.series.to_owned(),
                metric: metric.name.clone(),
            })?;
        section.push(metric);
    }
    let mut page = introduction(host, results);
    for (section, metrics) in SECTIONS.iter().zip(&sections) {
        if !metrics.is_empty() {
            page.push_str(&section.markdown(metrics));
        }
    }
    Ok(page)
}

/// Returns the heading and the description of the host.
fn introduction(host: &Host, results: &HostResults) -> String {
    let versions = Vmm::ALL.map(|vmm| format!("{} {}", vmm.name(), results.versions[vmm]));
    let clock = if results.clock.is_empty() {
        "constant, without settings".to_owned()
    } else {
        format!("`{}`", results.clock.join("`, `"))
    };
    let raw = host.series.rsplit('/').next().unwrap_or(host.series);
    format!(
        "<!-- Generated by `cargo xtask readme` from {raw} -->\n\n\
         # Benchmarks on {}\n\n\
         Medians of 30 interleaved runs, each with its 95% interval below it. The best result is \
         bold\nonly if the intervals do not overlap. [BENCHMARKS.md](../BENCHMARKS.md) describes \
         the method.\n\n\
         - Processor: {}, {} CPUs\n\
         - Clock rate: {clock}\n\
         - Host kernel: Linux {}\n\
         - VMMs: {}\n\
         - Builds of Kiln: several during the development of 1.0.0. The samples of all VMMs for a \
         metric are from one series.\n\
         - Raw data: [`{raw}`]({raw})\n",
        host.instance,
        host.processor,
        results.cpus,
        results.kernel,
        versions.join(", "),
    )
}

impl Section {
    /// Returns the section with these metrics.
    fn markdown(&self, metrics: &[&MetricResults]) -> String {
        let mut vmms = Vmm::ALL.to_vec();
        vmms.retain(|&vmm| metrics.iter().any(|metric| metric.estimates[vmm].is_some()));
        let names: Vec<_> = vmms.iter().map(|vmm| vmm.name()).collect();
        let mut text = format!(
            "\n## {}\n\n{}\n\n| Metric | {} |\n|---|{}\n",
            self.title,
            self.note,
            names.join(" | "),
            "---:|".repeat(vmms.len())
        );
        for metric in metrics {
            // A comparison requires a second VMM.
            let best = metric.best().filter(|_| vmms.len() > 1);
            let cells = vmms.iter().map(|&vmm| {
                let Some(estimate) = metric.estimates[vmm] else {
                    return String::new();
                };
                let median = exact(estimate.median);
                let median = if best == Some(vmm) {
                    format!("**{median}**")
                } else {
                    median
                };
                let [low, high] = [estimate.low, estimate.high].map(exact);
                format!("{median}<br>{low} to {high}")
            });
            let cells: Vec<_> = cells.collect();
            // Writing to a `String` cannot fail.
            let _ = writeln!(
                text,
                "| {}, {} | {} |",
                metric.name,
                metric.unit,
                cells.join(" | ")
            );
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::super::published_results::HEADLINE_HOST;
    use super::super::published_results::fixture::{chart_metrics, metric, results};
    use super::*;

    #[test]
    fn metrics_are_grouped_by_section() {
        let page = page(HEADLINE_HOST, &results(&chart_metrics())).unwrap();
        let headings: Vec<_> = page.lines().filter(|line| line.starts_with('#')).collect();
        assert_eq!(
            headings,
            [
                format!("# Benchmarks on {}", HEADLINE_HOST.instance).as_str(),
                "## Boot, memory and density",
                "## Live fork, 512 MiB",
                "## Clone density",
                "## Snapshots, 4 GiB",
                "## Snapshots, 512 MiB",
                "## Live migration",
            ]
        );
        let restore = "| Restore to running, 512 MiB, ms | **4.04**<br>3.64 to 4.44 | \
                       6.06<br>5.45 to 6.67 | 12.12<br>10.91 to 13.33 |";
        assert!(page.contains(restore), "{page}");
        // A section with a single VMM has nothing to compare.
        assert!(page.contains("| Metric | Kiln |\n"), "{page}");
        assert!(page.contains("running, 512 MiB, ms | 7.16<br>"), "{page}");
    }

    #[test]
    fn a_metric_without_a_section_is_refused() {
        let unknown = results(&[metric("Unknown", "lower", &[1.0])]);
        let error = page(HEADLINE_HOST, &unknown).unwrap_err();
        assert!(
            matches!(error, ResultsError::UnknownMetric { .. }),
            "{error}"
        );
    }
}
