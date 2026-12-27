//! Temporary credentials are renewed before they expire, by one thread at a
//! time, on a clock the test moves.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use lasrust_io::Asked;
use lasrust_io::s3::{
    CredentialChain, LAST_MINUTE, Method, RENEW_BEFORE, RETRY_AFTER, S3Access, S3Request,
};

use super::{Fakes, error, id, instance, json, lock, ok, refused, status};

const CONTAINER: [(&str, &str); 1] = [("AWS_CONTAINER_CREDENTIALS_RELATIVE_URI", "/id")];

/// An endpoint whose credentials are numbered, each living `seconds` from
/// the time it is asked.
fn numbered(fakes: &Arc<Fakes>, seconds: u64) {
    let count = AtomicU64::new(0);
    let clock = Arc::downgrade(fakes);
    fakes.answer(move |_| {
        let now = *lock(&clock.upgrade().unwrap().now);
        let since = now.duration_since(super::start()).unwrap().as_secs();
        let id = format!("ID{}", count.fetch_add(1, Ordering::SeqCst));
        ok(json(&id, Some(since + seconds)))
    });
}

#[test]
fn credentials_are_renewed_five_minutes_before_they_expire() {
    assert_eq!(RENEW_BEFORE, Duration::from_secs(300));
    let fakes = Fakes::new();
    numbered(&fakes, 3600);
    let chain = fakes.chain(&CONTAINER);
    for (at, expected) in [
        (0, "ID0"),
        (3299, "ID0"),
        (3300, "ID1"),
        (3301, "ID1"),
        (6599, "ID1"),
        (6600, "ID2"),
        // Long after they expired, as when a laptop slept.
        (15_000, "ID3"),
    ] {
        fakes.at(at);
        assert_eq!(id(&chain).as_deref(), Some(expected), "at {at} s");
    }
    assert_eq!(fakes.asked().len(), 4);
}

#[test]
fn the_metadata_service_gives_new_credentials_too() {
    let fakes = Fakes::new();
    fakes.answer(|asked| instance(asked, &json("OLD", Some(600))));
    let chain = fakes.chain(&[]);
    assert_eq!(id(&chain).as_deref(), Some("OLD"));
    fakes.answer(|asked| instance(asked, &json("NEW", Some(4200))));
    fakes.at(299);
    assert_eq!(id(&chain).as_deref(), Some("OLD"));
    fakes.at(300);
    assert_eq!(id(&chain).as_deref(), Some("NEW"));
    assert_eq!(fakes.asked().len(), 6);
    // Gone when its credentials are due: an error once they have expired,
    // never an unsigned request.
    fakes.answer(|_| status(404));
    fakes.at(4100);
    assert_eq!(id(&chain).as_deref(), Some("NEW"));
    fakes.at(4200);
    let message = error(&chain);
    assert!(message.contains("it answered 404"), "{message}");
    // Or the service is there, and the role is gone.
    fakes.answer(|asked| match asked.method {
        Method::Put => ok("token"),
        Method::Get => status(404),
    });
    fakes.at(4230);
    let message = error(&chain);
    assert!(message.contains("no longer does"), "{message}");
}

/// While an endpoint fails, the credentials at hand are used as long as they
/// work, and it is asked again every 30 s; then its failure is the error.
#[test]
fn a_failed_renewal_is_tried_again() {
    assert_eq!(RETRY_AFTER, Duration::from_secs(30));
    let fakes = Fakes::new();
    fakes.answer(|_| ok(json("OLD", Some(600))));
    let chain = fakes.chain(&CONTAINER);
    assert_eq!(id(&chain).as_deref(), Some("OLD"));
    fakes.answer(|_| status(403));
    let asked_at = |at: u64, expected: usize| {
        fakes.at(at);
        assert_eq!(id(&chain).as_deref(), Some("OLD"), "at {at} s");
        assert_eq!(fakes.asked().len(), expected, "at {at} s");
    };
    asked_at(300, 2);
    asked_at(301, 2);
    asked_at(329, 2);
    asked_at(330, 3);
    asked_at(590, 4);
    asked_at(599, 4);
    fakes.at(600);
    let message = error(&chain);
    assert!(message.contains("it answered 403"), "{message}");
    assert_eq!(fakes.asked().len(), 4);
    fakes.at(620);
    assert_eq!(error(&chain), message);
    assert_eq!(fakes.asked().len(), 5);
    fakes.answer(|_| ok(json("NEW", Some(3600))));
    fakes.at(649);
    assert_eq!(error(&chain), message);
    fakes.at(650);
    assert_eq!(id(&chain).as_deref(), Some("NEW"));
    assert_eq!(fakes.asked().len(), 6);
    // A clock set back does not hold up anything.
    fakes.at(0);
    assert_eq!(id(&chain).as_deref(), Some("NEW"));
}

