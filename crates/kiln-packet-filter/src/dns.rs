//! Parser for DNS messages (RFC 1035).
//!
//! A question comes from the guest, and is hostile. A response comes from the name server, but its
//! content is chosen by whoever owns the domain. The parser therefore has a limit for every loop.

use std::net::Ipv4Addr;
use std::time::Duration;

use crate::domain_name::DomainName;

/// The size of the header.
const HEADER: usize = 12;

/// The flag of a response.
const IS_RESPONSE: u16 = 0x8000;

/// The bits of the operation, which is 0 for a normal question.
const OPERATION: u16 = 0x7800;

/// The flag with which a client requests recursion.
const RECURSION_DESIRED: u16 = 0x0100;

/// The flag of a server that supports recursion.
const RECURSION_AVAILABLE: u16 = 0x0080;

/// The bits of the response code, which is 0 for success.
const RESPONSE_CODE: u16 = 0x000f;

/// The response code `NXDOMAIN`: the name does not exist.
const NO_SUCH_NAME: u16 = 3;

/// The record type of an IPv4 address.
const ADDRESS: u16 = 1;

/// The record type of an alias, whose content is another name.
const ALIAS: u16 = 5;

/// The class of all common records.
const INTERNET_CLASS: u16 = 1;

/// The maximum number of labels in a name. A name has at most 255 bytes, and each label at least 2.
const MAX_LABELS: usize = 127;

/// The maximum number of consecutive aliases. Common resolvers follow fewer.
const MAX_ALIASES: usize = 16;

/// The maximum number of addresses that are read from one response. More do not fit into a message
/// of 4 KiB.
const MAX_ADDRESSES: usize = 256;

/// A question to a name server.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Question {
    /// The number of the message, which the response repeats.
    pub(crate) id: u16,
    /// The name.
    pub(crate) name: DomainName,
    /// The record type.
    kind: u16,
}

/// The first fields of a message.
struct Header {
    /// The number of the message.
    id: u16,
    /// The flags.
    flags: u16,
    /// The number of questions.
    questions: u16,
    /// The number of records in the answer.
    answers: u16,
    /// The number of records about name servers.
    authorities: u16,
}

/// A position in a message.
#[derive(Clone, Copy)]
struct Reader<'message> {
    /// The whole message, to which compressed names refer.
    message: &'message [u8],
    /// The offset of the next byte.
    position: usize,
}

impl Question {
    /// Parses a message with a single question. Returns `None` for all other messages.
    pub(crate) fn parse(message: &[u8]) -> Option<Self> {
        let mut reader = Reader::new(message);
        let header = reader.header()?;
        let is_plain = header.flags & (IS_RESPONSE | OPERATION) == 0
            && (header.questions, header.answers, header.authorities) == (1, 0, 0);
        if !is_plain {
            return None;
        }
        reader.question(header.id)
    }

    /// Returns the addresses in the response to this question, each with the time for which it is
    /// valid. Returns `None` if the message is not the response.
    ///
    /// The name can be an alias. The records of an alias follow it in every common name server,
    /// and resolvers depend on this order.
    pub(crate) fn addresses(&self, message: &[u8]) -> Option<Vec<(Ipv4Addr, Duration)>> {
        let mut reader = Reader::new(message);
        let header = reader.header()?;
        let is_response = header.flags & (IS_RESPONSE | OPERATION) == IS_RESPONSE;
        if !is_response || header.questions != 1 || reader.question(header.id)? != *self {
            return None;
        }
        let mut addresses = Vec::new();
        if header.flags & RESPONSE_CODE != 0 {
            return Some(addresses);
        }
        let mut names = vec![self.name.clone()];
        for _ in 0..header.answers {
            // A truncated message ends within a record. The complete ones are valid.
            let Some(record) = reader.record() else {
                break;
            };
            if record.class != INTERNET_CLASS || !names.contains(&record.owner) {
                continue;
            }
            match (record.kind, record.content.rest()) {
                (ADDRESS, &[a, b, c, d]) if addresses.len() < MAX_ADDRESSES => {
                    addresses.push((Ipv4Addr::new(a, b, c, d), record.validity));
                }
                (ALIAS, _) if names.len() <= MAX_ALIASES => {
                    names.extend(record.content.clone().name());
                }
                _ => {}
            }
        }
        Some(addresses)
    }

