//! Tests with a listening socket and with Kiln's own client.

use std::ffi::OsStr;
use std::os::fd::BorrowedFd;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use std::{env, process, thread};

use kiln_event_loop::Worker;
use kiln_served_image::{OnTimeout, Outcome, ServedImage, ServerSettings, Want};
use vmm_sys_util::eventfd::EventFd;

use super::*;
use crate::gate::LIMIT;

/// Returns a unique path.
fn path() -> PathBuf {
    env::temp_dir().join(format!("kiln-disk-server-{}", process::id()))
}

/// Advances the connection of Kiln until a read has a result.
fn outcome(worker: &Worker, want: &Want) -> Outcome {
    let started = Instant::now();
    loop {
        if let Some(outcome) = want.outcome() {
            return outcome;
        }
        assert!(started.elapsed() < LIMIT);
        worker.step(Duration::from_millis(10));
    }
}

#[test]
fn kiln_continues_with_a_restarted_server() {
    let path = path();
    let cache = cache();
    let file = cache.try_clone().unwrap();
    let source = Arc::new(Numbered::default());
    let image = Image::new(cache, settings(8), Arc::<Numbered>::clone(&source)).unwrap();
    let server = Server::new(|name: &str, _: &Cancellation| match name {
        "debian" => Ok(image.clone()),
        _ => Err("another image".into()),
    });
    let connect = |name: &str| {
        ServedImage::connect(ServerSettings {
            socket: path.clone(),
            image: name.to_owned(),
            timeout: LIMIT,
            on_timeout: OnTimeout::FailRead,
        })
    };
    let worker = Arc::new(Worker::stepped().unwrap());
    let event = Arc::new(EventFd::new(0).unwrap());
    let mut disk = None;
    for round in 0..2 {
        let listener = Listener::new(&path).unwrap();
        assert!(Listener::new(&path).is_err(), "the path is in use");
        let stop = Cancellation::new().unwrap();
        thread::scope(|scope| {
            let serving = scope.spawn(|| server.serve(listener, &stop));
            let error = connect("ubuntu").unwrap_err().to_string();
            assert!(error.contains("another image"), "{error}");
            let disk = disk.get_or_insert_with(|| {
                let (disk, _) = connect("debian").unwrap();
                let stop_vm = Box::new(|error| unreachable!("{error}"));
                let connector =
                    Box::new(|_: BorrowedFd<'_>, _: &OsStr| unreachable!("no directory"));
                disk.start_stepped(Arc::clone(&worker), stop_vm, connector)
                    .unwrap();
                disk
            });
            let positions = 3 * round * PIECE..(3 * round + 2) * PIECE;
            let want = disk.want(&positions, &event);
            assert_eq!(outcome(&worker, &want), Outcome::Ready);
            assert!(disk.is_ready(&positions));
            stop.cancel();
            serving.join().unwrap().unwrap();
        });
        assert!(!path.exists());
    }
    let mut actual = vec![0; 8 * 4096];
    std::os::unix::fs::FileExt::read_exact_at(&file, &mut actual, 0).unwrap();
    let missing = vec![0; 4096];
    let expected = [
        content(0),
        content(1),
        missing.clone(),
        content(3),
        content(4),
        missing.repeat(3),
    ];
    assert_eq!(actual, expected.concat());
    assert_eq!(source.fetched.load(Ordering::Relaxed), 4);
}
