//! Egress allowlist for guest network frames.
//!
//! Kiln processes every frame that a guest sends, and can therefore filter the frames itself. This
//! requires no privileges on the host, and the rules can change at any time.
//!
//! The filter examines outgoing frames. The network that Kiln creates for a guest admits only
//! connections from the host and replies to the guest. The guest may always reply to the host, and
//! all other traffic requires a rule. No connection is tracked.
//!
//! For rules with domain names, the filter also examines the messages between the guest and its
//! name server. It answers questions for other names itself, and permits the addresses in the
//! responses. The caller must pass the messages in memory that the guest cannot modify.
//!
//! Frames with unknown contents are dropped. Networks that Kiln creates support only IPv4, so the
//! filter recognises only IPv4 and ARP.
#![forbid(unsafe_code)]
#![cfg_attr(not(test), warn(clippy::arithmetic_side_effects))]

mod datagram;
mod destination;
mod dns;
mod domain_name;
mod internet;
mod lookups;
mod packet;
mod service;

use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard};
use std::time::Instant;

pub use destination::{AddressRange, Destination, InvalidDestination, NameRange};
pub use lookups::ResolvedAddress;
pub use packet::HEAD_SIZE;
pub use service::{PortRange, Protocol};

use datagram::Datagram;
use dns::Question;
use lookups::Lookups;
use packet::{Message, NAME_SERVER_PORT, Packet};

/// The number of bytes of a question to the name server that the filter examines, including the
/// virtio-net header. The guest cannot send a longer question for a permitted name.
pub const QUESTION_SIZE: usize = HEAD_SIZE + 512;

/// The addresses around the guest in a network that Kiln has created.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Surroundings {
    /// The address of the host, to which the guest may always reply.
    pub host: Ipv4Addr,
    /// The name server of the guest.
    pub name_server: Ipv4Addr,
}

/// The egress filter of a guest.
#[derive(Debug)]
pub struct PacketFilter {
    /// The addresses around the guest.
    surroundings: Surroundings,
    /// The permitted destinations.
    allowed: Mutex<Arc<Vec<Destination>>>,
    /// The number of changes of the permitted destinations.
    change_count: AtomicU64,
    /// The names that the guest has looked up.
    lookups: Mutex<Lookups>,
    /// Orders questions of the guest and the reception of frames. Frames are received under the
    /// shared lock, and a question is recorded under the exclusive one.
    reception: RwLock<()>,
}

/// The permission to receive frames for the guest. No question of the guest can leave until this
/// value is dropped.
#[derive(Debug)]
pub struct Reception<'filter> {
    /// The names that the guest has looked up.
    lookups: &'filter Mutex<Lookups>,
    /// Delays new questions.
    _guard: RwLockReadGuard<'filter, ()>,
}

impl Reception<'_> {
    /// Returns whether a response of the name server is expected. The next frame must then pass
    /// through [`PacketFilter::note_response`]. Only such a frame can change the result.
    #[must_use]
    pub fn awaits_response(&self, now: Instant) -> bool {
        access(self.lookups).awaits_response(now)
    }
}

/// The rules of a filter at the time of [`PacketFilter::rules`].
#[derive(Debug)]
pub struct Rules<'filter> {
    /// The addresses around the guest.
    surroundings: Surroundings,
    /// The permitted destinations.
    allowed: Arc<Vec<Destination>>,
    /// The names that the guest has looked up.
    lookups: &'filter Mutex<Lookups>,
    /// Orders questions and the reception of frames.
    reception: &'filter RwLock<()>,
}

/// The decision about a frame.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Verdict {
    /// The frame can be sent.
    Permitted,
    /// The frame must be dropped.
    Refused,
    /// The frame is a question to the name server. [`Rules::permit_question`] decides, and needs
    /// more of its content.
    Question,
}

