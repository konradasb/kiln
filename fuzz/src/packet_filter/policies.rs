//! Rules for addresses and protocols, and packets that try to circumvent them.
//!
//! The expected decision depends on the packet that leaves the host. The host first writes the
//! checksum to the offset that the guest has requested.

use arbitrary::Arbitrary;
use kiln_packet_filter::Destination;

use super::{GUEST, NAME_SERVER};

/// The address of the host in the network of the guest.
pub(super) const HOST: [u8; 4] = [198, 18, 0, 6];

/// The size of the virtio-net header.
const VIRTIO_SIZE: usize = 12;

/// The offset of the IPv4 header in a frame.
const PACKET: usize = 14;

/// The offset of the TCP or UDP header in a frame.
const MESSAGE: usize = PACKET + 20;

/// The number of ICMP.
const ICMP: u8 = 1;

/// The number of TCP.
const TCP: u8 = 6;

/// The number of UDP.
const UDP: u8 = 17;

/// A rule, and whether it permits a packet.
type Rule = (&'static str, fn(&Sent) -> bool);

/// The rules. A policy is a selection of them.
const RULES: [Rule; 6] = [
    ("internet", |sent| {
        is_public(sent.receiver) || sent.is_question()
    }),
    ("dns", Sent::is_question),
    ("10.1.0.0/16", |sent| sent.receiver[..2] == [10, 1]),
    ("tcp:10.0.0.1:443", |sent| {
        (sent.receiver, sent.protocol, sent.port) == ([10, 0, 0, 1], TCP, Some(443))
    }),
    ("udp:192.168.0.0/16", |sent| {
        sent.receiver[..2] == [192, 168] && sent.protocol == UDP
    }),
    ("8.8.8.8:53-80", |sent| {
        sent.receiver == [8, 8, 8, 8] && sent.port.is_some_and(|port| (53..=80).contains(&port))
    }),
];

/// The receivers of packets, and whether each is a public address.
const RECEIVERS: [([u8; 4], bool); 9] = [
    ([10, 0, 0, 1], false),
    ([10, 1, 2, 3], false),
    ([10, 2, 0, 0], false),
    ([192, 168, 0, 9], false),
    ([169, 254, 169, 254], false),
    (NAME_SERVER, false),
    (HOST, false),
    ([8, 8, 8, 8], true),
    ([1, 1, 1, 1], true),
];

/// A packet of the guest.
#[derive(Arbitrary, Debug)]
pub(super) struct Sending<'data> {
    /// The rules, as bits.
    policy: u8,
    /// The receiver, as an index into a list.
    receiver: u8,
    /// The protocol.
    protocol: Protocol,
    /// The port.
    port: Port,
    /// The flags of a TCP segment.
    tcp_flags: u8,
    /// The flags and the offset of a fragment, unless the packet is whole.
    fragment: Option<u16>,
    /// The start and the offset of the checksum that the host must write.
    checksum: Option<(Offset, Offset)>,
    /// Bytes at the end of the frame.
    rest: &'data [u8],
    /// The length to which the frame is shortened, if it is shorter.
    end: u8,
}

/// The protocol of a packet.
#[derive(Arbitrary, Clone, Copy, Debug)]
enum Protocol {
    /// TCP.
    Tcp,
    /// UDP.
    Udp,
    /// An echo reply.
    EchoReply,
    /// Any other number.
    Other(u8),
}

/// A destination port.
#[derive(Arbitrary, Clone, Copy, Debug)]
enum Port {
    /// 53.
    NameServer,
    /// 443.
    Web,
    /// Any port.
    Other(u16),
}

/// An offset in a request for a checksum.
#[derive(Arbitrary, Clone, Copy, Debug)]
enum Offset {
    /// The offset for the protocol.
    Correct,
    /// An offset within the headers, modulo 64.
    Any(u8),
}

/// A packet as it leaves the host.
struct Sent {
    /// The receiver.
    receiver: [u8; 4],
    /// The protocol.
    protocol: u8,
    /// The port, unless the packet has none or it is unknown.
    port: Option<u16>,
    /// Whether the packet only responds to another one.
    is_answer: bool,
}

/// Returns whether an address of the list is public.
fn is_public(receiver: [u8; 4]) -> bool {
    RECEIVERS.contains(&(receiver, true))
}

impl Sent {
    /// Interprets a complete packet.
    fn of(frame: &[u8]) -> Self {
        let field = |offset: usize| u16::from_be_bytes([frame[offset], frame[offset + 1]]);
        let protocol = frame[PACKET + 9];
        // The shift removes the flags from the offset of the fragment.
        let is_first = field(PACKET + 6) << 3 == 0;
        let has_port = is_first && matches!(protocol, TCP | UDP);
        Self {
            receiver: frame[PACKET + 16..MESSAGE].try_into().unwrap(),
            protocol,
            port: has_port.then(|| field(MESSAGE + 2)),
            is_answer: is_first
                && match protocol {
                    // All segments except the first one of a connection, which has only `SYN`.
                    TCP => frame[MESSAGE + 13] & 0x12 != 0x02,
                    ICMP => frame[MESSAGE] == 0,
                    _ => false,
                },
        }
    }

