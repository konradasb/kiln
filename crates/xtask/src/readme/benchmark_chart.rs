//! The README's benchmark chart: the times of a live fork, and a panel of bars for each metric.
//!
//! The metrics have different units, so each panel has its own scale. Lower is better in every
//! panel, so that the shortest bar is always the best. Only Kiln can fork a running VM, so the
//! fork has figures instead of bars.

mod drawing;

use super::published_results::{
    ANSWER, CLONES, COLD_BOOT, FORK_ONE, FORK_TEN, HEADLINE_HOST, HostResults, MIGRATION, OVERHEAD,
    PAUSE, RESTORE, RUNS, ResultsError, SNAPSHOT, Standing, Vmm,
};
use super::rounding::{headline, measurement};
use drawing::{Anchor, Bar, Colour, Drawing, TextStyle};

/// The width of the image in pixels, like all lengths here.
const WIDTH: f64 = 880.0;

/// The height of the image.
const HEIGHT: f64 = 552.0;

/// The width of a panel. There are two in each row.
const PANEL_WIDTH: f64 = 416.0;

/// The distance from the left edge of a panel to that of its neighbour.
const PANEL_STEP: f64 = 464.0;

/// The upper edge of the first row of panels, below the live fork.
const PANELS_TOP: f64 = 96.0;

/// The distance from the upper edge of a row of panels to that of the next one.
const ROW_STEP: f64 = 108.0;

/// The distance from the left edge of a panel to its bars, after the names of the VMMs.
const BARS_START: f64 = 116.0;

/// The width of the longest bar of a panel.
const LONGEST_BAR: f64 = 232.0;

/// The width below which a bar would be hard to see.
const SHORTEST_BAR: f64 = 3.0;

/// The height of a bar.
const BAR_HEIGHT: f64 = 14.0;

/// The distance from the upper edge of a bar to that of the next one.
const BAR_STEP: f64 = 20.0;

/// The style of the title of a panel.
const TITLE: TextStyle = TextStyle {
    size: 15.0,
    weight: 600,
    colour: Colour::Text,
    anchor: Anchor::Start,
};

/// The style of the claim of a panel.
const CLAIM: TextStyle = TextStyle {
    size: 17.0,
    weight: 700,
    colour: Colour::Kiln,
    anchor: Anchor::End,
};

/// The style of names and values.
const LABEL: TextStyle = TextStyle {
    size: 13.0,
    weight: 400,
    colour: Colour::Text,
    anchor: Anchor::Start,
};

/// The style of the times of a live fork.
const FIGURE: TextStyle = TextStyle {
    size: 34.0,
    weight: 700,
    colour: Colour::Kiln,
    anchor: Anchor::Start,
};

/// A metric that Kiln shares with at least one other VMM.
struct Metric {
    /// The title.
    title: &'static str,
    /// The name in the results.
    name: &'static str,
    /// The word after the factor by which Kiln is ahead.
    advantage: &'static str,
    /// The unit of the labels.
    unit: &'static str,
    /// The number by which a median is divided to get this unit.
    divisor: f64,
}

/// The metrics of the chart, from left to right and from top to bottom.
const METRICS: [Metric; 8] = [
    duration("Snapshot restore, until the guest runs", RESTORE),
    duration("Snapshot restore, until it answers", ANSWER),
    Metric {
        unit: "s",
        divisor: 1000.0,
        ..duration("Snapshot of a 4 GiB guest", SNAPSHOT)
    },
    duration("Guest pause for a snapshot", PAUSE),
    duration("Live migration", MIGRATION),
    duration("Linux cold boot", COLD_BOOT),
    memory("VMM memory per VM", OVERHEAD),
    memory("Host memory of 50 clones of a 1 GiB guest", CLONES),
];

/// Returns a metric in milliseconds.
const fn duration(title: &'static str, name: &'static str) -> Metric {
    Metric {
        title,
        name,
        advantage: "faster",
        unit: "ms",
        divisor: 1.0,
    }
}

