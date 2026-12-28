//! Bare-metal hosts in AWS, which exist only for the jobs of one task.
//!
//! `lab/infrastructure/aws/` describes the account and its launch templates. A host costs money
//! until its termination, so nothing depends on the end of this program: a [`Guard`] in another
//! process terminates the host, and the host powers off after a time limit.

mod command;
mod guard;
mod project;

use std::error::Error;
use std::fs;
use std::process;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::Value;

use self::command::{AwsError, request, request_once};
use self::guard::Guard;
use self::project::Project;
use super::host::Host;
use crate::architecture::Architecture;
use crate::process::workspace_root;

pub(crate) use guard::{guard, stop_all};

/// The directory for the SSH host keys, relative to the workspace root.
const KEYS_DIRECTORY: &str = ".lab/aws";

/// The time after which a host powers off, which also terminates it. The network of this machine
/// may fail, and the expiry function in `lab/infrastructure/aws/` waits for 8 hours.
const TIME_LIMIT_MINUTES: u32 = 240;

/// The time limit for the boot of a host. Bare-metal hosts with x86-64 processors can need more
/// than ten minutes.
const BOOT_LIMIT: Duration = Duration::from_mins(20);

/// The time between two connection attempts or two requests for the same state.
const RETRY_INTERVAL: Duration = Duration::from_secs(5);

/// The time limit for the wait until the previous host no longer uses the quota. AWS needed six
/// minutes for a `c7g.metal`.
const QUOTA_LIMIT: Duration = Duration::from_mins(20);

/// The time between two attempts to use the quota.
const QUOTA_INTERVAL: Duration = Duration::from_secs(30);

/// The packages that the tests and the transfer of files require, beside those that
/// `lab/infrastructure/prepare-host.sh` always installs.
const PACKAGES: [&str; 4] = ["nftables", "passt", "rsync", "util-linux-extra"];

/// A type of host.
#[derive(Debug)]
pub(super) struct Model {
    /// The name of the host in `lab/infrastructure/aws/hosts.tf`.
    name: &'static str,
    /// The instance type of the launch template.
    instance_type: &'static str,
    /// The architecture.
    pub(super) architecture: Architecture,
}

/// Intel Sapphire Rapids.
pub(super) const INTEL: Model = Model {
    name: "intel",
    instance_type: "m7i.metal-24xl",
    architecture: Architecture::X86_64,
};

/// AMD EPYC with Zen 5.
pub(super) const AMD: Model = Model {
    name: "amd",
    instance_type: "c8a.metal-24xl",
    architecture: Architecture::X86_64,
};

/// AWS Graviton3.
pub(super) const ARM: Model = Model {
    name: "arm",
    instance_type: "c7g.metal",
    architecture: Architecture::Aarch64,
};

/// A running host.
#[derive(Debug)]
pub(super) struct Rental {
    /// The ID of the instance.
    instance: String,
    /// The connection to the host.
    pub(super) host: Host,
    /// Terminates the host.
    guard: Guard,
}

impl Rental {
    /// Starts a spot instance in the cheapest zone with free capacity, and prepares it.
    pub(super) fn start(model: &Model) -> Result<Self, Box<dyn Error>> {
        let started = Instant::now();
        let project = Project::from_environment()?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?;
        let token = format!("kiln-{}-{}", now.as_secs(), process::id());
        // The guard must exist first: this program could end during the request.
        let guard = Guard::start(&token)?;
        let instance = launch(&project, model, &token)?;
        let address = address(&instance)?;
        println!("{instance}: started at {address}");

        let keys = workspace_root().join(KEYS_DIRECTORY);
        fs::create_dir_all(&keys)?;
        let known_hosts = keys.join(&instance);
        let private_key = project.private_key();
        let host = Host::rented(&address, model.architecture, &known_hosts, &private_key);
        wait_for_boot(&host)?;
        host.prepare(TIME_LIMIT_MINUTES, &PACKAGES)?;
        println!("{instance}: ready after {} s", started.elapsed().as_secs());
        Ok(Self {
            instance,
            host,
            guard,
        })
    }

    /// Terminates the host. Fails if AWS has interrupted the spot instance before, because the
    /// results are then incomplete.
    pub(super) fn end(self) -> Result<(), Box<dyn Error>> {
        let interrupted = self.is_interrupted();
        self.guard.terminate()?;
        if interrupted? {
            return Err("AWS interrupted the spot instance: repeat the task".into());
        }
        Ok(())
    }

    /// Returns whether AWS has reclaimed the spot instance.
    fn is_interrupted(&self) -> Result<bool, AwsError> {
        let code = request(&[
            "describe-instances",
            "--instance-ids",
            &self.instance,
            "--query",
            "Reservations[].Instances[].StateReason.Code",
        ])?;
        Ok(texts(&code).any(|code| code.starts_with("Server.SpotInstance")))
    }
}

/// Starts a spot instance, and returns its ID. There is no fallback to an on-demand instance, which
/// costs two to three times as much.
fn launch(project: &Project, model: &Model, token: &str) -> Result<String, Box<dyn Error>> {
    let template = project.launch_template(model.name);
    let zones = zones_by_price(model)?;
    for zone in &zones {
        match launch_in(zone, &template, token) {
            Err(error) if error.is_lack_of_capacity() => println!("{zone}: no capacity"),
            instances => {
                let instances = instances?;
                let instance = texts(&instances).next().ok_or("AWS started no instance")?;
                return Ok(instance.to_owned());
            }
        }
    }
    Err(format!(
        "AWS has no spot capacity for {} in {}: try again later",
        model.instance_type,
        zones.join(", ")
    )
    .into())
}