impl PacketFilter {
    /// Creates a filter with these permitted destinations.
    #[must_use]
    pub fn new(surroundings: Surroundings, allowed: Vec<Destination>) -> Self {
        Self {
            surroundings,
            allowed: Mutex::new(Arc::new(allowed)),
            change_count: AtomicU64::new(0),
            lookups: Mutex::default(),
            reception: RwLock::default(),
        }
    }

    /// Replaces the permitted destinations. The new rules also apply to existing connections.
    ///
    /// This does not wait for frames that are being sent, because their contents can be in guest
    /// memory that is still missing after a restore.
    pub fn allow_only(&self, allowed: Vec<Destination>) {
        *self.allowed() = Arc::new(allowed);
        // A thread that finds this count then finds the new list.
        self.change_count.fetch_add(1, Ordering::Release);
    }

    /// Returns the number of calls of [`Self::allow_only`]. The rules are out of date once this
    /// number differs from that before the call of [`Self::rules`].
    #[must_use]
    pub fn change_count(&self) -> u64 {
        self.change_count.load(Ordering::Acquire)
    }

    /// Returns the permitted destinations. A poisoned lock is harmless, because the list is only
    /// ever replaced as a whole.
    fn allowed(&self) -> MutexGuard<'_, Arc<Vec<Destination>>> {
        self.allowed.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Returns the current rules, or `None` if all frames are permitted.
    pub fn rules(&self) -> Option<Rules<'_>> {
        let allowed = Arc::clone(&self.allowed());
        let is_open = allowed.contains(&Destination::Everything);
        (!is_open).then_some(Rules {
            surroundings: self.surroundings,
            allowed,
            lookups: &self.lookups,
            reception: &self.reception,
        })
    }

    /// Permits the reception of a bounded number of frames for the guest. Another thread that
    /// processes a question of the guest waits until the returned value is dropped, so a response
    /// never arrives unnoticed.
    #[must_use]
    pub fn begin_reception(&self) -> Reception<'_> {
        let guard = self.reception.read();
        Reception {
            _guard: guard.unwrap_or_else(PoisonError::into_inner),
            lookups: &self.lookups,
        }
    }

    /// Permits the addresses in a frame for the guest, if the frame is an expected response of the
    /// name server. The frame includes the virtio-net header, and the guest must not be able to
    /// modify it.
    pub fn note_response(&self, frame: &[u8], now: Instant) {
        if let Some(datagram) = Datagram::parse(frame)
            && *datagram.sender.ip() == self.surroundings.name_server
            && datagram.sender.port() == NAME_SERVER_PORT
        {
            access(&self.lookups).note_response(&datagram, now);
        }
    }

    /// Returns whether [`Self::take_denial`] has a frame.
    #[must_use]
    pub fn has_denial(&self) -> bool {
        access(&self.lookups).has_denial()
    }

    /// Takes the next frame for the guest that answers a refused question, without a virtio-net
    /// header.
    #[must_use]
    pub fn take_denial(&self) -> Option<Vec<u8>> {
        access(&self.lookups).take_denial()
    }

    /// Returns the addresses that the guest can reach because of the names that it has looked up.
    /// The VM must be paused.
    #[must_use]
    pub fn resolved(&self) -> Vec<ResolvedAddress> {
        access(&self.lookups).resolved()
    }

    /// Restores the addresses of [`Self::resolved`]. The guest can still have them in a cache, or
    /// use them for a connection. The VM is paused until [`Self::end_pause`].
    pub fn restore(&self, addresses: Vec<ResolvedAddress>, now: Instant) {
        access(&self.lookups).restore(addresses, now);
    }

    /// Forgets the names that the guest has looked up, and their addresses, for a reboot.
    pub fn forget_lookups(&self) {
        access(&self.lookups).forget();
    }

    /// Records the start of a pause of the VM, during which no permitted address expires.
    pub fn begin_pause(&self, now: Instant) {
        access(&self.lookups).begin_pause(now);
    }

    /// Discounts a pause of the VM, during which the guest could not use any address.
    pub fn end_pause(&self, now: Instant) {
        access(&self.lookups).end_pause(now);
    }
}