/// Returns a metric in MiB.
const fn memory(title: &'static str, name: &'static str) -> Metric {
    Metric {
        advantage: "less",
        unit: "MiB",
        ..duration(title, name)
    }
}

/// Returns the chart as an SVG image.
pub(crate) fn chart(results: &HostResults) -> Result<String, ResultsError> {
    let mut drawing = Drawing::default();
    draw_fork(&mut drawing, results)?;
    let mut top = PANELS_TOP;
    for row in METRICS.chunks(2) {
        let mut left = 0.0;
        for metric in row {
            metric.draw(&mut drawing, left, top, results)?;
            left += PANEL_STEP;
        }
        top += ROW_STEP;
    }

    let versions = &results.versions;
    let footnote = format!(
        "Lower is better. Medians of {RUNS} runs with Kiln {}, Firecracker {} and Cloud Hypervisor \
         {} on an AWS {} host.",
        versions[Vmm::Kiln],
        versions[Vmm::Firecracker],
        versions[Vmm::CloudHypervisor],
        HEADLINE_HOST.instance,
    );
    let style = TextStyle {
        size: 12.0,
        ..LABEL
    };
    drawing.text(0.0, HEIGHT - 8.0, style, &footnote);
    Ok(drawing.finish(WIDTH, HEIGHT, &description(results)?))
}

/// Fails if Kiln is not ahead in every metric of the chart on a host. The README says that it is.
pub(super) fn check_lead(results: &HostResults) -> Result<(), ResultsError> {
    METRICS
        .iter()
        .try_for_each(|metric| metric.factor(results).map(|_| ()))
}

/// Returns the text that replaces the image for a screen reader.
pub(super) fn description(results: &HostResults) -> Result<String, ResultsError> {
    let metrics = METRICS.iter().map(|metric| metric.description(results));
    let metrics: Vec<_> = metrics.collect::<Result<_, _>>()?;
    Ok(format!(
        "Live fork, only in Kiln: first clone running in {} ms, ten in {} ms. {}",
        headline(results.median(FORK_ONE, Vmm::Kiln)?),
        headline(results.median(FORK_TEN, Vmm::Kiln)?),
        metrics.join(" "),
    ))
}

impl Metric {
    /// Returns the factor by which Kiln is ahead, or an error if it is not.
    fn factor(&self, results: &HostResults) -> Result<f64, ResultsError> {
        match results.metric(self.name)?.standing() {
            Some(Standing::Ahead(factor)) => Ok(factor),
            _ => Err(ResultsError::NotAhead { metric: self.name }),
        }
    }

    /// Returns the median of each VMM in the unit of the labels, or `None` if the VMM does not
    /// support the operation.
    fn values(&self, results: &HostResults) -> Result<[Option<f64>; 3], ResultsError> {
        let metric = results.metric(self.name)?;
        Ok(Vmm::ALL.map(|vmm| {
            metric.estimates[vmm]
                .as_ref()
                .map(|estimate| estimate.median / self.divisor)
        }))
    }

    /// Returns a value with its unit.
    fn label(&self, value: Option<f64>) -> String {
        value.map_or_else(
            || "not supported".to_owned(),
            |value| format!("{} {}", measurement(value), self.unit),
        )
    }

    /// Returns the medians as a sentence.
    fn description(&self, results: &HostResults) -> Result<String, ResultsError> {
        let values = self.values(results)?.map(|value| self.label(value));
        let values = Vmm::ALL.iter().zip(values);
        let values: Vec<_> = values
            .map(|(vmm, value)| format!("{} {value}", vmm.name()))
            .collect();
        Ok(format!("{}: {}.", self.title, values.join(", ")))
    }