/// Requests a spot instance in a zone, and returns a list with its ID. While the previous host
/// still uses the quota, this function waits, which costs nothing.
fn launch_in(zone: &str, template: &str, token: &str) -> Result<Value, AwsError> {
    let started = Instant::now();
    loop {
        let launched = request_once(&[
            "run-instances",
            "--launch-template",
            &format!("LaunchTemplateName={template}"),
            "--instance-market-options",
            "MarketType=spot",
            "--placement",
            &format!("AvailabilityZone={zone}"),
            "--client-token",
            &format!("{token}-{zone}"),
            "--query",
            "Instances[].InstanceId",
        ]);
        match launched {
            Err(error) if error.is_lack_of_quota() && started.elapsed() < QUOTA_LIMIT => {
                println!("the previous host still uses the quota: waiting");
                thread::sleep(QUOTA_INTERVAL);
            }
            launched => return launched,
        }
    }
}

/// Returns the availability zones of the instance type, the cheapest first.
fn zones_by_price(model: &Model) -> Result<Vec<String>, AwsError> {
    let prices = request(&[
        "describe-spot-price-history",
        "--instance-types",
        model.instance_type,
        "--product-descriptions",
        "Linux/UNIX",
        "--start-time",
        // A start in the future selects the current prices.
        "2100-01-01T00:00:00Z",
        "--query",
        "SpotPriceHistory[].[AvailabilityZone,SpotPrice]",
    ])?;
    Ok(sorted_by_price(&prices))
}

/// Returns the zones of a list of pairs of a zone and a price, sorted by price.
fn sorted_by_price(prices: &Value) -> Vec<String> {
    let pairs = prices.as_array().into_iter().flatten();
    let mut zones: Vec<(f64, &str)> = pairs
        .filter_map(|pair| {
            let price = pair.get(1)?.as_str()?.parse().ok()?;
            Some((price, pair.get(0)?.as_str()?))
        })
        .collect();
    zones.sort_by(|one, other| one.0.total_cmp(&other.0));
    zones.into_iter().map(|(_, zone)| zone.to_owned()).collect()
}

/// Waits until an instance has a public address, and returns the address.
fn address(instance: &str) -> Result<String, Box<dyn Error>> {
    let started = Instant::now();
    loop {
        let addresses = request(&[
            "describe-instances",
            "--instance-ids",
            instance,
            "--query",
            "Reservations[].Instances[].PublicIpAddress",
        ]);
        match addresses {
            // A new instance is not visible to all servers of AWS at once.
            Err(error) if !error.is_unknown_instance() => return Err(error.into()),
            Ok(addresses) if texts(&addresses).next().is_some() => {
                return Ok(texts(&addresses).collect());
            }
            _ if started.elapsed() > BOOT_LIMIT => {
                return Err(format!("{instance} has no public address").into());
            }
            _ => thread::sleep(RETRY_INTERVAL),
        }
    }
}

/// Waits until the host accepts connections.
fn wait_for_boot(host: &Host) -> Result<(), Box<dyn Error>> {
    let started = Instant::now();
    while !host.is_reachable() {
        if started.elapsed() > BOOT_LIMIT {
            return Err(format!("no SSH connection after {} s", BOOT_LIMIT.as_secs()).into());
        }
        thread::sleep(RETRY_INTERVAL);
    }
    Ok(())
}

/// Prints the hosts that cost money.
pub(crate) fn list() -> Result<(), AwsError> {
    let project = Project::from_environment()?;
    let hosts = request(&[
        "describe-instances",
        "--filters",
        &project.hosts_filter(),
        guard::STATES_WITH_COST,
        "--query",
        "Reservations[].Instances[].[InstanceId,InstanceType,State.Name,LaunchTime]",
    ])?;
    let hosts: Vec<_> = hosts.as_array().into_iter().flatten().collect();
    if hosts.is_empty() {
        println!("no AWS host exists");
    }
    for host in hosts {
        println!("{}", texts(host).collect::<Vec<_>>().join("  "));
    }
    Ok(())
}

/// Returns the strings of a JSON list.
fn texts(list: &Value) -> impl Iterator<Item = &str> {
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_cheapest_zone_is_first() {
        let prices = json!([
            ["b", "1.10"],
            ["a", "0.90"],
            ["c", "10.0"],
            ["d", "unknown"],
            []
        ]);
        assert_eq!(sorted_by_price(&prices), ["a", "b", "c"]);
        assert_eq!(sorted_by_price(&Value::Null), Vec::<String>::new());
    }

    #[test]
    fn the_launch_templates_exist() {
        let hosts =
            fs::read_to_string(workspace_root().join("lab/infrastructure/aws/hosts.tf")).unwrap();
        for model in [INTEL, AMD, ARM] {
            let line = hosts.lines().find(|line| {
                line.trim_start().starts_with(model.name) && line.contains(model.instance_type)
            });
            assert!(line.is_some(), "{}", model.name);
        }
    }
}
