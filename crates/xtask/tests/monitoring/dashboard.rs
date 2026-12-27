//! The checks of the Grafana dashboard.

use std::collections::BTreeSet;

use serde_json::Value;

use crate::metrics::Metrics;
use crate::promql::problems;
use crate::{labels_in_templates, read};

/// The dashboard.
const DASHBOARD: &str = "docs/monitoring/kiln-dashboard.json";

/// The data source of all queries, which is a variable. An identifier of a real data source would
/// exist in only one Grafana.
const DATA_SOURCE: &str = "${datasource}";

/// The width of a dashboard, in columns.
const COLUMNS: u64 = 24;

/// Returns the dashboard.
fn dashboard() -> Value {
    serde_json::from_str(&read(DASHBOARD)).unwrap()
}

/// Returns the items of a list.
fn list<'value>(value: &'value Value, field: &str) -> &'value [Value] {
    value[field].as_array().map_or(&[], Vec::as_slice)
}

/// Returns a text, which is empty if the field does not exist.
fn text<'value>(value: &'value Value, field: &str) -> &'value str {
    value[field].as_str().unwrap_or_default()
}

/// Returns the panels without the headings of the rows.
fn panels(dashboard: &Value) -> impl Iterator<Item = &Value> {
    let panels = list(dashboard, "panels").iter();
    panels.filter(|panel| panel["type"] != "row")
}

/// Returns the cells of the grid that a panel covers.
fn cells(panel: &Value) -> impl Iterator<Item = (u64, u64)> {
    let [x, y, width, height] =
        ["x", "y", "w", "h"].map(|field| panel["gridPos"][field].as_u64().unwrap());
    assert!(x + width <= COLUMNS, "{}", panel["title"]);
    (y..y + height).flat_map(move |row| (x..x + width).map(move |column| (row, column)))
}

#[test]
fn the_dashboard_can_be_imported_into_any_grafana() {
    let dashboard = dashboard();
    assert_eq!(dashboard["id"], Value::Null, "an ID belongs to one Grafana");
    let variables = list(&dashboard["templating"], "list");
    let names: Vec<_> = variables
        .iter()
        .map(|variable| text(variable, "name"))
        .collect();
    assert_eq!(names, ["datasource", "host", "vm"]);
    for source in panels(&dashboard).chain(&variables[1..]) {
        assert_eq!(source["datasource"]["uid"], DATA_SOURCE, "{source}");
    }
}

#[test]
fn every_panel_is_described_and_has_a_place() {
    let dashboard = dashboard();
    let mut ids = BTreeSet::new();
    let mut covered = BTreeSet::new();
    for panel in list(&dashboard, "panels") {
        let title = text(panel, "title");
        assert!(!title.is_empty(), "{panel}");
        assert!(ids.insert(panel["id"].as_u64().unwrap()), "{title}");
        for cell in cells(panel) {
            assert!(covered.insert(cell), "{title} covers another panel");
        }
    }
    for panel in panels(&dashboard) {
        let title = text(panel, "title");
        assert!(text(panel, "description").ends_with('.'), "{title}");
        let unit = text(&panel["fieldConfig"]["defaults"], "unit");
        assert!(!unit.is_empty(), "{title} has no unit");
    }
}

#[test]
fn every_query_uses_known_metrics() {
    let metrics = Metrics::documented();
    let dashboard = dashboard();
    for panel in panels(&dashboard) {
        let title = text(panel, "title");
        let targets = list(panel, "targets");
        assert!(!targets.is_empty(), "{title}");
        for target in targets {
            assert_eq!(target["datasource"]["uid"], DATA_SOURCE, "{title}");
            let query = text(target, "expr");
            assert!(query.contains(r#"instance=~"$host""#), "{title}: {query}");
            let labels = labels_in_templates(text(target, "legendFormat"));
            assert_eq!(problems(query, &labels, &metrics), [""; 0], "{title}");
        }
    }
    for variable in &list(&dashboard["templating"], "list")[1..] {
        let query = text(&variable["query"], "query");
        let query = query.strip_prefix("label_values(").unwrap();
        let (query, label) = query.strip_suffix(')').unwrap().rsplit_once(", ").unwrap();
        assert_eq!(problems(query, &[label], &metrics), [""; 0]);
    }
}