    /// Draws the panel with its upper left corner at this position.
    fn draw(
        &self,
        drawing: &mut Drawing,
        left: f64,
        top: f64,
        results: &HostResults,
    ) -> Result<(), ResultsError> {
        let claim = format!("{}× {}", headline(self.factor(results)?), self.advantage);
        drawing.text(left, top + 16.0, TITLE, self.title);
        drawing.text(left + PANEL_WIDTH, top + 16.0, CLAIM, &claim);

        let values = self.values(results)?;
        let highest = values.into_iter().flatten().fold(0.0, f64::max);
        let mut bar_top = top + 28.0;
        for (vmm, value) in Vmm::ALL.into_iter().zip(values) {
            let (colour, weight) = match vmm {
                Vmm::Kiln => (Colour::Kiln, 700),
                Vmm::Firecracker | Vmm::CloudHypervisor => (Colour::Other, 400),
            };
            let style = TextStyle { weight, ..LABEL };
            let text_y = bar_top + 11.5;
            drawing.text(left, text_y, style, vmm.name());
            let label = self.label(value);
            let mut label_left = left + BARS_START;
            if let Some(value) = value {
                let bar = Bar {
                    left: label_left,
                    top: bar_top,
                    width: (LONGEST_BAR * value / highest).max(SHORTEST_BAR),
                    height: BAR_HEIGHT,
                };
                drawing.bar(&bar, colour, &format!("{}: {label}", vmm.name()));
                label_left += bar.width + 8.0;
            }
            drawing.text(label_left, text_y, style, &label);
            bar_top += BAR_STEP;
        }
        Ok(())
    }
}

/// Draws the times of the live fork above the panels.
fn draw_fork(drawing: &mut Drawing, results: &HostResults) -> Result<(), ResultsError> {
    drawing.text(0.0, 16.0, TITLE, "Live fork of a running guest");
    drawing.text(WIDTH, 16.0, CLAIM, "only in Kiln");
    let figures = [
        (0.0, 118.0, FORK_ONE, "until the first clone runs"),
        (PANEL_STEP, 108.0, FORK_TEN, "until ten clones run"),
    ];
    for (left, width, metric, meaning) in figures {
        let time_ms = results.median(metric, Vmm::Kiln)?;
        drawing.text(left, 58.0, FIGURE, &format!("{} ms", headline(time_ms)));
        drawing.text(left + width, 58.0, LABEL, meaning);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::published_results::fixture::{chart_metrics, metric, results};
    use super::*;

    #[test]
    fn labels_and_claims_follow_the_medians() {
        let chart = chart(&results(&chart_metrics())).unwrap();
        for text in [
            "<title>Kiln: 4.0 ms</title>",
            "<title>Cloud Hypervisor: 12.1 ms</title>",
            "<title>Kiln: 0.25 s</title>",
            ">1.5× faster<",
            ">40× faster<",
            ">2.0× less<",
            ">7.2 ms<",
            ">43 ms<",
            "Kiln 1.0.0, Firecracker 1.0 and Cloud Hypervisor 2.0",
            "guest: Kiln 0.25 s, Firecracker 11.0 s, Cloud Hypervisor 10.0 s.",
        ] {
            assert!(chart.contains(text), "{text} is not in {chart}");
        }
    }

    #[test]
    fn a_claim_requires_an_advantage() {
        let mut metrics = chart_metrics();
        metrics[0] = metric(RESTORE, "lower", &[5.5, 6.0, 10.0]);
        let results = results(&metrics);
        let error = chart(&results).unwrap_err();
        assert!(matches!(error, ResultsError::NotAhead { .. }), "{error}");
        assert!(check_lead(&results).is_err());
    }

    #[test]
    fn widths_are_proportional_down_to_the_shortest() {
        let mut metrics = chart_metrics();
        metrics[1] = metric(SNAPSHOT, "lower", &[1.0, 11_000.0, 10_000.0]);
        let chart = chart(&results(&metrics)).unwrap();
        // A third of the longest bar, and the minimum.
        assert!(chart.contains("width='77.3'") && chart.contains("width='3.0'"));
    }

    #[test]
    fn an_unsupported_operation_has_no_bar() {
        let mut metrics = chart_metrics();
        metrics[1] = metric(SNAPSHOT, "lower", &[1000.0, 2000.0]);
        let chart = chart(&results(&metrics)).unwrap();
        assert!(chart.contains(">not supported<"));
        assert!(!chart.contains("Cloud Hypervisor: not supported</title>"));
    }
}
