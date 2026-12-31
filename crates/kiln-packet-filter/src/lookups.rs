//! The names that the guest has looked up, and the addresses in the responses.
//!
//! All state that a guest can create is bounded. When a limit is reached, a new entry replaces the
//! oldest, so a guest can only harm itself.

use std::collections::{BTreeMap, VecDeque};
use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::datagram::Datagram;
use crate::dns::Question;
use crate::domain_name::DomainName;
use crate::internet;

/// The maximum number of addresses, counted once for each name.
const MAX_ADDRESSES: usize = 1024;

/// The maximum number of questions without a response.
const MAX_QUESTIONS: usize = 64;

/// The maximum number of denials that wait for the guest.
const MAX_DENIALS: usize = 16;

/// The time for which a response is expected. Common resolvers wait for 5 seconds.
const QUESTION_LIFE: Duration = Duration::from_secs(30);

/// The time for which an address remains permitted after the last packet to it. Programs use
/// connections and addresses for longer than the name server permits.
const ADDRESS_LIFE: Duration = Duration::from_hours(1);

/// The maximum time for which an unused address remains permitted, even if the name server permits
/// more.
const MAX_VALIDITY: Duration = Duration::from_hours(24);

/// A public address of a name that the guest has looked up.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ResolvedAddress {
    /// The address.
    pub address: Ipv4Addr,
    /// The name.
    pub name: String,
}

/// The lookups of a guest.
#[derive(Debug, Default)]
pub(crate) struct Lookups {
    /// The questions without a response, from the oldest to the newest.
    questions: VecDeque<OpenQuestion>,
    /// The time until which each address of each name is permitted.
    addresses: BTreeMap<(Ipv4Addr, DomainName), Instant>,
    /// The frames that deny a name, from the oldest to the newest.
    denials: VecDeque<Vec<u8>>,
    /// The start of the current pause of the VM. Addresses that were permitted at this time stay
    /// permitted during the pause.
    paused_at: Option<Instant>,
}

/// A question that was sent to the name server.
#[derive(Debug)]
struct OpenQuestion {
    /// The port of the guest that receives the response.
    port: u16,
    /// The question.
    question: Question,
    /// The time until which a response is accepted.
    end: Instant,
}

impl Lookups {
    /// Records a question that was sent from this port.
    pub(crate) fn add_question(&mut self, port: u16, question: Question, now: Instant) {
        self.questions
            .retain(|open| (open.port, open.question.id) != (port, question.id));
        if self.questions.len() >= MAX_QUESTIONS {
            self.questions.pop_front();
        }
        self.questions.push_back(OpenQuestion {
            port,
            question,
            end: later(now, QUESTION_LIFE),
        });
    }

    /// Returns whether a response is expected.
    pub(crate) fn awaits_response(&mut self, now: Instant) -> bool {
        while self.questions.front().is_some_and(|open| open.end < now) {
            self.questions.pop_front();
        }
        !self.questions.is_empty()
    }

    /// Records the public addresses in a datagram from the name server, if it is the response to an
    /// open question.
    pub(crate) fn note_response(&mut self, datagram: &Datagram<'_>, now: Instant) {
        let port = datagram.receiver.port();
        let found = self.questions.iter().enumerate().find_map(|(index, open)| {
            let is_receiver = open.port == port;
            let question = is_receiver.then_some(&open.question)?;
            Some((index, question.addresses(datagram.content)?))
        });
        let Some((index, addresses)) = found else {
            return;
        };
        let Some(OpenQuestion { question, .. }) = self.questions.remove(index) else {
            return;
        };
        for (address, validity) in addresses {
            let validity = validity.clamp(ADDRESS_LIFE, MAX_VALIDITY);
            self.permit(address, question.name.clone(), later(now, validity), now);
        }
    }

