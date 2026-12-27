//! The registers of a 16550A.

/// The register offsets. A read-only and a write-only register share one offset.
pub(super) mod offset {
    /// The receive and transmit registers, or the low byte of the divisor.
    pub(in super::super) const DATA: u64 = 0;
    /// The interrupt enable register, or the high byte of the divisor.
    pub(in super::super) const INTERRUPT_ENABLE: u64 = 1;
    /// The interrupt identification register (read-only).
    pub(in super::super) const INTERRUPT_CAUSE: u64 = 2;
    /// The FIFO control register (write-only).
    pub(in super::super) const FIFO_CONTROL: u64 = 2;
    /// The line control register.
    pub(in super::super) const LINE_CONTROL: u64 = 3;
    /// The modem control register.
    pub(in super::super) const MODEM_CONTROL: u64 = 4;
    /// The line status register.
    pub(in super::super) const LINE_STATUS: u64 = 5;
    /// The modem status register.
    pub(in super::super) const MODEM_STATUS: u64 = 6;
    /// The scratch register.
    pub(in super::super) const SCRATCH: u64 = 7;
}

/// The bits of the interrupt enable register.
pub(super) struct InterruptEnable;

impl InterruptEnable {
    /// Received data available.
    pub(super) const RECEIVED: u8 = 1 << 0;
    /// Transmitter empty.
    pub(super) const SENT: u8 = 1 << 1;
    /// All valid bits, including those for line and modem status, which never change.
    pub(super) const ALL: u8 = 0x0f;
}

/// The cause of an interrupt.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Cause {
    /// No interrupt is pending.
    None,
    /// Transmitter empty.
    Sent,
    /// Received data available.
    Received,
}

impl Cause {
    /// The bits that report enabled FIFOs.
    pub(super) const FIFO_ENABLED: u8 = 0b11 << 6;

    /// Returns the value in the interrupt identification register.
    pub(super) fn number(self) -> u8 {
        match self {
            Self::None => 0b001,
            Self::Sent => 0b010,
            Self::Received => 0b100,
        }
    }
}

/// The bits of the FIFO control register.
pub(super) struct FifoControl;

impl FifoControl {
    /// Enables the FIFOs.
    pub(super) const ENABLE: u8 = 1 << 0;
    /// Clears the receive FIFO.
    pub(super) const CLEAR_RECEIVED: u8 = 1 << 1;
}

/// The bits of the line control register.
pub(super) struct LineControl;

impl LineControl {
    /// Selects the divisor latch at the first two offsets.
    pub(super) const DIVISOR_ACCESS: u8 = 1 << 7;
}

/// The bits of the modem control register.
pub(super) struct ModemControl;

impl ModemControl {
    /// Data terminal ready.
    pub(super) const TERMINAL_READY: u8 = 1 << 0;
    /// Request to send.
    pub(super) const REQUEST_TO_SEND: u8 = 1 << 1;
    /// Auxiliary output 1, which has no function.
    pub(super) const OUTPUT_1: u8 = 1 << 2;
    /// Auxiliary output 2, which gates the interrupt line on a PC. Kernels set it when they enable
    /// interrupts, so Kiln ignores it.
    pub(super) const OUTPUT_2: u8 = 1 << 3;
    /// Loopback mode.
    pub(super) const LOOPBACK: u8 = 1 << 4;
    /// All valid bits.
    pub(super) const ALL: u8 = 0x1f;
}

/// The bits of the line status register.
pub(super) struct LineStatus;

impl LineStatus {
    /// Received data available.
    pub(super) const RECEIVED: u8 = 1 << 0;
    /// The transmit FIFO and the transmitter are empty.
    pub(super) const SENT: u8 = 0b11 << 5;
}

/// The bits of the modem status register.
pub(super) struct ModemStatus;

impl ModemStatus {
    /// Clear to send.
    pub(super) const CLEAR_TO_SEND: u8 = 1 << 4;
    /// Data set ready.
    pub(super) const DATA_SET_READY: u8 = 1 << 5;
    /// Ring indicator.
    pub(super) const RING: u8 = 1 << 6;
    /// Carrier detect.
    pub(super) const CARRIER: u8 = 1 << 7;
    /// The status of a connected and ready peer.
    pub(super) const CONNECTED: u8 = Self::CLEAR_TO_SEND | Self::DATA_SET_READY | Self::CARRIER;
}
