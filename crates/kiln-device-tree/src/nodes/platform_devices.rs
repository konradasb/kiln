//! The devices that are not on the PCI bus.

use super::interrupts::shared;
use super::{device, phandle};
use crate::tree::Node;
use crate::{IdentityAddresses, InterruptingDevice, Platform, PowerButton};

/// The name of the clock signal of ARM's platform devices.
const CLOCK_SIGNAL_NAME: &str = "apb_pclk";

/// The name of the node of the serial port, without its address.
const SERIAL_PORT: &str = "serial";

/// Returns the nodes of all platform devices.
pub(super) fn all(platform: &Platform) -> Vec<Node> {
    let IdentityAddresses {
        clock,
        generation,
        interrupt,
    } = platform.identity;
    vec![
        clock_signal(),
        serial_port(&platform.serial_port),
        device("rtc", &["arm,pl031", "arm,primecell"], platform.clock)
            .cells("clocks", &[phandle::CLOCK_SIGNAL])
            .text("clock-names", CLOCK_SIGNAL_NAME),
        gpio_controller(&platform.power_button.controller),
        power_button(&platform.power_button),
        device("pvpanic", &["qemu,pvpanic-mmio"], platform.panic_device),
        device("rng", &["microsoft,vmgenid"], generation).cells("interrupts", &shared(interrupt)),
        device("ptp", &["amazon,vmclock"], clock).cells("interrupts", &shared(interrupt)),
    ]
}

/// Returns the name of the node of the serial port.
pub(super) fn serial_port_name(platform: &Platform) -> String {
    Node::at(SERIAL_PORT, platform.serial_port.registers.start).name
}

/// Returns the node of the serial port.
fn serial_port(port: &InterruptingDevice) -> Node {
    device(SERIAL_PORT, &["ns16550a"], port.registers)
        .cells("interrupts", &shared(port.interrupt))
        // The frequency of a PC. The emulated port has no real speed.
        .cells("clock-frequency", &[1_843_200])
}

/// Returns the node of the clock signal. The drivers of ARM's platform devices require one.
fn clock_signal() -> Node {
    Node::new("clock-24000000")
        .text("compatible", "fixed-clock")
        .cells("#clock-cells", &[0])
        .cells("clock-frequency", &[24_000_000])
        .cells("phandle", &[phandle::CLOCK_SIGNAL])
}

/// Returns the node of the GPIO controller.
fn gpio_controller(controller: &InterruptingDevice) -> Node {
    device(
        "gpio",
        &["arm,pl061", "arm,primecell"],
        controller.registers,
    )
    .cells("interrupts", &shared(controller.interrupt))
    .flag("gpio-controller")
    .cells("#gpio-cells", &[2])
    .flag("interrupt-controller")
    .cells("#interrupt-cells", &[2])
    .cells("clocks", &[phandle::CLOCK_SIGNAL])
    .text("clock-names", CLOCK_SIGNAL_NAME)
    .cells("phandle", &[phandle::GPIO_CONTROLLER])
}

/// Returns the node of the power button.
fn power_button(button: &PowerButton) -> Node {
    /// The code of the power key in Linux (`KEY_POWER`).
    const POWER_KEY: u32 = 116;
    /// The active level of the line: high.
    const ACTIVE_HIGH: u32 = 0;
    let key = Node::new("power")
        .text("label", "Power")
        .cells("linux,code", &[POWER_KEY])
        .cells(
            "gpios",
            &[phandle::GPIO_CONTROLLER, button.line, ACTIVE_HIGH],
        );
    Node::new("gpio-keys")
        .text("compatible", "gpio-keys")
        .child(key)
}
