//! `PressureRead` and `PressureChanged`: the daemon looks at the machine, carries what it found
//! to a client, tells it when that moves, and says nothing when it does not.
//!
//! The disk limit is set so high that any real disk is under it, which is how a test sees a full
//! disk without filling one: the daemon's own first look, made when a client connects, finds it.

use std::sync::Once;
use std::time::Duration;

use qoop_runtime::control::{ControlRequest, ControlResponse, EventMessage, Heaviest, Pressure};
use qoop_testkit::{PATIENCE, TestClient, TestDaemon};

/// Every daemon of this binary reads the environment, so it is set once and for all, before
/// the first starts.
fn disk_is_low() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // SAFETY: called first by every test that starts a daemon, and `Once` makes the others
        // wait for it; nothing writes the environment after.
        unsafe { std::env::set_var("QOOP_PRESSURE_DISK_LIMIT", "1000000000000000") };
    });
}

async fn read(c: &mut TestClient) -> Pressure {
    match c
        .control(&ControlRequest::PressureRead { id: "p".into() }, PATIENCE)
        .await
    {
        Some(ControlResponse::Pressure { pressure, .. }) => pressure,
        other => panic!("PressureRead: {other:?}"),
    }
}

fn news(e: &EventMessage) -> bool {
    matches!(e, EventMessage::PressureChanged)
}

/// Read until the daemon's own first look, made when a client connects, has found the disk low.
/// Read and not waited for: the look can finish before this connection listens for news, which a
/// client makes up for by reading as it starts.
async fn first_look(c: &mut TestClient) -> Pressure {
    let deadline = std::time::Instant::now() + PATIENCE;
    loop {
        let said = read(c).await;
        if said.disk_free.is_some() {
            return said;
        }
        assert!(std::time::Instant::now() < deadline, "no first look");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_daemon_finds_a_full_disk_when_a_client_comes_and_says_so() {
    disk_is_low();
    let d = TestDaemon::start().await;
    let mut c = d.attach("pressure").await;
    let said = first_look(&mut c).await;

    // A client that comes later reads what is already there.
    let mut late = d.attach("late").await;
    assert_eq!(read(&mut late).await, said);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_is_told_when_the_trouble_changes_and_is_not_when_it_does_not() {
    disk_is_low();
    let d = TestDaemon::start().await;
    let mut c = d.attach("pressure").await;
    // The first look is made, and the next is half a minute away.
    first_look(&mut c).await;

    let memory = Pressure {
        memory: true,
        heaviest: Some(Heaviest {
            terminal: 7,
            bytes: 4_200_000_000,
        }),
        ..Pressure::default()
    };
    c.forget_events();
    d.connections().set_pressure(memory.clone());
    assert!(c.wait_for_event(news, PATIENCE).await.is_some(), "told");
    assert_eq!(read(&mut c).await, memory);

    // The same again is no news.
    c.forget_events();
    d.connections().set_pressure(memory.clone());
    assert!(
        c.wait_for_event(news, Duration::from_millis(700))
            .await
            .is_none(),
        "nothing moved"
    );

    c.forget_events();
    d.connections().set_pressure(Pressure::default());
    assert!(
        c.wait_for_event(news, PATIENCE).await.is_some(),
        "told it is over"
    );
    assert_eq!(read(&mut c).await, Pressure::default());
}

#[test]
fn the_wire_names_carry_only_what_is_set() {
    let calm = serde_json::to_value(ControlResponse::Pressure {
        id: "p".into(),
        pressure: Pressure::default(),
    })
    .expect("encode");
    assert_eq!(calm["op"], "Pressure");
    assert_eq!(calm["pressure"], serde_json::json!({}));
    // A reader from before a field existed, or after one this build does not know, still reads.
    let read: Pressure = serde_json::from_str(r#"{"memory":true,"later":1}"#).expect("decode");
    assert_eq!(
        read,
        Pressure {
            memory: true,
            ..Pressure::default()
        }
    );
}
