//! The egress filter with rules for domain names, between a guest and a name server.

mod policies;

use std::time::{Duration, Instant};

use arbitrary::{Arbitrary, Unstructured};
use kiln_packet_filter::{
    Destination, HEAD_SIZE, PacketFilter, QUESTION_SIZE, Surroundings, Verdict,
};

use policies::{HOST, Sending};

/// The names in questions and records.
const NAMES: [&[u8]; 6] = [
    b"\x01a\x01b\0",
    b"\x01B\x01c\0",
    b"\x01x\x01b\x01c\0",
    // Not permitted.
    b"\x01c\0",
    b"\x02xb\x01c\0",
    b"\x03x.b\x01c\0",
];

/// Whether the rules permit each name. The second name is not below itself.
const PERMITTED: [bool; 6] = [true, false, true, false, false, false];

/// The type of a record with a name.
const ALIAS: u8 = 5;

/// The address of the guest.
const GUEST: [u8; 4] = [198, 18, 0, 2];

/// The address of the name server.
const NAME_SERVER: [u8; 4] = [198, 18, 0, 1];

/// An action of the guest or of the name server.
#[derive(Arbitrary, Debug)]
enum Action<'data> {
    /// The guest asks for a name.
    Ask(Header, u8, &'data [u8]),
    /// The name server responds with the records of names.
    Answer(Header, u8, Vec<Record<'data>>),
    /// A message with arbitrary content, from the guest or the name server.
    Any(bool, u8, &'data [u8]),
    /// The guest takes a denial.
    TakeDenial,
    /// Minutes pass.
    Wait(u8),
    /// The filter is replaced by one with the same state, as by a restore. The VM continues after
    /// this many minutes.
    Restore(u8),
    /// The VM is paused for this many minutes.
    Pause(u8),
    /// The guest sends a packet of any protocol to an address that is not permitted.
    Other {
        /// The protocol.
        protocol: u8,
        /// The flags and the offset of the fragment.
        fragment: u16,
        /// The content of the packet.
        content: &'data [u8],
    },
    /// The guest asks for a name, and the name server responds with the address of this name.
    LookUp(u8),
    /// The guest sends a packet while other rules apply.
    Send(Sending<'data>),
    /// The guest reboots.
    Reboot,
}

/// The variable parts in the header of a message.
#[derive(Arbitrary, Debug)]
struct Header {
    /// The port of the guest, from a small range so that questions overlap.
    port: u8,
    /// The number of the message, from a small range.
    id: u8,
}

/// A record in a response.
#[derive(Arbitrary, Debug)]
struct Record<'data> {
    /// The name that has the record.
    owner: u8,
    /// The content.
    content: Content<'data>,
    /// The validity in seconds.
    seconds: u32,
}

/// The content of a record.
#[derive(Arbitrary, Debug)]
enum Content<'data> {
    /// The address of the owner: see [`address_of`].
    Address,
    /// Another name.
    Alias(u8),
    /// Arbitrary bytes, for this type of record.
    Any(u8, &'data [u8]),
}

/// Returns the public address that only this name has, by its index.
fn address_of(name: usize) -> [u8; 4] {
    [9, 9, 9, u8::try_from(name).unwrap()]
}

/// Returns the index of a name.
fn name(number: u8) -> usize {
    usize::from(number) % NAMES.len()
}

/// Returns the frame of a UDP datagram.
fn frame(addresses: [[u8; 4]; 2], ports: [u16; 2], content: &[u8]) -> Vec<u8> {
    let size = u16::try_from(content.len() + 8).unwrap_or(u16::MAX);
    let packet_size = size.saturating_add(20);
    let mut frame = vec![0; 12];
    frame.extend([2; 12]);
    frame.extend([8, 0, 0x45, 0]);
    frame.extend(packet_size.to_be_bytes());
    frame.extend([0, 0, 0x40, 0, 64, 17, 0, 0]);
    frame.extend(addresses.as_flattened());
    frame.extend(ports.map(u16::to_be_bytes).as_flattened());
    frame.extend(size.to_be_bytes());
    frame.extend([0; 2]);
    frame.extend(content);
    frame
}

impl Header {
    /// Returns the start of a message with one question for the address of a name.
    fn message(&self, flags: u8, answers: usize, name: usize) -> Vec<u8> {
        let answers = u8::try_from(answers).unwrap_or(u8::MAX);
        let mut message = vec![0, self.id % 4, flags, 0, 0, 1, 0, answers, 0, 0, 0, 0];
        message.extend(NAMES[name]);
        message.extend([0, 1, 0, 1]);
        message
    }
}

impl Record<'_> {
    /// Appends the record to a message.
    fn append_to(&self, message: &mut Vec<u8>) {
        let owner = name(self.owner);
        let address = address_of(owner);
        let (kind, content) = match self.content {
            Content::Address => (1, &address[..]),
            Content::Alias(target) => (ALIAS, NAMES[name(target)]),
            Content::Any(kind, content) => (kind, content),
        };
        message.extend(NAMES[owner]);
        message.extend([0, kind, 0, 1]);
        message.extend(self.seconds.to_be_bytes());
        message.extend(u16::try_from(content.len()).unwrap_or(0).to_be_bytes());
        message.extend(content);
    }
}

/// A filter, and what is known about its state.
struct Session {
    /// The filter.
    filter: PacketFilter,
    /// The current time.
    now: Instant,
    /// Whether each name can have only its own address, because no response had an alias or
    /// arbitrary content.
    has_only_own_addresses: bool,
}

impl Session {
    /// Returns whether the filter sends a frame of the guest.
    fn sends(&self, frame: &[u8]) -> bool {
        let rules = self.filter.rules().unwrap();
        let start = |size| &frame[..frame.len().min(size)];
        match rules.check(start(HEAD_SIZE), self.now) {
            Verdict::Permitted => true,
            Verdict::Refused => false,
            Verdict::Question => rules.permit_question(start(QUESTION_SIZE), self.now),
        }
    }

    /// Receives a frame from the name server. Only an expected response has an effect.
    fn receive(&self, frame: &[u8]) {
        let is_expected = self.filter.begin_reception().awaits_response(self.now);
        let before = (!is_expected).then(|| self.filter.resolved());
        self.filter.note_response(frame, self.now);
        assert!(before.is_none_or(|before| before == self.filter.resolved()));
    }

    /// Sends a packet while the rules for names are replaced by others.
    fn send(&self, sending: &Sending<'_>) {
        let frame = sending.frame();
        self.filter.allow_only(sending.rules());
        let is_sent = self.sends(&frame);
        self.filter.allow_only(rules());
        let is_permitted = sending.is_permitted(&frame);
        assert!(is_permitted || !is_sent, "a packet leaves: {sending:?}");
        let must_leave = is_permitted && sending.is_usual();
        assert!(is_sent || !must_leave, "a packet is refused: {sending:?}");
    }

    /// Looks up a name, which must permit its address if the rules permit the name.
    fn look_up(&mut self, name: usize) {
        let header = Header { port: 0, id: 0 };
        let question = header.message(1, 0, name);
        let question = frame([GUEST, NAME_SERVER], [0, 53], &question);
        // Several copies of a question can be in flight.
        let is_sent = self.sends(&question);
        assert_eq!(is_sent, PERMITTED[name], "the question for the name {name}");
        let mut answer = header.message(0x81, 1, name);
        let record = Record {
            owner: u8::try_from(name).unwrap(),
            content: Content::Address,
            seconds: 1,
        };
        record.append_to(&mut answer);
        let answer = frame([NAME_SERVER, GUEST], [53, 0], &answer);
        self.receive(&answer);
        let is_reachable = self.sends(&frame([GUEST, address_of(name)], [1, 443], &[]));
        assert!(is_reachable || !is_sent, "the address of the name {name}");
    }

    /// Runs an action.
    fn act(&mut self, action: Action<'_>) {
        let to_server = [GUEST, NAME_SERVER];
        let to_guest = [NAME_SERVER, GUEST];
        match action {
            Action::Ask(header, asked, rest) => {
                let content = [&header.message(1, 0, name(asked)), rest].concat();
                let ports = [u16::from(header.port % 4), 53];
                let is_sent = self.sends(&frame(to_server, ports, &content));
                assert!(!is_sent || PERMITTED[name(asked)], "a question leaves");
            }
            Action::Answer(header, asked, records) => {
                let mut content = header.message(0x81, records.len(), name(asked));
                for record in &records {
                    self.has_only_own_addresses &= matches!(record.content, Content::Address);
                    record.append_to(&mut content);
                }
                let frame = frame(to_guest, [53, u16::from(header.port % 4)], &content);
                self.receive(&frame);
            }
            Action::Any(is_question, port, content) => {
                let port = u16::from(port % 4);
                if is_question {
                    let _ = self.sends(&frame(to_server, [port, 53], content));
                } else {
                    self.has_only_own_addresses = false;
                    let frame = frame(to_guest, [53, port], content);
                    self.receive(&frame);
                }
            }
            Action::TakeDenial => {
                let denial = self.filter.take_denial();
                assert!(denial.is_none_or(|frame| frame.len() <= QUESTION_SIZE));
            }
            Action::Wait(minutes) => self.now += Duration::from_mins(minutes.into()),
            Action::LookUp(asked) => self.look_up(name(asked)),
            Action::Restore(minutes) => {
                self.filter.begin_pause(self.now);
                let resolved = self.filter.resolved();
                self.filter = filter();
                self.filter.restore(resolved.clone(), self.now);
                assert_eq!(self.filter.resolved(), resolved);
                self.end_pause(minutes);
            }
            Action::Send(sending) => self.send(&sending),
            Action::Reboot => {
                self.filter.forget_lookups();
                assert!(self.filter.resolved().is_empty() && !self.filter.has_denial());
            }
            Action::Pause(minutes) => {
                self.filter.begin_pause(self.now);
                self.end_pause(minutes);
            }
            Action::Other {
                protocol,
                fragment,
                content,
            } => {
                let mut frame = frame([GUEST, [10, 0, 0, 1]], [1, 443], content);
                frame[12 + 14 + 6..][..2].copy_from_slice(&fragment.to_be_bytes());
                frame[12 + 14 + 9] = protocol;
                assert!(!self.sends(&frame), "a packet leaves");
            }
        }
    }

    /// Continues the VM after a pause of this many minutes, during which no address expires.
    fn end_pause(&mut self, minutes: u8) {
        let resolved = self.filter.resolved();
        self.now += Duration::from_mins(minutes.into());
        self.filter.end_pause(self.now);
        self.filter.begin_pause(self.now);
        assert_eq!(self.filter.resolved(), resolved);
        self.filter.end_pause(self.now);
    }

    /// Checks what the guest can reach.
    fn check(&self) {
        let resolved = self.filter.resolved();
        assert!(resolved.len() <= 1024);
        for entry in resolved {
            assert!(entry.name == "a.b" || entry.name == "x.b.c", "{entry:?}");
        }
        let reaches = |address| self.sends(&frame([GUEST, address], [1, 443], &[]));
        assert!(!reaches([10, 0, 0, 1]));
        assert!(!reaches(NAME_SERVER));
        for (index, is_permitted) in PERMITTED.into_iter().enumerate() {
            let is_reachable = reaches(address_of(index));
            assert!(!is_reachable || is_permitted || !self.has_only_own_addresses);
        }
    }
}

/// Returns the rules that permit two of the names.
fn rules() -> Vec<Destination> {
    ["a.b:443", "*.b.c"]
        .map(|rule| rule.parse().unwrap())
        .into()
}

/// Returns a filter with these rules.
fn filter() -> PacketFilter {
    let surroundings = Surroundings {
        host: HOST.into(),
        name_server: NAME_SERVER.into(),
    };
    PacketFilter::new(surroundings, rules())
}

/// Runs arbitrary actions of a guest and of its name server on the egress filter.
pub fn packet_filter(data: &[u8]) {
    let mut session = Session {
        filter: filter(),
        now: Instant::now(),
        has_only_own_addresses: true,
    };
    let mut input = Unstructured::new(data);
    while !input.is_empty()
        && let Ok(action) = Action::arbitrary(&mut input)
    {
        session.act(action);
    }
    session.check();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Detects packets that the filter always refuses.
    #[test]
    fn arbitrary_packets_follow_the_model() {
        let session = Session {
            filter: filter(),
            now: Instant::now(),
            has_only_own_addresses: true,
        };
        // Each byte sequence determines other rules and another packet.
        for seed in 0..20_000_u32 {
            let bytes: Vec<u8> = (0..8_u32)
                .flat_map(|index| (seed + index).wrapping_mul(0x9e37_79b9).to_le_bytes())
                .collect();
            let sending = Sending::arbitrary(&mut Unstructured::new(&bytes)).unwrap();
            session.send(&sending);
        }
    }
}