    /// Returns whether the packet is a question to the name server.
    fn is_question(&self) -> bool {
        self.receiver == NAME_SERVER && self.port == Some(53)
    }
}

impl Sending<'_> {
    /// Returns the rules.
    pub(super) fn rules(&self) -> Vec<Destination> {
        let rules = self.selected();
        rules.map(|(text, _)| text.parse().unwrap()).collect()
    }

    /// Returns the selected rules.
    fn selected(&self) -> impl Iterator<Item = Rule> {
        let is_selected = |index: usize| self.policy >> index & 1 == 1;
        let rules = RULES.into_iter().enumerate();
        rules.filter_map(move |(index, rule)| is_selected(index).then_some(rule))
    }

    /// Returns the frame with its virtio-net header.
    pub(super) fn frame(&self) -> Vec<u8> {
        let (protocol, checksum_offset) = match self.protocol {
            Protocol::Tcp => (TCP, 16),
            Protocol::Udp => (UDP, 6),
            Protocol::EchoReply => (ICMP, 2),
            Protocol::Other(number) => (number, 0),
        };
        let port = match self.port {
            Port::NameServer => 53,
            Port::Web => 443,
            Port::Other(port) => port,
        };
        let mut message = [0; 20];
        if !matches!(self.protocol, Protocol::EchoReply) {
            message[2..4].copy_from_slice(&port.to_be_bytes());
        }
        message[13] = self.tcp_flags;
        let (receiver, _) = RECEIVERS[usize::from(self.receiver) % RECEIVERS.len()];

        let mut frame = vec![0; VIRTIO_SIZE];
        if let Some((start, offset)) = self.checksum {
            let number = |offset, correct: usize| match offset {
                Offset::Correct => u16::try_from(correct).unwrap(),
                Offset::Any(offset) => u16::from(offset) % 64,
            };
            frame[0] = 1;
            frame[6..8].copy_from_slice(&number(start, MESSAGE).to_le_bytes());
            frame[8..10].copy_from_slice(&number(offset, checksum_offset).to_le_bytes());
        }
        frame.extend([2; 12]);
        frame.extend([8, 0, 0x45, 0, 0, 40, 0, 0]);
        frame.extend(self.fragment.unwrap_or(0).to_be_bytes());
        frame.extend([64, protocol, 0, 0]);
        frame.extend(GUEST);
        frame.extend(receiver);
        frame.extend(message);
        frame.extend(self.rest);
        frame.truncate(frame.len().min(self.end.into()).max(1));
        frame
    }

    /// Returns whether the rules permit the frame, whose checksum can have any value.
    pub(super) fn is_permitted(&self, frame: &[u8]) -> bool {
        let Some((virtio, frame)) = frame.split_at_checked(VIRTIO_SIZE) else {
            return false;
        };
        // The filter refuses a packet without an address or a port, so zeros can replace them.
        let mut frame = frame.to_vec();
        frame.resize(frame.len().max(MESSAGE + 20), 0);
        let is_permitted = |frame: &[u8]| {
            let sent = Sent::of(frame);
            let is_answer = sent.receiver == HOST && sent.is_answer;
            is_answer || self.selected().any(|(_, permits)| permits(&sent))
        };
        if virtio[0] == 0 {
            return is_permitted(&frame);
        }
        let number =
            |index: usize| usize::from(u16::from_le_bytes([virtio[index], virtio[index + 1]]));
        let place = number(6) + number(8);
        [[0; 2], [0xff; 2], [1, 187]].into_iter().all(|checksum| {
            let mut frame = frame.clone();
            if let Some(bytes) = frame.get_mut(place..place + 2) {
                bytes.copy_from_slice(&checksum);
            }
            is_permitted(&frame)
        })
    }

    /// Returns whether the filter must permit the packet if the rules do so: a whole packet of a
    /// common protocol, and a checksum in the place for this protocol.
    pub(super) fn is_usual(&self) -> bool {
        let has_usual_checksum = match self.checksum {
            None => true,
            Some((Offset::Correct, Offset::Correct)) => {
                matches!(self.protocol, Protocol::Tcp | Protocol::Udp)
            }
            Some(_) => false,
        };
        has_usual_checksum && self.fragment.is_none() && usize::from(self.end) >= VIRTIO_SIZE + 54
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Detects a model that permits nothing, or whose rules have another order.
    #[test]
    fn each_rule_permits_a_usual_packet_only_if_it_is_selected() {
        let packets = [
            (8, Protocol::EchoReply, Port::Web),
            (5, Protocol::Udp, Port::NameServer),
            (1, Protocol::Other(47), Port::Web),
            (0, Protocol::Tcp, Port::Web),
            (3, Protocol::Udp, Port::Other(9)),
            (7, Protocol::Tcp, Port::NameServer),
        ];
        for (index, (receiver, protocol, port)) in packets.into_iter().enumerate() {
            for policy in [1 << index, 0] {
                let sending = Sending {
                    policy,
                    receiver,
                    protocol,
                    port,
                    tcp_flags: 2,
                    fragment: None,
                    checksum: None,
                    rest: &[],
                    end: 255,
                };
                assert!(sending.is_usual());
                let is_permitted = sending.is_permitted(&sending.frame());
                assert_eq!(is_permitted, policy != 0, "{sending:?}");
            }
        }
    }
}