    /// Permits an address of a name until `end`.
    ///
    /// Whoever owns a domain chooses its addresses. A private address could be that of a service
    /// which trusts the network, such as the metadata service of a cloud, so it is ignored.
    fn permit(&mut self, address: Ipv4Addr, name: DomainName, end: Instant, now: Instant) {
        if !internet::has(address) {
            log::debug!(
                "ignoring the private address {address} of {}",
                name.as_str()
            );
            return;
        }
        let key = (address, name);
        if !self.addresses.contains_key(&key) && self.addresses.len() >= MAX_ADDRESSES {
            self.addresses.retain(|_, end| *end >= now);
            while self.addresses.len() >= MAX_ADDRESSES {
                let oldest = self.addresses.iter().min_by_key(|(_, end)| **end);
                let Some(oldest) = oldest.map(|(key, _)| key.clone()) else {
                    break;
                };
                self.addresses.remove(&oldest);
            }
        }
        let permitted = self.addresses.entry(key).or_insert(end);
        *permitted = end.max(*permitted);
    }

    /// Returns whether the guest can send a packet to an address, because one of the names of the
    /// address is permitted. The address then stays permitted.
    pub(crate) fn reach(
        &mut self,
        address: Ipv4Addr,
        now: Instant,
        is_permitted: impl Fn(&DomainName) -> bool,
    ) -> bool {
        let first = (address, DomainName::default());
        let names = self.addresses.range_mut(first..);
        let names = names.take_while(|((known, _), _)| *known == address);
        let mut is_reachable = false;
        for ((_, name), end) in names {
            if *end >= now && is_permitted(name) {
                *end = later(now, ADDRESS_LIFE).max(*end);
                is_reachable = true;
            }
        }
        is_reachable
    }

    /// Adds the response that a name does not exist.
    pub(crate) fn deny(&mut self, question: &Datagram<'_>) {
        let denial = Question::denial(question.content);
        let frame = denial.and_then(|denial| question.reply(&denial));
        if self.denials.len() < MAX_DENIALS {
            self.denials.extend(frame);
        }
    }

    /// Returns whether a denial waits for the guest.
    pub(crate) fn has_denial(&self) -> bool {
        !self.denials.is_empty()
    }

    /// Takes the frame of the oldest denial.
    pub(crate) fn take_denial(&mut self) -> Option<Vec<u8>> {
        self.denials.pop_front()
    }

    /// Returns the addresses that are permitted during the current pause of the VM.
    pub(crate) fn resolved(&self) -> Vec<ResolvedAddress> {
        let is_permitted = |end: &Instant| self.paused_at.is_none_or(|start| *end >= start);
        let addresses = self.addresses.iter().filter(|(_, end)| is_permitted(end));
        let addresses = addresses.map(|((address, name), _)| ResolvedAddress {
            address: *address,
            name: name.as_str().to_owned(),
        });
        addresses.collect()
    }

    /// Permits these addresses as if they had just been used by a VM that is paused since then.
    ///
    /// Kiln never saves more than [`MAX_ADDRESSES`], but the state is untrusted. Each further
    /// address would require a search for the oldest one.
    pub(crate) fn restore(&mut self, mut addresses: Vec<ResolvedAddress>, now: Instant) {
        addresses.truncate(MAX_ADDRESSES);
        self.begin_pause(now);
        self.permit_all(addresses, now);
    }

    /// Permits these addresses as if they had just been used.
    fn permit_all(&mut self, addresses: Vec<ResolvedAddress>, now: Instant) {
        for ResolvedAddress { address, name } in addresses {
            let name = DomainName::from_state(&name);
            self.permit(address, name, later(now, ADDRESS_LIFE), now);
        }
    }

    /// Forgets all lookups, because the next guest has made none of them. The VM stays paused.
    pub(crate) fn forget(&mut self) {
        let paused_at = self.paused_at;
        *self = Self {
            paused_at,
            ..Self::default()
        };
    }

    /// Records that the VM is paused.
    pub(crate) fn begin_pause(&mut self, now: Instant) {
        self.paused_at = Some(now);
    }

    /// Permits the addresses that were permitted at the start of a pause for at least as long as
    /// after a use. Has no effect if the VM was not paused.
    pub(crate) fn end_pause(&mut self, now: Instant) {
        if self.paused_at.is_some() {
            let addresses = self.resolved();
            self.paused_at = None;
            self.permit_all(addresses, now);
        }
    }
}

/// Returns the time after this duration.
fn later(now: Instant, duration: Duration) -> Instant {
    // The sum overflows only after billions of years.
    now.checked_add(duration).unwrap_or(now)
}