/// Returns exclusive access to the lookups. A poisoned lock is harmless, because each entry is
/// valid by itself.
fn access(lookups: &Mutex<Lookups>) -> MutexGuard<'_, Lookups> {
    lookups.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Rules<'_> {
    /// Decides about a frame. `head` contains the virtio header and the start of the frame,
    /// [`HEAD_SIZE`] bytes in total, or less if the frame is shorter. It must be a copy that the
    /// guest cannot modify.
    #[must_use]
    pub fn check(&self, head: &[u8], now: Instant) -> Verdict {
        let is_permitted = match Packet::parse(head) {
            Some(Packet::AddressResolution) => true,
            Some(Packet::Ipv4 { receiver, message }) => {
                let is_question = receiver == self.surroundings.name_server
                    && matches!(message, Message::Udp { port } if port == NAME_SERVER_PORT);
                if is_question && self.names().next().is_some() {
                    return Verdict::Question;
                }
                let is_answer = receiver == self.surroundings.host && message.is_answer();
                is_answer
                    || self.reach(receiver, message)
                    || self.reach_by_name(receiver, message, now)
            }
            None => false,
        };
        if is_permitted {
            Verdict::Permitted
        } else {
            Verdict::Refused
        }
    }

    /// Returns whether a question to the name server is permitted. `frame` contains the virtio
    /// header and the start of the frame, [`QUESTION_SIZE`] bytes in total, or less if the frame is
    /// shorter. It must be a copy that the guest cannot modify.
    ///
    /// If the question is for a name that no rule permits, the filter creates a response for the
    /// guest: see [`PacketFilter::take_denial`].
    #[must_use]
    pub fn permit_question(&self, frame: &[u8], now: Instant) -> bool {
        let port = NAME_SERVER_PORT;
        let is_open = self.reach(self.surroundings.name_server, Message::Udp { port });
        let datagram = Datagram::parse(frame);
        let question = datagram.and_then(|datagram| Question::parse(datagram.content));
        let (Some(datagram), Some(question)) = (datagram, question) else {
            return is_open;
        };
        // Waits for frames that are being received without an inspection.
        let reception = self.reception.write();
        let _reception = reception.unwrap_or_else(PoisonError::into_inner);
        let mut lookups = access(self.lookups);
        if self.names().any(|names| names.has(&question.name)) {
            lookups.add_question(datagram.sender.port(), question, now);
            return true;
        }
        if !is_open {
            log::debug!("the guest may not look up {}", question.name.as_str());
            lookups.deny(&datagram);
        }
        is_open
    }

    /// Returns the rules with names.
    fn names(&self) -> impl Iterator<Item = &NameRange> {
        self.allowed
            .iter()
            .filter_map(|destination| match destination {
                Destination::Names(names) => Some(names),
                _ => None,
            })
    }

    /// Returns whether a rule permits a message to one of the names that have this address.
    fn reach_by_name(&self, receiver: Ipv4Addr, message: Message, now: Instant) -> bool {
        // Without such a rule, the lock is not necessary.
        self.names().next().is_some()
            && access(self.lookups).reach(receiver, now, |name| {
                self.names().any(|names| names.covers(name, message))
            })
    }

    /// Returns whether a rule with addresses permits a message to this address.
    fn reach(&self, receiver: Ipv4Addr, message: Message) -> bool {
        let is_question = receiver == self.surroundings.name_server && message.asks_name_server();
        self.allowed.iter().any(|destination| match destination {
            Destination::Everything => true,
            // Includes the name server of the guest, which has a private address.
            Destination::Internet => is_question || internet::has(receiver),
            Destination::NameServer => is_question,
            Destination::Addresses(range) => range.covers(receiver, message),
            Destination::Names(_) => false,
        })
    }
}

#[cfg(test)]
mod tests;