    /// Returns the response that the name of this question does not exist. `message` is the
    /// question.
    ///
    /// Resolvers do not remember this response, because it does not contain an SOA record
    /// (RFC 2308). The rules can therefore change at any time.
    pub(crate) fn denial(message: &[u8]) -> Option<Vec<u8>> {
        let mut reader = Reader::new(message);
        let header = reader.header()?;
        reader.question(header.id)?;
        let flags =
            IS_RESPONSE | header.flags & RECURSION_DESIRED | RECURSION_AVAILABLE | NO_SUCH_NAME;
        let start = [header.id, flags, 1, 0, 0, 0].map(u16::to_be_bytes);
        let question = message.get(HEADER..reader.position)?;
        Some([start.as_flattened(), question].concat())
    }
}

/// A record in a response.
struct Record<'message> {
    /// The name that has the record.
    owner: DomainName,
    /// The type.
    kind: u16,
    /// The class.
    class: u16,
    /// The time for which the record is valid.
    validity: Duration,
    /// The content. The message ends after it.
    content: Reader<'message>,
}

impl<'message> Reader<'message> {
    /// Returns the start of a message.
    fn new(message: &'message [u8]) -> Self {
        Self {
            message,
            position: 0,
        }
    }

    /// Returns the bytes after the position.
    fn rest(&self) -> &'message [u8] {
        self.message.get(self.position..).unwrap_or_default()
    }

    /// Reads a fixed number of bytes.
    fn bytes<const COUNT: usize>(&mut self) -> Option<[u8; COUNT]> {
        let bytes = *self.rest().first_chunk()?;
        self.position = self.position.checked_add(COUNT)?;
        Some(bytes)
    }

    /// Reads a number.
    fn number(&mut self) -> Option<u16> {
        self.bytes().map(u16::from_be_bytes)
    }

    /// Reads the header.
    fn header(&mut self) -> Option<Header> {
        let header = Header {
            id: self.number()?,
            flags: self.number()?,
            questions: self.number()?,
            answers: self.number()?,
            authorities: self.number()?,
        };
        // The number of additional records.
        self.number()?;
        Some(header)
    }

    /// Reads a question of the common class.
    fn question(&mut self, id: u16) -> Option<Question> {
        let (name, kind) = (self.name()?, self.number()?);
        let question = Question { id, name, kind };
        (self.number()? == INTERNET_CLASS).then_some(question)
    }

    /// Reads a record.
    fn record(&mut self) -> Option<Record<'message>> {
        let owner = self.name()?;
        let (kind, class) = (self.number()?, self.number()?);
        let seconds = i32::from_be_bytes(self.bytes()?);
        let size = self.number()?;
        let content = *self;
        self.position = self.position.checked_add(size.into())?;
        Some(Record {
            owner,
            kind,
            class,
            // A negative time means 0 (RFC 2181).
            validity: Duration::from_secs(seconds.try_into().unwrap_or(0)),
            content: Reader {
                message: content.message.get(..self.position)?,
                ..content
            },
        })
    }

    /// Reads a name. It can end with a pointer to an earlier name.
    fn name(&mut self) -> Option<DomainName> {
        /// The bits that distinguish a pointer from the length of a label.
        const POINTER: u8 = 0xc0;
        let mut labels = Vec::new();
        let mut reader = *self;
        // The position after the first pointer, where the message continues.
        let mut end = None;
        // Each pointer refers to an earlier position than the last one, so there is no cycle.
        let mut limit = self.position;
        loop {
            let [length] = reader.bytes()?;
            if length & POINTER == POINTER {
                let [low] = reader.bytes()?;
                end = end.or(Some(reader.position));
                let target = usize::from(u16::from_be_bytes([length & !POINTER, low]));
                if !(HEADER..limit).contains(&target) {
                    return None;
                }
                limit = target;
                reader.position = target;
                continue;
            }
            if length & POINTER != 0 {
                return None;
            }
            if length == 0 {
                break;
            }
            if labels.len() == MAX_LABELS {
                return None;
            }
            let label = reader.rest().get(..length.into())?;
            labels.push(label);
            reader.position = reader.position.checked_add(length.into())?;
        }
        self.position = end.unwrap_or(reader.position);
        Some(DomainName::from_labels(&labels))
    }
}

#[cfg(test)]
pub(crate) mod tests;
