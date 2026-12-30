//! Tests of downloads through a proxy.

use std::io::{BufRead, BufReader, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::mpsc::{Receiver, channel};
use std::thread;

use super::*;
use crate::proxy::ProxySetup;

/// The name in the certificate of the registry.
const HOST: &str = "kiln.test";

/// Copies bytes until the end of one direction.
fn forward(mut from: TcpStream, mut to: TcpStream) {
    let _ = io::copy(&mut from, &mut to);
    let _ = to.shutdown(Shutdown::Write);
}

/// Starts a proxy that connects to this server, whatever the client requests. Returns its address,
/// and the first line of each request.
fn start_proxy(server: String) -> (String, Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let (sender, requests) = channel();
    thread::spawn(move || {
        for client in listener.incoming() {
            let mut client = client.unwrap();
            // The client waits for the response, so the buffer contains nothing else.
            let mut lines = BufReader::new(client.try_clone().unwrap()).lines();
            sender.send(lines.next().unwrap().unwrap()).unwrap();
            while !lines.next().unwrap().unwrap().is_empty() {}
            let server = TcpStream::connect(&server).unwrap();
            client.write_all(b"HTTP/1.1 200 OK\r\n\r\n").unwrap();
            let (other_client, other_server) =
                (client.try_clone().unwrap(), server.try_clone().unwrap());
            thread::spawn(move || forward(other_client, other_server));
            thread::spawn(move || forward(server, client));
        }
    });
    (address, requests)
}

#[test]
fn an_image_is_downloaded_through_a_proxy() {
    let image = image();
    let authority = TestAuthority::default();
    let registry =
        TestRegistry::start_with(Some(authority.public_server_config()), move |request| {
            serve_image(&image, request)
        });
    let (proxy, requests) = start_proxy(registry.host());
    let directory = TestDirectory::new("registry");
    // No DNS server knows the name. Only the proxy has to.
    let reference: ImageReference = format!("{HOST}:5000/app:1").parse().unwrap();
    let mut client = client(&reference, Secret::None);
    client.setup.tls = TlsSetup::new(Some(&authority.write_bundle(&directory)), &[]);
    client.setup.proxies =
        ProxySetup::new(&|name| (name == "HTTPS_PROXY").then(|| (&proxy).into()));
    download(&client, &reference).unwrap();
    let expected = format!("CONNECT {HOST}:5000 HTTP/1.1");
    assert!(requests.try_iter().all(|request| request == expected));
    assert!(!registry.requests().is_empty());

    client.setup.proxies =
        ProxySetup::new(&|name| (name == "HTTPS_PROXY").then(|| "127.0.0.1:1".into()));
    let error = download(&client, &reference).unwrap_err().to_string();
    assert!(error.contains("proxy 127.0.0.1:1"), "{error}");
}