/// EKS writes a new token to the file: each request sends what it holds
/// then.
#[test]
fn the_token_file_is_read_for_each_renewal() {
    let fakes = Fakes::new();
    numbered(&fakes, 3600);
    let file = ("AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE", "/run/token");
    let chain = fakes.chain(&[CONTAINER[0], file]);
    for (at, token) in [(0, "first"), (3300, "second"), (6600, "third")] {
        fakes.file("/run/token", token);
        fakes.at(at);
        id(&chain);
        let asked = fakes.asked().pop().unwrap();
        let sent = asked
            .headers
            .iter()
            .find(|(name, _)| *name == "Authorization");
        assert_eq!(sent.unwrap().1, token);
    }
    assert_eq!(fakes.asked().len(), 3);
}

/// Threads that waited for a request that failed share its failure: each
/// asking again, one after the other, would take minutes.
#[test]
fn threads_that_waited_share_a_failure() {
    let fakes = Fakes::new();
    let gate = Arc::new(Gate::default());
    let at = Arc::clone(&gate);
    fakes.answer(move |_| {
        at.wait();
        status(403)
    });
    let chain = Arc::new(fakes.chain(&CONTAINER));
    let (sender, receiver) = mpsc::channel();
    for _ in 0..8 {
        let (chain, sender) = (Arc::clone(&chain), sender.clone());
        thread::spawn(move || sender.send(error(&chain)));
    }
    gate.until_reached();
    fakes.until_ticks(9);
    gate.open();
    for _ in 0..8 {
        let message = receiver.recv_timeout(Duration::from_secs(60)).unwrap();
        assert!(message.contains("it answered 403"), "{message}");
    }
    assert_eq!(fakes.asked().len(), 1);
}

/// Credentials that S3 refused are not used again, though they have not
/// expired: when their endpoint fails, its failure is the error, and when it
/// gives others, those are used.
#[test]
fn refused_credentials_are_not_used_again() {
    let fakes = Fakes::new();
    fakes.answer(|_| ok(json("OLD", Some(3000))));
    let chain = fakes.chain(&CONTAINER);
    let old = chain.credentials().unwrap().unwrap();
    fakes.at(60);
    assert!(chain.refused(&old));
    fakes.answer(|_| status(403));
    let message = error(&chain);
    assert!(message.contains("it answered 403"), "{message}");
    // Refused once more by a request that was on its way: nobody asks again
    // before 30 s have passed.
    assert!(!chain.refused(&old));
    assert_eq!(error(&chain), message);
    assert_eq!(fakes.asked().len(), 2);
    fakes.answer(|_| ok(json("NEW", Some(3000))));
    fakes.at(90);
    let new = chain.credentials().unwrap().unwrap();
    assert_eq!(new.access_key_id(), "NEW");
    // The old ones again: the newer stay.
    assert!(chain.refused(&old));
    assert!(Arc::ptr_eq(&chain.credentials().unwrap().unwrap(), &new));
    // Those of the environment have no others.
    let fixed = fakes.chain(&[("AWS_ACCESS_KEY_ID", "A"), ("AWS_SECRET_ACCESS_KEY", "s")]);
    let keys = fixed.credentials().unwrap().unwrap();
    assert!(!fixed.refused(&keys));
    assert_eq!(id(&fixed).as_deref(), Some("A"));
}

/// What a request was signed with tells the credentials that S3 refused from
/// those that another thread has brought since.
#[test]
fn a_request_says_which_credentials_signed_it() {
    let fakes = Fakes::new();
    numbered(&fakes, 3600);
    let access = S3Access::new(fakes.outside(&CONTAINER)).unwrap();
    let get = || {
        access
            .get("bucket", "key", &Asked::Range(0..1), None)
            .unwrap()
    };
    let (old, same) = (get(), get());
    fakes.at(3300);
    let new = get();
    let signed = |request: &S3Request| Arc::clone(request.credentials().unwrap());
    assert!(Arc::ptr_eq(&signed(&old), &signed(&same)));
    assert!(!Arc::ptr_eq(&signed(&old), &signed(&new)));
    let current = access.chain().credentials().unwrap().unwrap();
    assert!(Arc::ptr_eq(&signed(&new), &current));
    assert_eq!(new.asked(), &Asked::Range(0..1));
}

