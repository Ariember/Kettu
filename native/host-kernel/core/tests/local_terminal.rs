#![cfg(all(feature = "desktop", windows))]

use kettu_host_core::desktop::terminal::{Scope, Terminals};
use serde_json::{Value, json};
use std::{
    fs,
    path::PathBuf,
    sync::mpsc,
    time::{Duration, Instant},
};

struct Workspace(PathBuf);
impl Drop for Workspace {
    fn drop(&mut self) {
        // The test creates one empty directory and never recursively removes anything.
        let _ = fs::remove_dir(&self.0);
    }
}

#[test]
#[ignore = "launches a real Windows shell in a new temporary workspace"]
fn draft_reclaim_rejects_input_from_the_previous_row() {
    let mut suffix = [0; 8];
    getrandom::fill(&mut suffix).unwrap();
    let root =
        Workspace(std::env::temp_dir().join(format!("kettu-pty-{}", u64::from_le_bytes(suffix))));
    fs::create_dir(&root.0).unwrap();
    let project = root.0.to_str().unwrap();
    let draft = Scope {
        id: 1,
        project: project.into(),
        base: project.into(),
        session: None,
    };
    let next = Scope {
        id: 2,
        ..draft.clone()
    };
    let (tx, rx) = mpsc::channel();
    let mut service = Terminals::new(move |id, update| {
        let _ = tx.send((id, update));
    });
    let invoke = |service: &mut Terminals, scope: &Scope, mut data: Value| {
        data["project"] = json!(project);
        service.handle(&root.0, &json!({}), scope, &data)
    };
    let created = invoke(
        &mut service,
        &draft,
        json!({"action":"create","cols":96,"rows":20}),
    )
    .unwrap();
    let key = &created["tab"]["terminal"];
    let input = json!({"action":"input","terminal":key,"text":"echo KETTU_RECLAIMED\r"});
    assert_eq!(
        invoke(&mut service, &next, input.clone()).unwrap_err(),
        "not_found"
    );
    service.detach(1);
    let tabs = invoke(&mut service, &next, json!({"action":"list"})).unwrap();
    assert_eq!(tabs["reclaimedCount"], 1);
    assert_eq!(tabs["tabs"][0]["terminal"], *key);
    assert_eq!(
        invoke(&mut service, &draft, input.clone()).unwrap_err(),
        "not_found"
    );
    invoke(&mut service, &next, input).unwrap();
    let start = Instant::now();
    loop {
        let (id, frame) = rx.recv_timeout(Duration::from_secs(20)).unwrap();
        assert!(start.elapsed() < Duration::from_secs(25));
        if id == 2
            && frame["terminal"] == *key
            && frame["lines"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v.as_str().unwrap().trim() == "KETTU_RECLAIMED")
        {
            break;
        }
    }
    let listed = invoke(
        &mut service,
        &next,
        json!({"action":"closeAll","terminals":[]}),
    )
    .unwrap();
    assert_eq!(listed["closed"], json!([]));
    let closed = invoke(
        &mut service,
        &next,
        json!({"action":"closeAll","terminals":[key]}),
    )
    .unwrap();
    assert_eq!(closed["closed"], json!([key]));
}
