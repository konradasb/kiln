//! Checks the numbers in `docs/DX-COMPARISON.md` against its commands, and that Kiln never needs
//! more steps than another VMM.
//!
//! `cargo xtask test-guides` runs the commands themselves.

use std::fs;
use std::path::Path;

/// The VMMs, in the order of the columns.
const VMMS: [&str; 3] = ["Kiln", "Firecracker", "Cloud Hypervisor"];

/// The numbers for one task, for each VMM.
#[derive(Debug, Default, Eq, PartialEq)]
struct Task {
    /// The heading.
    name: String,
    /// The number of commands.
    steps: [usize; 3],
    /// The number of lines in configuration files.
    configuration: [usize; 3],
}

/// Returns the number of commands and of lines in configuration files in a block. Waits and the
/// further lines of a command do not count.
fn count(block: &[&str]) -> (usize, usize) {
    let (mut steps, mut configuration) = (0, 0);
    let (mut is_file, mut is_quoted, mut is_continued) = (false, false, false);
    for line in block {
        if is_file {
            is_file = *line != "END";
            configuration += usize::from(is_file);
            continue;
        }
        is_file = line.ends_with("<<END");
        let is_first_line = !is_quoted && !is_continued;
        steps += usize::from(is_first_line && !is_file && !line.starts_with("sleep"));
        is_quoted ^= line.matches('\'').count() % 2 == 1;
        is_continued = line.ends_with('\\');
    }
    (steps, configuration)
}

/// Returns the numbers for all tasks in the section "Commands".
fn count_tasks(page: &str) -> Vec<Task> {
    let mut tasks: Vec<Task> = Vec::new();
    let mut vmm = None;
    let mut lines = page.lines();
    while let Some(line) = lines.next() {
        if let Some(name) = line.strip_prefix("### ") {
            tasks.push(Task {
                name: name.to_owned(),
                ..Task::default()
            });
            vmm = None;
        } else if let Some(label) = line.strip_prefix("**") {
            let label = label.strip_suffix("**");
            vmm = VMMS.iter().position(|name| Some(*name) == label);
        } else if line == "```bash" {
            let block: Vec<_> = lines.by_ref().take_while(|line| *line != "```").collect();
            // A block without a label prepares the next task.
            if let (Some(vmm), Some(task)) = (vmm.take(), tasks.last_mut()) {
                let (steps, configuration) = count(&block);
                task.steps[vmm] += steps;
                task.configuration[vmm] += configuration;
            }
        }
    }
    tasks
}

/// Returns a line of the table.
fn row(label: &str, numbers: [usize; 3]) -> String {
    let [kiln, firecracker, cloud_hypervisor] = numbers;
    format!("| {label} | {kiln} | {firecracker} | {cloud_hypervisor} |")
}

/// Returns the sums of a number of all tasks.
fn sums(tasks: &[Task], number: impl Fn(&Task) -> [usize; 3]) -> [usize; 3] {
    [0, 1, 2].map(|vmm| tasks.iter().map(|task| number(task)[vmm]).sum())
}

#[test]
fn the_table_has_the_numbers_of_the_commands() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/DX-COMPARISON.md");
    let page = fs::read_to_string(path).unwrap();
    let tasks = count_tasks(&page);
    assert_eq!(tasks.len(), 6, "{tasks:?}");
    let mut rows: Vec<_> = tasks
        .iter()
        .map(|task| {
            let anchor = task.name.to_lowercase().replace(' ', "-");
            row(&format!("[{}](#{anchor})", task.name), task.steps)
        })
        .collect();
    rows.push(row("**All steps**", sums(&tasks, |task| task.steps)));
    rows.push(row(
        "Lines of configuration",
        sums(&tasks, |task| task.configuration),
    ));
    let missing: Vec<_> = rows.iter().filter(|row| !page.contains(*row)).collect();
    assert_eq!(missing.len(), 0, "expected these rows: {missing:#?}");
    for task in &tasks {
        let [kiln, others @ ..] = task.steps;
        assert!(
            kiln > 0 && others.iter().all(|&steps| kiln <= steps),
            "{task:?}"
        );
    }
}

#[test]
fn only_commands_are_steps() {
    let block = [
        "cat >vm.json <<END",
        "{",
        "}",
        "END",
        "start --with \\",
        "  two lines &",
        "sleep 1",
        "curl -d '{",
        "  \"name\": { \"a\": 1 },",
        "  \"list\": []",
        "}'",
        "curl \\",
        "  -d '{\"a\": 1}'",
        "stop",
    ];
    assert_eq!(count(&block), (4, 2));
}
