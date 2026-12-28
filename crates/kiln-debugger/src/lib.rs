//! GDB remote protocol for debuggers of a guest kernel.
//!
//! A [`Session`] receives the bytes of a debugger and answers them. It reads and changes the guest
//! through the trait [`Guest`], and leaves everything that affects the whole VM to its caller, as a
//! [`Request`]. The crate has no threads, files or hypervisor, so all of it can be tested without a
//! VM.
//!
//! The registers, the memory and the page tables of the guest are untrusted. The debugger is
//! trusted with the guest, but not with this process: its input can cause errors, and never a panic
//! or an allocation without a limit.
#![forbid(unsafe_code)]

mod breakpoints;
mod command;
mod exception_entry;
mod guest;
mod hexadecimal;
mod interrupt_mask;
mod packet;
mod registers;
mod session;
mod stopped_guest;
mod target_description;
mod translation;

pub use breakpoints::{Access, HardwareBreakpoint, HardwareSlots};
pub use guest::{Guest, GuestError};
pub use packet::ProtocolError;
pub use registers::{Architecture, Registers};
pub use session::{Exception, Exit, Motion, Request, Session, Stop, Trap, VcpuRun};
pub use translation::{Translation, translate};
