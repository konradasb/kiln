# 0193: Dashboard and alert rules

**Context.** `docs/metrics.md` had example queries and alerts as text. Each operator had to build a
dashboard and rules from them. No test compared the queries with the metrics, and Prometheus does
not report a wrong name: a graph stays empty, and an alert never fires.

**Choice.**

- **The files are in `docs/monitoring`,** and [monitoring.md](../monitoring.md) explains them.
  `docs` already contains the files that users download and that have to match the code, such as
  `openapi.json`. The directories at the top level contain code and its build.
- **One dashboard with an overview and the details of one VM.** The overview has sums for each host
  and the 10 highest or lowest VMs, so the number of lines does not grow with the number of VMs.
- **The overview shows the firing alerts of Prometheus,** and has no thresholds of its own. The
  thresholds are only in the rules.
- **An alert only if a person has to act.** Rate limits, refused frames and high CPU use are only on
  the dashboard. Stopped VMs have no alert, because the metrics do not contain the reason.
- **A test in `xtask` compares all queries with the table of metrics.** Another test compares this
  table with the code. The queries also have to use `rate()` or `increase()` for each counter,
  because counters restart at zero with the process of a VM.

**Rejected.**

- *A crate that parses YAML, for the test.* The test accepts only the few forms that the file uses.
  `promtool` checks the syntax completely.
- *`promtool` as part of `cargo xtask check`.* It would be one more program that every contributor
  has to install, for a file that seldom changes. The unit tests of the rules contain the command.
- *Recording rules.* They would reduce the work of Prometheus for the overview, but the dashboard
  would then stay empty without them.