/// The first look-up fails: it is made again after 30 s, so that a service
/// that lives longer than the trouble recovers.
#[test]
fn a_failed_first_look_up_is_tried_again() {
    let fakes = Fakes::new();
    fakes.answer(|_| Err(refused()));
    let chain = fakes.chain(&CONTAINER);
    error(&chain);
    numbered(&fakes, 3600);
    fakes.at(29);
    error(&chain);
    fakes.at(30);
    assert_eq!(id(&chain).as_deref(), Some("ID0"));
}

/// An endpoint that keeps giving the credentials it has does not get a
/// request for each request of the run.
#[test]
fn credentials_that_stay_the_same_are_not_asked_for_all_the_time() {
    let fakes = Fakes::new();
    fakes.answer(|_| ok(json("SAME", Some(100))));
    let chain = fakes.chain(&CONTAINER);
    for at in 0..100 {
        fakes.at(at);
        assert_eq!(id(&chain).as_deref(), Some("SAME"));
    }
    assert_eq!(fakes.asked().len(), 4);
    fakes.at(100);
    let message = error(&chain);
    assert!(message.contains("expired already"), "{message}");
}

#[test]
fn credentials_that_have_expired_already_are_an_error() {
    let fakes = Fakes::new();
    fakes.answer(|_| ok(json("OLD", Some(0))));
    let message = error(&fakes.chain(&CONTAINER));
    assert!(message.contains("clock of this machine"), "{message}");
    fakes.answer(|asked| instance(asked, &json("OLD", Some(0))));
    let message = error(&fakes.chain(&[]));
    assert!(message.contains("the EC2 metadata service"), "{message}");
}

/// A gate that a fake endpoint waits at, so that a test holds a request in
/// flight for as long as it needs.
#[derive(Default)]
struct Gate {
    state: Mutex<(bool, bool)>,
    changed: Condvar,
}

impl Gate {
    /// The endpoint: says that a request came, and waits for the gate.
    fn wait(&self) {
        let mut state = lock(&self.state);
        state.0 = true;
        self.changed.notify_all();
        while !state.1 {
            state = self.changed.wait(state).unwrap();
        }
    }

    fn until_reached(&self) {
        let mut state = lock(&self.state);
        while !state.0 {
            state = self.changed.wait(state).unwrap();
        }
    }

    fn open(&self) {
        lock(&self.state).1 = true;
        self.changed.notify_all();
    }
}

/// A chain whose first credentials expire at 600 s, whose endpoint then
/// holds the next request at the gate.
fn held(fakes: &Arc<Fakes>) -> (Arc<CredentialChain>, Arc<Gate>) {
    fakes.answer(|_| ok(json("OLD", Some(600))));
    let chain = Arc::new(fakes.chain(&CONTAINER));
    assert_eq!(id(&chain).as_deref(), Some("OLD"));
    let gate = Arc::new(Gate::default());
    let at = Arc::clone(&gate);
    fakes.answer(move |_| {
        at.wait();
        ok(json("NEW", Some(4200)))
    });
    (chain, gate)
}

#[test]
fn other_threads_go_on_with_the_credentials_at_hand() {
    let fakes = Fakes::new();
    let (chain, gate) = held(&fakes);
    fakes.at(400);
    let renewing = {
        let chain = Arc::clone(&chain);
        thread::spawn(move || id(&chain))
    };
    gate.until_reached();
    // The request for new ones is in flight, and nobody waits for it.
    for _ in 0..10 {
        assert_eq!(id(&chain).as_deref(), Some("OLD"));
    }
    gate.open();
    assert_eq!(renewing.join().unwrap().as_deref(), Some("NEW"));
    assert_eq!(id(&chain).as_deref(), Some("NEW"));
    assert_eq!(fakes.asked().len(), 2);
}

/// In the last minute, threads wait for the one request in flight and share
/// what it brings.
#[test]
fn in_the_last_minute_threads_wait_for_one_request() {
    assert_eq!(LAST_MINUTE, Duration::from_secs(60));
    for at in [540, 700] {
        let fakes = Fakes::new();
        let (chain, gate) = held(&fakes);
        fakes.at(at);
        let before = *lock(&fakes.ticks);
        let (sender, receiver) = mpsc::channel();
        for _ in 0..8 {
            let (chain, sender) = (Arc::clone(&chain), sender.clone());
            thread::spawn(move || sender.send(id(&chain)));
        }
        gate.until_reached();
        // The thread that asks read the clock twice, before and after it had
        // its turn, and each of the others once: they all wait for it now.
        fakes.until_ticks(before + 9);
        // None has gone on without the new ones.
        assert!(receiver.try_recv().is_err());
        gate.open();
        for _ in 0..8 {
            let found = receiver.recv_timeout(Duration::from_secs(60)).unwrap();
            assert_eq!(found.as_deref(), Some("NEW"));
        }
        assert_eq!(fakes.asked().len(), 2);
    }
}
