//! Tests of `kiln image pull` with a registry in the test process.

use std::env;
use std::os::unix::fs::{FileExt, PermissionsExt};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::channel;

use kiln_lab_files::{end_of, run_program};
use kiln_oci_image::verification::MemoryImage;
use kiln_registry::verification::{TestRegistry, TestRequest, TestResponse, serve_image};

use super::*;

/// Returns an image with one file in each of two layers.
fn image(content: &str) -> MemoryImage {
    let layer = |path: &str| {
        let mut writer = ArchiveWriter::default();
        let header = Header {
            path: path.as_bytes(),
            ..Header::default()
        };
        writer.add(&header, content.as_bytes());
        writer.finish()
    };
    MemoryImage::new(&[layer("one"), layer("other")])
}

/// Returns the number of requests for layers and configurations.
fn blobs(registry: &TestRegistry) -> usize {
    let targets = registry.targets().into_iter();
    targets.filter(|target| target.contains("/blobs/")).count()
}

/// Returns whether a request is for a layer of an image, and not for its configuration.
fn is_layer(image: &MemoryImage, request: &TestRequest) -> bool {
    let digest = request.target.rsplit('/').next().unwrap();
    let blob = digest
        .parse()
        .ok()
        .and_then(|digest| image.blobs.get(&digest));
    blob.is_some_and(|blob| !blob.starts_with(b"{"))
}

#[test]
#[ignore = "needs a lab host"]
fn an_image_is_pulled_once() {
    let image = image("one");
    let digest = Digest::of(&image.manifest).to_string();
    let registry = TestRegistry::start(move |request| serve_image(&image, request));
    let user = User::new();
    let name = format!("{}/app:1", registry.host());
    assert_eq!(user.image(&["pull", &name]), format!("{name}\n"));
    let [stored] = &user.list()[..] else {
        panic!("{:?}", user.list());
    };
    assert_eq!(stored["digest"], digest);
    assert_eq!(stored["names"], serde_json::json!([name]));
    // The configuration and two layers.
    assert_eq!(blobs(&registry), 3);

    // The registry has no newer image.
    user.image(&["pull", &name]);
    assert_eq!(blobs(&registry), 4);
    // A name with a digest needs the registry only for the first time.
    let exact = format!("{}/app@{digest}", registry.host());
    user.image(&["pull", &exact]);
    let requests = registry.requests().len();
    user.image(&["pull", &exact]);
    assert_eq!(registry.requests().len(), requests);
    // Neither the layers nor other temporary files remain.
    let files = user.files();
    assert_eq!(files.len(), 3, "{files:?}");

    // An update of Kiln had a new version of the format.
    let directory = user.0.join("images");
    for file in files.iter().filter(|name| name.starts_with("sha256-")) {
        let (start, end) = file.split_once("-v").unwrap();
        let (_, extension) = end.split_once('.').unwrap();
        let old = directory.join(format!("{start}-v0.{extension}"));
        fs::rename(directory.join(file), old).unwrap();
    }
    user.image(&["pull", &exact]);
    assert!(registry.requests().len() > requests);
    for file in files {
        assert!(directory.join(&file).exists(), "{file}");
    }
}

#[test]
#[ignore = "needs a lab host"]
fn simultaneous_pulls_download_an_image_once() {
    let image = image("one");
    let registry = TestRegistry::start(move |request| {
        if is_layer(&image, request) {
            thread::sleep(Duration::from_millis(300));
        }
        serve_image(&image, request)
    });
    let user = User::new();
    let name = format!("{}/app:1", registry.host());
    let pulls: Vec<_> = (0..3)
        .map(|_| user.command(&["pull", &name]).spawn().unwrap())
        .collect();
    for mut pull in pulls {
        assert!(end_of(&mut pull).unwrap().success());
    }
    // Each command reads the configuration.
    assert_eq!(blobs(&registry), 3 + 2);
    assert_eq!(user.list().len(), 1);
}

