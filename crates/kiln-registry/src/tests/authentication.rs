//! Tests of the authentication.

use super::*;

/// The authorization with the token that the token server returns.
const TOKEN: &str = "Bearer secret-token";

/// Returns the image if the request has the right token, and otherwise the address of a token
/// server.
fn with_token(image: &MemoryImage, realm: &str, request: &TestRequest) -> TestResponse {
    if request.header("authorization") == Some(TOKEN) {
        return serve_image(image, request);
    }
    let challenge = format!(r#"Bearer realm="{realm}",service="test service",scope="ignored""#);
    let error = r#"{"errors":[{"message":"authentication required"}]}"#;
    TestResponse::new(401, error).with("WWW-Authenticate", &challenge)
}

/// Starts a token server.
fn token_server() -> TestRegistry {
    TestRegistry::start(|_| TestResponse::new(200, r#"{"token":"secret-token"}"#))
}

/// Starts a registry that requires a token from a server.
fn registry(tokens: &TestRegistry) -> TestRegistry {
    let image = image();
    let realm = format!("http://{}/token?a=b", tokens.host());
    TestRegistry::start(move |request| with_token(&image, &realm, request))
}

/// Returns a user with a password.
fn user() -> Secret {
    Secret::Password {
        name: "me".to_owned(),
        password: "pass".to_owned(),
    }
}

#[test]
fn a_token_is_requested_once() {
    let tokens = token_server();
    let registry = registry(&tokens);
    let reference = reference(&registry);
    download(&client(&reference, Secret::None), &reference).unwrap();
    let requests = tokens.requests();
    assert_eq!(requests.len(), 1, "{requests:?}");
    let expected = "/token?a=b&scope=repository%3Aapp%3Apull&service=test%20service";
    assert_eq!(requests[0].target, expected);
    assert_eq!(requests[0].method, "GET");
    assert_eq!(requests[0].header("authorization"), None);
    // Only the first request had no token.
    let without_token = registry
        .requests()
        .into_iter()
        .filter(|request| request.header("authorization").is_none());
    assert_eq!(without_token.count(), 1);
}

#[test]
fn only_the_token_server_receives_the_password() {
    let tokens = token_server();
    let registry = registry(&tokens);
    let reference = reference(&registry);
    download(&client(&reference, user()), &reference).unwrap();
    let password = Some("Basic bWU6cGFzcw==");
    assert_eq!(tokens.requests()[0].header("authorization"), password);
    for request in registry.requests() {
        assert_ne!(request.header("authorization"), password);
    }
}

#[test]
fn an_interrupted_response_of_the_token_server_is_retried() {
    let count = AtomicUsize::new(0);
    let tokens = TestRegistry::start(move |_| TestResponse {
        sent: (count.fetch_add(1, Ordering::Relaxed) == 0).then_some(10),
        ..TestResponse::new(200, r#"{"token":"secret-token"}"#)
    });
    let registry = registry(&tokens);
    let reference = reference(&registry);
    download(&client(&reference, Secret::None), &reference).unwrap();
    assert_eq!(tokens.requests().len(), 2);
}

#[test]
fn an_identity_token_is_exchanged() {
    let tokens =
        TestRegistry::start(|_| TestResponse::new(200, r#"{"access_token":"secret-token"}"#));
    let registry = registry(&tokens);
    let reference = reference(&registry);
    let secret = Secret::IdentityToken("a&b".to_owned());
    download(&client(&reference, secret), &reference).unwrap();
    let request = &tokens.requests()[0];
    assert_eq!(
        (request.method.as_str(), request.target.as_str()),
        ("POST", "/token?a=b")
    );
    for parameter in [
        "grant_type=refresh_token",
        "refresh_token=a%26b",
        "scope=repository%3Aapp%3Apull",
    ] {
        assert!(request.body.contains(parameter), "{}", request.body);
    }
}

#[test]
fn a_registry_can_require_the_password_itself() {
    let image = image();
    let registry = TestRegistry::start(move |request| match request.header("authorization") {
        Some("Basic bWU6cGFzcw==") => serve_image(&image, request),
        _ => TestResponse::new(401, "").with("WWW-Authenticate", r#"Basic realm="a""#),
    });
    let reference = reference(&registry);
    download(&client(&reference, user()), &reference).unwrap();
    let error = find(&registry).unwrap_err();
    assert!(
        matches!(error, RegistryError::AccessDenied { .. }),
        "{error:?}"
    );
}

#[test]
fn a_registry_token_needs_no_token_server() {
    let tokens = token_server();
    let registry = registry(&tokens);
    let reference = reference(&registry);
    let secret = Secret::RegistryToken("secret-token".to_owned());
    download(&client(&reference, secret), &reference).unwrap();
    assert!(tokens.requests().is_empty());
}

#[test]
fn an_expired_token_is_replaced() {
    let count = Arc::new(AtomicUsize::new(0));
    let issued = Arc::clone(&count);
    let tokens = TestRegistry::start(move |_| {
        let number = issued.fetch_add(1, Ordering::Relaxed) + 1;
        TestResponse::new(200, format!(r#"{{"token":"{number}"}}"#))
    });
    let image = image();
    let realm = format!("http://{}/", tokens.host());
    let used = Mutex::new(0);
    let registry = TestRegistry::start(move |request| {
        let newest = format!("Bearer {}", count.load(Ordering::Relaxed));
        let mut used = used.lock().unwrap();
        // The first token is valid for two requests.
        let is_valid = request.header("authorization") == Some(newest.as_str());
        *used += usize::from(is_valid);
        if is_valid && (newest != "Bearer 1" || *used <= 2) {
            return serve_image(&image, request);
        }
        TestResponse::new(401, "").with("WWW-Authenticate", &format!("Bearer realm={realm}"))
    });
    let reference = reference(&registry);
    download(&client(&reference, Secret::None), &reference).unwrap();
    assert_eq!(tokens.requests().len(), 2);
}

#[test]
fn a_denied_access_is_explained() {
    let tokens = TestRegistry::start(|_| TestResponse::new(401, r#"{"details":"wrong password"}"#));
    let denying = registry(&tokens);
    let name = reference(&denying);
    let error = client(&name, user()).find_image(&name, Architecture::HOST);
    let expected = RegistryError::AccessDenied {
        registry: denying.host(),
        name: name.to_string(),
        reason: "wrong password".to_owned(),
    };
    assert_eq!(error.unwrap_err(), expected);

    // The token does not help, so the registry refuses it again.
    let tokens = TestRegistry::start(|_| TestResponse::new(200, r#"{"token":"other"}"#));
    let denying = registry(&tokens);
    let error = find(&denying).unwrap_err();
    assert!(
        error.to_string().ends_with(": authentication required"),
        "{error}"
    );
    assert_eq!(tokens.requests().len(), 1);

    // The user learns why there were no credentials.
    let name = reference(&denying);
    let credentials = Credentials {
        secret: Secret::None,
        problem: Some("the helper is missing".to_owned()),
    };
    let client = Registry::of(&name, Transport::Automatic, credentials).unwrap();
    let error = client.find_image(&name, Architecture::HOST).unwrap_err();
    assert!(
        error.to_string().contains("the helper is missing"),
        "{error}"
    );
}

#[test]
fn a_rate_limit_is_reported_at_once() {
    let registry = TestRegistry::start(|_| {
        let error =
            r#"{"errors":[{"code":"TOOMANYREQUESTS","message":"You have reached your limit"}]}"#;
        TestResponse::new(429, error)
    });
    let expected = RegistryError::RateLimit {
        registry: registry.host(),
        reason: "You have reached your limit".to_owned(),
    };
    assert_eq!(find(&registry).unwrap_err(), expected);
    assert_eq!(registry.requests().len(), 1);
}

#[test]
fn a_token_server_must_be_as_safe_as_the_registry() {
    let image = image();
    let realm = "http://tokens.example/";
    let registry = TestRegistry::start(move |request| with_token(&image, realm, request));
    let error = find(&registry).unwrap_err();
    assert!(error.to_string().contains("token server"), "{error}");
}
