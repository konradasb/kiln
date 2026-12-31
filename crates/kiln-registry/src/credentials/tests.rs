//! Tests of the credentials.

use super::*;

/// Returns a user with a password.
fn user(name: &str, password: &str) -> Secret {
    Secret::Password {
        name: name.to_owned(),
        password: password.to_owned(),
    }
}

/// Finds the credentials in a configuration without helpers.
fn find(configuration: &str, registry: &str) -> Result<Credentials, String> {
    let helper = |helper: &str, _: &str| panic!("{helper}");
    Credentials::in_configuration(configuration.as_bytes(), registry, &helper)
}

/// Finds the secret in a valid configuration.
fn secret(configuration: &str, registry: &str) -> Secret {
    let found = find(configuration, registry).unwrap();
    assert_eq!(found.problem, None);
    found.secret
}

#[test]
fn a_registry_has_an_entry() {
    let configuration = r#"{"auths": {
        "https://index.docker.io/v1/": {"auth": "aHViOmE6Yg=="},
        "ghcr.io": {"auth": "Z2hjcjpj"},
        "https://quay.io/v2/": {"username": "quay", "password": "d"},
        "a.example:5000": {"identitytoken": "e"},
        "b.example": {"registrytoken": "f"},
        "c.example": {},
        "d.example": {"auth": "Og=="}
    }, "HttpHeaders": {"a": "b"}}"#;
    let find = |registry| secret(configuration, registry);
    // The password can contain a colon.
    assert_eq!(find("docker.io"), user("hub", "a:b"));
    assert_eq!(find("ghcr.io"), user("ghcr", "c"));
    assert_eq!(find("quay.io"), user("quay", "d"));
    assert_eq!(find("a.example:5000"), Secret::IdentityToken("e".into()));
    assert_eq!(find("b.example"), Secret::RegistryToken("f".into()));
    // The last one has an empty name and an empty password.
    for unknown in [
        "c.example",
        "a.example",
        "io",
        "ghcr.io.example",
        "d.example",
    ] {
        assert_eq!(find(unknown), Secret::None, "{unknown}");
    }
}

#[test]
fn an_entry_of_podman_can_be_for_some_images() {
    let configuration = r#"{"auths": {
        "quay.io": {"auth": "YTox"},
        "quay.io/team": {"auth": "Yjoy"},
        "quay.io/team/app": {"auth": "Yzoz"},
        "ghcr.io/team": {"auth": "ZDo0"},
        "index.docker.io/v1/": {"auth": "ZTo1"}
    }}"#;
    let find = |image| secret(configuration, image);
    assert_eq!(find("quay.io/other/app"), user("a", "1"));
    assert_eq!(find("quay.io/teams/app"), user("a", "1"));
    assert_eq!(find("quay.io/team/tool"), user("b", "2"));
    assert_eq!(find("quay.io/team/app"), user("c", "3"));
    assert_eq!(find("quay.io/team/app/part"), user("c", "3"));
    assert_eq!(find("ghcr.io/team/app"), user("d", "4"));
    assert_eq!(find("ghcr.io/other/app"), Secret::None);
    assert_eq!(find("docker.io/library/alpine"), user("e", "5"));
}

#[test]
fn an_invalid_configuration_is_a_problem() {
    for configuration in ["", "1", r#"{"auths": 1}"#] {
        assert!(find(configuration, "a").is_err(), "{configuration}");
    }
    for auth in ["*", "YQ==", "//8="] {
        let configuration = format!(r#"{{"auths": {{"a": {{"auth": "{auth}"}}}}}}"#);
        assert!(find(&configuration, "a").is_err(), "{auth}");
        // It does not concern other registries.
        assert_eq!(secret(&configuration, "b"), Secret::None);
    }
}

#[test]
fn a_helper_comes_before_an_entry() {
    let configuration = br#"{"auths": {"a.example": {"auth": "YTpi"}, "docker.io": {}},
        "credHelpers": {"b.example": "b"}, "credsStore": "store"}"#;
    let find = |registry: &str, answer: Result<Secret, String>| {
        let helper = |helper: &str, registry: &str| {
            let expected = match registry {
                "a.example" | DOCKER_HUB_KEY => "store",
                _ => "b",
            };
            assert_eq!(helper, expected);
            answer.clone()
        };
        Credentials::in_configuration(configuration, registry, &helper).unwrap()
    };
    let known = user("c", "d");
    for registry in ["a.example", "b.example", "docker.io"] {
        assert_eq!(find(registry, Ok(known.clone())).secret, known);
    }
    assert_eq!(find("a.example", Ok(Secret::None)).secret, user("a", "b"));
    // A helper that does not work must not prevent the use of public images.
    let failed = find("b.example", Err("broken".into()));
    assert_eq!(failed.secret, Secret::None);
    assert_eq!(failed.problem.as_deref(), Some("broken"));
    assert_eq!(find("a.example", Err("broken".into())).problem, None);
}

#[test]
fn the_name_of_a_helper_is_not_a_path() {
    let error = helper::secret_from("a/../../../bin/echo", "a.example").unwrap_err();
    assert!(
        error.ends_with("is not the name of a credential helper"),
        "{error}"
    );
}

#[test]
fn a_secret_is_not_in_a_log() {
    let text = format!("{:?}", user("name", "password"));
    assert_eq!(text, "Password");
}

#[test]
fn the_seed_of_the_fuzz_target_has_a_secret() {
    let seed = include_str!("../../../../fuzz/seeds/registry/credentials");
    let (_, configuration) = seed.split_once("\r\n\r\n").unwrap();
    assert!(parse(configuration.as_bytes()));
}