#[test]
#[ignore = "needs a lab host"]
fn podman_provides_the_password() {
    let image = image("one");
    let registry = TestRegistry::start(move |request| match request.header("authorization") {
        Some("Basic bWU6cGFzcw==") => serve_image(&image, request),
        _ => TestResponse::new(401, "").with("WWW-Authenticate", "Basic realm=a"),
    });
    let user = User::new();
    let credentials = |path: &str| {
        let host = registry.host();
        format!(r#"{{"auths": {{"{host}/{path}": {{"auth": "bWU6cGFzcw=="}}}}}}"#)
    };
    fs::create_dir(user.0.join("containers")).unwrap();
    let file = user.0.join("containers/auth.json");
    let name = format!("{}/app:1", registry.host());
    fs::write(&file, credentials("other")).unwrap();
    user.expect_failure(&["pull", &name], 1, "KILN-E1108");
    fs::write(&file, credentials("app")).unwrap();
    let output = run_program(&mut user.command(&["pull", &name]));
    assert_eq!(text(&output.unwrap()), format!("{name}\n"));
}

#[test]
#[ignore = "needs a lab host"]
fn a_credential_helper_provides_the_password() {
    let image = image("one");
    let registry = TestRegistry::start(move |request| match request.header("authorization") {
        Some("Basic bWU6cGFzcw==") => serve_image(&image, request),
        _ => TestResponse::new(401, "").with("WWW-Authenticate", "Basic realm=a"),
    });
    let user = User::new();
    let name = format!("{}/app:1", registry.host());
    user.expect_failure(&["pull", &name], 1, "KILN-E1108");

    fs::write(user.0.join("config.json"), r#"{"credsStore": "test"}"#).unwrap();
    // The name is unusual, so no host has such a program.
    user.expect_failure(
        &["pull", &name],
        1,
        "`docker-credential-test` cannot be used",
    );
    let helper = user.0.join("docker-credential-test");
    let script = r#"#!/bin/sh
        [ "$1 $(cat)" = "get REGISTRY" ] && echo '{"Username": "me", "Secret": "pass"}'
        "#;
    fs::write(&helper, script.replace("REGISTRY", &registry.host())).unwrap();
    fs::set_permissions(&helper, fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", user.0.display(), env::var("PATH").unwrap());
    let output = run_program(user.command(&["pull", &name]).env("PATH", path));
    assert_eq!(text(&output.unwrap()), format!("{name}\n"));
}

/// Docker creates up to 127 layers, and the default limit of macOS is 256 open files.
#[test]
#[ignore = "needs a lab host"]
fn an_image_can_have_many_layers() {
    let layers: Vec<_> = (0..127)
        .map(|number: u32| {
            let mut writer = ArchiveWriter::default();
            writer.add(&Header::default(), &number.to_le_bytes());
            writer.finish()
        })
        .collect();
    let image = MemoryImage::new(&layers);
    let registry = TestRegistry::start(move |request| serve_image(&image, request));
    let user = User::new();
    let name = format!("{}/app:1", registry.host());
    let pull_with_limit = |limit: &str| {
        let pull = user.command(&["pull", &name]);
        let mut shell = Command::new("sh");
        shell.args(["-c", &format!("ulimit {limit} && exec \"$0\" \"$@\"")]);
        shell.arg(pull.get_program()).args(pull.get_args());
        shell.current_dir(&user.0);
        let variables = pull.get_envs();
        shell.envs(variables.filter_map(|(name, value)| Some((name, value?))));
        run_program(&mut shell).unwrap()
    };
    // Kiln cannot raise this limit.
    let output = pull_with_limit("-n 64");
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("KILN-E0104"), "{error}");
    assert_eq!(user.files(), [""; 0]);
    assert_eq!(text(&pull_with_limit("-Sn 256")), format!("{name}\n"));
}

/// A change of a response.
type Change = fn(TestResponse) -> TestResponse;

#[test]
#[ignore = "needs a lab host"]
fn a_failed_pull_leaves_no_files() {
    let image = Arc::new(image("one"));
    let responses: [(Change, i32, &str); 4] = [
        (|_| TestResponse::new(404, ""), 1, "KILN-E1111"),
        (|_| TestResponse::new(429, ""), 1, "KILN-E1109"),
        (|_| TestResponse::new(418, ""), 1, "KILN-E1111"),
        (
            |mut response| {
                response.body[0] ^= 1;
                response
            },
            1,
            "KILN-E1107",
        ),
    ];
    for (change, exit_code, code) in responses {
        let image = Arc::clone(&image);
        let registry = TestRegistry::start(move |request| {
            let response = serve_image(&image, request);
            if is_layer(&image, request) {
                change(response)
            } else {
                response
            }
        });
        let user = User::new();
        let name = format!("{}/app:1", registry.host());
        user.expect_failure(&["pull", &name], exit_code, code);
        assert_eq!(user.files(), [""; 0]);
        let missing = format!("{}/app:2", registry.host());
        user.expect_failure(&["pull", &missing], 4, "KILN-E1101");
    }
    let user = User::new();
    user.expect_failure(&["pull", "127.0.0.1:1/app"], 1, "KILN-E1110");
}

#[test]
#[ignore = "needs a lab host"]
fn a_signal_ends_a_download_without_a_trace() {
    let image = image("one");
    let (started, is_started) = channel();
    let registry = TestRegistry::start(move |request| {
        if is_layer(&image, request) {
            let _ = started.send(());
            thread::sleep(DEADLINE);
        }
        serve_image(&image, request)
    });
    let user = User::new();
    let name = format!("{}/app:1", registry.host());
    let mut pull = user.command(&["pull", &name]).spawn().unwrap();
    is_started.recv_timeout(DEADLINE).unwrap();
    let mut kill = Command::new("kill");
    let kill = kill.args(["-2", &pull.id().to_string()]);
    assert!(kill.status().unwrap().success());
    assert_eq!(end_of(&mut pull).unwrap().signal(), Some(2));
    assert_eq!(user.files(), [""; 0]);
}

/// The number of bytes of a layer that the first download receives.
const RECEIVED: usize = 100_000;

/// Interrupts a pull with a signal after it has received a part of each layer. Then `change`
/// changes the files of the layers, and another pull must succeed. Returns the first bytes of the
/// disk, and the ranges of the requests of the second pull for layers.
fn pull_after_interruption(signal: i32, change: impl Fn(&File)) -> (Vec<u8>, Vec<Option<String>>) {
    let image = Arc::new(image(&"0123456789abcdef".repeat(20_000)));
    let layers = Arc::clone(&image);
    let is_first = Arc::new(AtomicBool::new(true));
    let (interrupted, is_interrupted) = channel();
    let is_first_pull = Arc::clone(&is_first);
    let registry = TestRegistry::start(move |request| {
        let mut response = serve_image(&layers, request);
        if is_first_pull.load(Ordering::Relaxed) && is_layer(&layers, request) {
            if request.header("range").is_some() {
                let _ = interrupted.send(());
                thread::sleep(DEADLINE);
            }
            response.sent = Some(RECEIVED);
        }
        response
    });
    let user = User::new();
    let name = format!("{}/app:1", registry.host());
    let mut pull = user.command(&["pull", &name]).spawn().unwrap();
    for _ in 0..2 {
        is_interrupted.recv_timeout(DEADLINE).unwrap();
    }
    let mut kill = Command::new("kill");
    let kill = kill.args([format!("-{signal}"), pull.id().to_string()]);
    assert!(kill.status().unwrap().success());
    assert_eq!(end_of(&mut pull).unwrap().signal(), Some(signal));

    let files = user.files();
    let files = files.iter().filter(|name| name.starts_with("layer-"));
    let paths: Vec<_> = files.map(|name| user.0.join("images").join(name)).collect();
    assert_eq!(paths.len(), 2);
    for path in paths {
        let file = File::options().read(true).write(true).open(path).unwrap();
        // The process of the download ends shortly after a killed command.
        file.lock().unwrap();
        assert_eq!(
            file.metadata().unwrap().len(),
            u64::try_from(RECEIVED).unwrap()
        );
        change(&file);
    }
    is_first.store(false, Ordering::Relaxed);
    let before = registry.requests().len();
    user.image(&["pull", &name]);
    let requests = registry.requests().split_off(before);
    let requests = requests.iter().filter(|request| is_layer(&image, request));
    let ranges = requests.map(|request| request.header("range").map(str::to_owned));
    let disk = start_of(user.list()[0]["disk"].as_str().unwrap());
    // The layers of a complete image are removed.
    let files = user.files();
    assert_eq!(files.len(), 3, "{files:?}");
    (disk, ranges.collect())
}

#[test]
#[ignore = "needs a lab host"]
fn a_later_pull_continues_an_interrupted_one() {
    let rest = Some(format!("bytes={RECEIVED}-"));
    let [(one, first), (other, second)] =
        [15, 9].map(|signal| pull_after_interruption(signal, |_| ()));
    assert_eq!(first, [rest.clone(), rest.clone()]);
    assert_eq!(second, [rest.clone(), rest]);
    assert!(one == other);
}

#[test]
#[ignore = "needs a lab host"]
fn a_changed_part_of_a_layer_does_not_reach_the_disk() {
    let (expected, _) = pull_after_interruption(15, |_| ());
    let (disk, ranges) = pull_after_interruption(15, |file| {
        file.write_all_at(b"other", 50_000).unwrap();
    });
    assert!(disk == expected);
    // Each layer is requested again as a whole.
    let whole = ranges.iter().filter(|range| range.is_none()).count();
    assert_eq!((ranges.len(), whole), (4, 2));
}

/// `kiln image spec` finds the image like `kiln run` and `kiln create`.
#[test]
#[ignore = "needs a lab host"]
fn a_missing_image_is_pulled_for_a_vm() {
    let (old, new) = (image("old"), image("new"));
    let has_changed = Arc::new(AtomicBool::new(false));
    let is_new = Arc::clone(&has_changed);
    let registry = TestRegistry::start(move |request| {
        let image = if is_new.load(Ordering::Relaxed) {
            &new
        } else {
            &old
        };
        serve_image(image, request)
    });
    let user = User::new();
    let name = format!("{}/app:1", registry.host());
    fs::write(user.0.join("file"), "").unwrap();
    let number = AtomicU32::new(0);
    let spec = |arguments: &[&str]| {
        let initramfs = format!("{}.cpio", number.fetch_add(1, Ordering::Relaxed));
        let mut command = user.command(&["spec", "--write-initramfs", &initramfs]);
        command.args(arguments).args([&name, "/program"]);
        command.env("KILN_KERNEL", "file").env("KILN_AGENT", "file");
        run_program(&mut command).unwrap()
    };
    let refused = spec(&["--pull", "never"]);
    assert_eq!(refused.status.code(), Some(4));
    assert!(registry.requests().is_empty());

    let disk = |output: &Output| -> Value {
        let spec: Value = serde_json::from_str(&text(output)).unwrap();
        spec["disks"][0]["path"].clone()
    };
    let first = disk(&spec(&[]));
    has_changed.store(true, Ordering::Relaxed);
    let requests = registry.requests().len();
    assert_eq!(disk(&spec(&[])), first);
    assert_eq!(registry.requests().len(), requests);
    assert_ne!(disk(&spec(&["--pull", "always"])), first);
}
