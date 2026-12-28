//! `SpacesChanged`: every client is told when somebody else made, named or closed a space, so
//! an interface that stays open lists it. Nobody is told of a change that was refused.

use std::time::Duration;

use qoop_runtime::control::{ControlRequest, ControlResponse, EventMessage};
use qoop_testkit::{PATIENCE, TestClient, TestDaemon};

fn news(e: &EventMessage) -> bool {
    matches!(e, EventMessage::SpacesChanged)
}

async fn done(c: &mut TestClient, request: ControlRequest) -> ControlResponse {
    c.control(&request, PATIENCE).await.expect("an answer")
}

#[tokio::test(flavor = "multi_thread")]
async fn every_client_is_told_when_somebody_else_changes_the_spaces() {
    let d = TestDaemon::start().await;
    let mut watching = d.attach("watching").await;
    let mut other = d.attach("other").await;

    let made = ControlRequest::CreateWorkspace {
        id: "make".into(),
        name: "api".into(),
    };
    watching.forget_events();
    let ControlResponse::WorkspaceCreated { workspace, .. } = done(&mut other, made).await else {
        panic!("no space");
    };
    assert!(watching.wait_for_event(news, PATIENCE).await.is_some());

    for request in [
        ControlRequest::RenameWorkspace {
            id: "name".into(),
            workspace,
            name: "web".into(),
        },
        ControlRequest::CloseWorkspace {
            id: "close".into(),
            workspace,
        },
    ] {
        watching.forget_events();
        let said = done(&mut other, request.clone()).await;
        assert!(!matches!(said, ControlResponse::Failed { .. }), "{said:?}");
        let told = watching.wait_for_event(news, PATIENCE).await;
        assert!(told.is_some(), "{request:?}");
    }

    // It is gone, so this is refused, and nothing changed.
    let refused = ControlRequest::RenameWorkspace {
        id: "again".into(),
        workspace,
        name: "late".into(),
    };
    watching.forget_events();
    assert!(matches!(
        done(&mut other, refused).await,
        ControlResponse::Failed { .. }
    ));
    let told = watching.wait_for_event(news, Duration::from_millis(500));
    assert!(told.await.is_none(), "told of a change that was refused");
}
