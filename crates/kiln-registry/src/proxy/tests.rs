//! Tests of the settings for proxies, and of the request for a tunnel.

use std::io::Cursor;

use super::*;

/// Returns the setup for these environment variables.
fn setup(variables: &[(&str, &str)]) -> ProxySetup {
    ProxySetup::new(&|name| {
        let found = variables.iter().find(|(key, _)| *key == name);
        found.map(|(_, value)| OsString::from(value))
    })
}

/// Returns the server in a URL.
fn server(url: &str) -> Origin {
    Url::parse(url).unwrap().origin
}

/// A connection with a prepared response, which records the request.
struct TestConnection {
    /// The response.
    response: Cursor<Vec<u8>>,
    /// The request.
    request: Vec<u8>,
}

impl Read for TestConnection {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        self.response.read(bytes)
    }
}

impl Write for TestConnection {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.request.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Requests a tunnel from a proxy with this response. Returns the request and the unread bytes.
fn tunnel(proxy: &str, url: &str, response: &str) -> io::Result<(String, String)> {
    let mut connection = TestConnection {
        response: Cursor::new(response.into()),
        request: Vec::new(),
    };
    let proxy = Proxy::parse(proxy).unwrap();
    proxy.open_tunnel(&mut connection, &server(url))?;
    let mut rest = String::new();
    connection.response.read_to_string(&mut rest)?;
    Ok((String::from_utf8(connection.request).unwrap(), rest))
}

#[test]
fn the_environment_selects_a_proxy() {
    let host = |variables: &[(&str, &str)]| {
        let setup = setup(variables);
        let proxy = setup.proxy_for(&server("https://a.example/")).unwrap();
        proxy.map(|proxy| proxy.origin.to_string())
    };
    assert_eq!(host(&[]), None);
    assert_eq!(host(&[("HTTPS_PROXY", "")]), None);
    assert_eq!(host(&[("HTTP_PROXY", "http://b:1")]), None);
    for url in [
        "http://b:3128",
        "b:3128",
        "HTTP://b:3128/",
        "http://u:p@b:3128",
    ] {
        assert_eq!(host(&[("HTTPS_PROXY", url)]).unwrap(), "b:3128", "{url}");
    }
    let both = [("ALL_PROXY", "http://c:1"), ("https_proxy", "http://b:1")];
    assert_eq!(host(&both).unwrap(), "b:1");
}

#[test]
fn an_unusable_proxy_is_an_error_only_if_it_is_needed() {
    for url in ["socks5://b:1", "https://b", "http://b:x", "http://"] {
        let setup = setup(&[("HTTPS_PROXY", url), ("NO_PROXY", "c")]);
        assert!(setup.proxy_for(&server("https://a/")).is_err(), "{url}");
        assert!(setup.proxy_for(&server("https://c/")).unwrap().is_none());
    }
    let setup = setup(&[("HTTPS_PROXY", "socks5://user:secret@b")]);
    let error = setup.proxy_for(&server("https://a/")).unwrap_err();
    assert!(!error.contains("secret"), "{error}");
}

#[test]
fn some_servers_are_reached_directly() {
    let is_direct = |exceptions: &str, url: &str| {
        let setup = setup(&[("HTTPS_PROXY", "http://b:1"), ("NO_PROXY", exceptions)]);
        setup.proxy_for(&server(url)).unwrap().is_none()
    };
    let direct = [
        ("", "http://a.example/"),
        ("", "https://localhost:5000/"),
        ("", "https://127.0.0.1/"),
        ("*", "https://a.example/"),
        ("c, a.example", "https://a.example/"),
        ("A.example", "https://b.a.example/"),
        (".a.example", "https://b.a.example/"),
        ("*.a.example", "https://b.a.example/"),
        ("a.example:5000", "https://a.example:5000/"),
        ("10.0.0.0/8", "https://10.1.2.3:5000/"),
        ("10.1.2.3", "https://10.1.2.3/"),
        ("fd00::/8", "https://[fd12::1]/"),
        ("0.0.0.0/0", "https://10.1.2.3/"),
        ("10.1.2.3:5000", "https://10.1.2.3:5000/"),
        ("fd12::1", "https://[fd12:0::1]/"),
        ("[fd12::1]", "https://[fd12::1]:5000/"),
        ("[fd12::1]:5000", "https://[fd12::1]:5000/"),
    ];
    for (exceptions, url) in direct {
        assert!(is_direct(exceptions, url), "{exceptions}: {url}");
    }
    let through_the_proxy = [
        ("", "https://a.example/"),
        (",", "https://a.example/"),
        ("a.example", "https://ba.example/"),
        ("a.example:5000", "https://a.example/"),
        ("a.example:x", "https://a.example/"),
        ("10.0.0.0/8", "https://11.1.2.3/"),
        ("10.1.2.3", "https://10.1.2.4/"),
        ("0.0.0.0/0", "https://[fd12::1]/"),
        ("10.1.2.3:5000", "https://10.1.2.3/"),
        ("[fd12::1]:5000", "https://[fd12::1]/"),
        ("[fd12::1]:5000", "https://[fd12::2]:5000/"),
    ];
    for (exceptions, url) in through_the_proxy {
        assert!(!is_direct(exceptions, url), "{exceptions}: {url}");
    }
}

#[test]
fn a_tunnel_has_a_request_and_a_response() {
    let accepted = "HTTP/1.1 200 Connection established\r\nA: b\r\n\r\nrest";
    let (request, rest) = tunnel("http://b", "https://a.example/v2/", accepted).unwrap();
    assert_eq!(
        request,
        "CONNECT a.example:443 HTTP/1.1\r\nHost: a.example:443\r\n\r\n"
    );
    assert_eq!(rest, "rest");
    let (request, _) = tunnel(
        "http://Aladdin:open%20sesame@b",
        "https://[fd00::1]:5000/",
        "HTTP/1.0 200\r\n\r\n",
    )
    .unwrap();
    assert_eq!(
        request,
        "CONNECT [fd00::1]:5000 HTTP/1.1\r\nHost: [fd00::1]:5000\r\n\
         Proxy-Authorization: Basic QWxhZGRpbjpvcGVuIHNlc2FtZQ==\r\n\r\n"
    );
}

#[test]
fn a_refused_tunnel_has_a_reason() {
    let reason = |response: &str| {
        let result = tunnel("b", "https://a/", response);
        result.unwrap_err().to_string()
    };
    assert!(reason("HTTP/1.1 407 A\r\n\r\n").contains("password"));
    assert!(reason("HTTP/1.1 403 Forbidden\r\n\r\n").contains("403"));
    for invalid in ["HTTP/1.1 x\r\n\r\n", "SSH-2.0\r\n\r\n", &"a".repeat(20_000)] {
        assert!(reason(invalid).contains("invalid"), "{invalid}");
    }
    let result = tunnel("b", "https://a/", "HTTP/1.1 200");
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
}

#[test]
fn characters_of_a_password_are_decoded() {
    for (text, expected) in [
        ("a%3Ab", "a:b"),
        ("%", "%"),
        ("%4", "%4"),
        ("%zz%41", "%zzA"),
    ] {
        assert_eq!(decoded(text), expected);
    }
}
