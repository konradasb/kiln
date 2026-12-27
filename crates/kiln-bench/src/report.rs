//! Markdown report of the results. A separate file contains the raw samples, from which every
//! number in the report can be recomputed.

use std::fmt::{self, Write};
use std::path::Path;
use std::{fs, io};

use serde::Serialize;

use crate::host::HostDescription;
use crate::quantity::Quantity;
use crate::series::Series;

/// The results of a benchmark run.
#[derive(Debug, Serialize)]
pub(crate) struct Report {
    /// The host and the versions.
    host: HostDescription,
    /// The metrics.
    metrics: Vec<MetricResult>,
}

/// A metric and the load during its measurement.
#[derive(Debug, Serialize)]
pub(crate) struct MetricResult {
    /// The samples.
    #[serde(flatten)]
    pub(crate) series: Series,
    /// The load by other work before and after, as a fraction of all CPU time.
    pub(crate) busy_with_other_work: [f64; 2],
}

impl Report {
    /// Returns a report without results.
    pub(crate) fn new(host: HostDescription) -> Self {
        Self {
            host,
            metrics: Vec::new(),
        }
    }

    /// Adds the results of a metric.
    pub(crate) fn extend(&mut self, results: Vec<MetricResult>) {
        self.metrics.extend(results);
    }

    /// Writes `results.json` and `report.md` to a directory, which is created if necessary.
    pub(crate) fn write(&self, directory: &Path) -> io::Result<()> {
        fs::create_dir_all(directory)?;
        let samples = serde_json::to_vec_pretty(self)?;
        fs::write(directory.join("results.json"), samples)?;
        fs::write(directory.join("report.md"), self.to_markdown())
    }

    /// Returns the report as Markdown.
    pub(crate) fn to_markdown(&self) -> String {
        let mut text = String::new();
        // Writing to a `String` cannot fail.
        let _ = self.write_markdown(&mut text);
        text
    }

    /// Writes the report as Markdown.
    fn write_markdown(&self, text: &mut impl Write) -> fmt::Result {
        writeln!(
            text,
            "- Host: {}, {} CPUs",
            self.host.processor, self.host.cpus
        )?;
        if !self.host.clock.is_empty() {
            writeln!(text, "- Clock rate: {}", self.host.clock.join(", "))?;
        }
        writeln!(text, "- Host kernel: {}", self.host.kernel)?;
        writeln!(text, "- VMMs: {}", self.host.versions.join("; "))?;
        self.metrics
            .iter()
            .try_for_each(|metric| metric.write_markdown(text))
    }
}

impl MetricResult {
    /// Writes the metric as a section of a Markdown document.
    fn write_markdown(&self, text: &mut impl Write) -> fmt::Result {
        let Series { quantity, results } = &self.series;
        let Quantity { name, unit, .. } = quantity;
        writeln!(text, "\n### {name}\n")?;
        writeln!(text, "| VMM | Median ({unit}) | 95% interval | Runs |")?;
        writeln!(text, "|---|---:|---:|---:|")?;
        for result in results {
            write!(text, "| {} |", result.vmm.name())?;
            match &result.estimate {
                Some(estimate) => write!(
                    text,
                    " {:.2} | {:.2} to {:.2} |",
                    estimate.median, estimate.low, estimate.high
                )?,
                None => write!(text, " too few runs | |")?,
            }
            writeln!(text, " {} |", result.samples.len())?;
        }
        let [before, after] = self.busy_with_other_work.map(|busy| busy * 100.0);
        writeln!(
            text,
            "\nOther work on the host: {before:.0}% before, {after:.0}% after."
        )?;
        if let Some(vmm) = self.series.best() {
            writeln!(
                text,
                "Best, with intervals that do not overlap: {}.",
                vmm.name()
            )?;
        }
        Ok(())
    }
}
