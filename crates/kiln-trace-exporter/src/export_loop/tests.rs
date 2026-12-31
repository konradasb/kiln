//! Tests of the batches.

use std::collections::VecDeque;
use std::{env, fs, process};

use super::*;
use crate::delivery::LineFile;

/// A span, in the encoding of the VM process.
const SPAN: &str = r#"{"traceId":"4bf92f3577b34da6a3ce929d0e0e4736","spanId":"00f067aa0ba902b7","name":"vm.pause","kind":1,"startTimeUnixNano":"1","endTimeUnixNano":"2"}"#;

/// A source with these packets.
#[derive(Default)]
struct Packets {
    /// The packets.
    packets: VecDeque<String>,
    /// The number of waits for the end.
    waits: usize,
}

impl SpanSource for Packets {
    fn receive(&mut self, packet: &mut [u8], _: Option<Duration>) -> Received {
        let Some(next) = self.packets.pop_front() else {
            return Received::End;
        };
        // The kernel truncates a packet that is too long.
        let count = next.len().min(packet.len());
        packet[..count].copy_from_slice(&next.as_bytes()[..count]);
        Received::Packet(count)
    }

    fn wait_for_end(&mut self, timeout: Duration) -> bool {
        assert!(timeout <= BATCH_TIME);
        self.waits += 1;
        true
    }
}

#[test]
fn a_batch_has_a_maximum_size() {
    let mut source = Packets {
        packets: vec![SPAN.to_owned(); MAX_BATCH_SIZE + 3].into(),
        waits: 0,
    };
    let (spans, continuation) = next_batch(&mut source);
    assert_eq!(
        (spans.len(), continuation),
        (MAX_BATCH_SIZE, Continuation::More)
    );
    // The next batch follows only after the time of this one.
    assert_eq!(source.waits, 1);
    let (spans, continuation) = next_batch(&mut source);
    assert_eq!((spans.len(), continuation), (3, Continuation::End));
}

#[test]
fn each_line_of_a_file_is_an_export_request() {
    let path = env::temp_dir().join(format!("kiln-spans-{}", process::id()));
    let file = fs::File::create(&path).unwrap();
    // A compromised VM process can send anything.
    let long = format!("{{\"traceId\":\"{}\"}}", "a".repeat(MAX_RECORD_SIZE));
    let foreign = SPAN.replace('}', ",\"resource\":{}}");
    let mut packets = vec![SPAN.to_owned(), long, foreign, "]}\n{".to_owned()];
    packets.push(SPAN.replace("vm.pause", "a\\nb"));
    let mut source = Packets {
        packets: packets.into(),
        waits: 0,
    };
    let resource = [("service.name".to_owned(), "kiln".to_owned())];
    export_all(
        &mut source,
        &mut Destination::File(LineFile::new(file)),
        &resource,
        "a file",
    );
    let written = fs::read_to_string(&path).unwrap();
    fs::remove_file(&path).unwrap();

    assert_eq!(written.matches('\n').count(), 1, "{written}");
    let request: serde_json::Value = serde_json::from_str(&written).unwrap();
    let resource_spans = &request["resourceSpans"][0];
    let service = &resource_spans["resource"]["attributes"][0];
    assert_eq!(service["key"], "service.name");
    assert_eq!(service["value"]["stringValue"], "kiln");
    let spans = resource_spans["scopeSpans"][0]["spans"].as_array().unwrap();
    let names: Vec<_> = spans.iter().map(|span| &span["name"]).collect();
    assert_eq!(names, ["vm.pause", "a\nb"]);
    assert_eq!(spans[0]["startTimeUnixNano"], "1");
}
