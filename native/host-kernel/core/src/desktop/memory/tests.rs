use super::*;
use std::fs;

struct Profile {
    dir: tempfile::TempDir,
    projects: Vec<(String, String)>,
}

impl Profile {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("My project").to_str().unwrap().to_owned();
        let projects = vec![(project.clone(), "handle".to_owned())];
        fs::create_dir(dir.path().join("state")).unwrap();
        fs::write(
            dir.path().join("state/sessions.json"),
            json!({"sessions":[{"id":"s","origin":"user","agentId":"codex","projectPath":project},
            {"id":"b","origin":"routine","agentId":"codex","projectPath":project}]})
            .to_string(),
        )
        .unwrap();
        Self { dir, projects }
    }

    fn invoke(&self, name: &str, args: Value) -> ResultOf<Value> {
        call(
            self.dir.path(),
            &self.projects,
            "s",
            name,
            args.as_object().unwrap(),
            true,
        )
    }
}

#[test]
fn review_links_read_only_the_bound_project_and_current_session() {
    let p = Profile::new();
    let path = p.dir.path();
    let projects = &p.projects;
    let read = |session: &str, data: &Value| read::service(path, projects, session, data, true);
    p.invoke(
        "remember",
        json!({"title":"Tools","description":"usage","body":"Use tests"}),
    )
    .unwrap();
    let overview = read("s", &json!({"action":"overview"})).unwrap();
    assert_eq!(overview["projects"][0]["count"], 1);
    assert_eq!(overview["projects"][0]["path"], projects[0].0);
    assert_eq!(overview["globalCount"], 0);
    let entry = json!({"layer":"project","memoryId":"tools"});
    let mut target = read::card_target(path, projects, "s", &entry).unwrap();
    let id = target.as_object_mut().unwrap().remove("entryId").unwrap();
    let mut get = json!({"action":"get","scope":target,"id":id});
    let detail = read("s", &get).unwrap();
    assert_eq!(detail["entry"]["body"], "Use tests");
    assert_eq!(detail["entry"]["readOnly"], true);
    assert_eq!(read("b", &get), Err(DENIED));
    get["scope"]["project"] = json!("other");
    assert_eq!(read("s", &get), Err(DENIED));
    assert_eq!(read::card_target(path, &[], "s", &entry), Err(DENIED));
}

#[test]
fn project_and_global_index_round_trip_and_deletion_checksum() {
    let p = Profile::new();
    let dir = p
        .dir
        .path()
        .join("memory/projects")
        .join(storage::project_name(&p.projects[0].0).unwrap());
    let made=p.invoke("remember",json!({"title":"Café   builds","description":"use \"pnpm\"","body":"\r\n  Run\r\nsteps \n"})).unwrap();
    assert_eq!(made["id"], "cafe-builds");
    let entry = fs::read_to_string(dir.join("cafe-builds.md")).unwrap();
    assert!(entry.contains("agent: \"codex\"\nsession: \"s\"\n---\n\n  Run\nsteps\n"));
    let meta: Value = serde_json::from_slice(&fs::read(dir.join("project.json")).unwrap()).unwrap();
    assert_eq!(meta["path"], p.projects[0].0);
    let read = p
        .invoke("read_memory", json!({"id":"cafe-builds","layer":"project"}))
        .unwrap();
    assert_eq!(read["body"], "  Run\nsteps");
    assert_eq!(read["description"], "use \"pnpm\"");
    let index = fs::read_to_string(dir.join("MEMORY.md")).unwrap();
    assert!(index.contains("- [Café builds: use \"pnpm\"](cafe-builds.md)"));
    let list = p
        .invoke("list_memories", json!({"query":"CAFE steps","offset":0}))
        .unwrap();
    assert_eq!(list["layers"][0]["total"], 1);
    assert_eq!(list["layers"][1]["total"], 0);
    p.invoke(
        "remember",
        json!({"title":"Café builds","layer":"global","description":"","body":"Keep"}),
    )
    .unwrap();
    p.invoke(
        "update_memory",
        json!({"id":"cafe-builds","layer":"project","body":"Updated"}),
    )
    .unwrap();
    let reread = p
        .invoke("read_memory", json!({"layer":"project","id":"cafe-builds"}))
        .unwrap();
    assert_eq!(reread["createdAt"], read["createdAt"]);
    p.invoke(
        "forget_memory",
        json!({"id":"cafe-builds","layer":"project"}),
    )
    .unwrap();
    assert!(!dir.join("cafe-builds.md").exists());
    assert!(
        !fs::read_to_string(dir.join("MEMORY.md"))
            .unwrap()
            .contains("cafe-builds")
    );
    let deleted: Value =
        serde_json::from_slice(&fs::read(dir.join("deleted.json")).unwrap()).unwrap();
    assert_eq!(
        deleted["deleted"]["cafe-builds"]["content"],
        store::sha256_hex("Café builds\0Updated".as_bytes())
    );
    assert_eq!(
        p.invoke("read_memory", json!({"id":"cafe-builds","layer":"global"}))
            .unwrap()["body"],
        "Keep"
    );
}

#[test]
fn rejects_wrong_scope_credentials_aliases_and_duplicate_titles() {
    let p = Profile::new();
    let draft = json!({"title":"Build","body":"Use local task","description":"steps"});
    for (session, projects, write) in [
        ("s", p.projects.as_slice(), false),
        ("s", &[][..], true),
        ("b", p.projects.as_slice(), true),
    ] {
        assert_eq!(
            call(
                p.dir.path(),
                projects,
                session,
                "remember",
                draft.as_object().unwrap(),
                write
            ),
            Err(DENIED)
        );
    }
    assert_eq!(
        p.invoke(
            "remember",
            json!({"title":"Build","body":"token = abcdefgh1234567","description":"steps"})
        ),
        Err("secret")
    );
    assert_eq!(
        p.invoke("list_memories", json!({"layer":"bot"})),
        Err(DENIED)
    );
    assert_eq!(
        p.invoke("list_memories", json!({"project":"x"})),
        Err("unexpected_field")
    );
    for id in ["memory", "../../bad", "con", "..", "build.md"] {
        assert_eq!(
            p.invoke("read_memory", json!({"id":id,"layer":"project"})),
            Err(INVALID)
        );
    }
    assert!(!p.dir.path().join("memory").exists());
    p.invoke("remember", draft).unwrap();
    assert_eq!(
        p.invoke(
            "remember",
            json!({"title":" build ","body":"dup","description":""})
        ),
        Err("conflict")
    );
    let global = p.dir.path().join("memory/global");
    fs::create_dir(&global).unwrap();
    fs::hard_link(
        p.dir.path().join("state/sessions.json"),
        global.join("linked.md"),
    )
    .unwrap();
    assert!(
        p.invoke("read_memory", json!({"layer":"global","id":"linked"}))
            .is_err()
    );
}

#[test]
fn user_index_and_malformed_metadata_are_preserved() {
    let p = Profile::new();
    let dir = p.dir.path().join("memory/global");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("notes.md"), "# Notes\ntext\n").unwrap();
    fs::write(dir.join("MEMORY.md"), "user document").unwrap();
    let args = json!({"id":"notes","layer":"global"});
    assert_eq!(p.invoke("forget_memory", args.clone()), Err("conflict"));
    assert_eq!(
        fs::read_to_string(dir.join("MEMORY.md")).unwrap(),
        "user document"
    );
    fs::remove_file(dir.join("MEMORY.md")).unwrap();
    fs::write(dir.join("deleted.json"), "bad data").unwrap();
    assert_eq!(p.invoke("forget_memory", args), Err(FAILED));
    assert_eq!(
        fs::read_to_string(dir.join("notes.md")).unwrap(),
        "# Notes\ntext\n"
    );
}

#[test]
fn proposals_wait_for_the_user_and_undo_checks_the_written_revision() {
    let p = Profile::new();
    let path = p.dir.path();
    let mut journal = Journal::default();
    let draft =
        json!({"layer":"global","title":"Tools","description":"tooling","body":"Run tests"});
    let (result, mut proposed) = journal
        .write(
            path,
            &p.projects,
            "s",
            "remember",
            draft.as_object().unwrap(),
            false,
        )
        .unwrap();
    assert_eq!(result["saved"], false);
    assert!(!path.join("memory/global/tools.md").exists());
    journal
        .decide(path, &p.projects, "s", &mut proposed, "remember")
        .unwrap();
    assert_eq!(proposed["status"], "accepted");
    let change = json!({"layer":"global","id":"tools","body":"Different"});
    let (_, mut update) = journal
        .write(
            path,
            &p.projects,
            "s",
            "update_memory",
            change.as_object().unwrap(),
            true,
        )
        .unwrap();
    journal
        .decide(path, &p.projects, "s", &mut update, "undo")
        .unwrap();
    let key = json!({"layer":"global","id":"tools"});
    assert_eq!(
        p.invoke("read_memory", key.clone()).unwrap()["body"],
        "Run tests"
    );
    let (_, mut removed) = journal
        .write(
            path,
            &p.projects,
            "s",
            "forget_memory",
            key.as_object().unwrap(),
            true,
        )
        .unwrap();
    let mut reopened = Journal::default();
    reopened
        .decide(path, &p.projects, "s", &mut removed, "undo")
        .unwrap();
    assert_eq!(
        p.invoke("read_memory", key.clone()).unwrap()["body"],
        "Run tests"
    );
    let (_, mut update) = journal
        .write(
            path,
            &p.projects,
            "s",
            "update_memory",
            change.as_object().unwrap(),
            true,
        )
        .unwrap();
    p.invoke(
        "update_memory",
        json!({"layer":"global","id":"tools","body":"Newer"}),
    )
    .unwrap();
    assert_eq!(
        journal.decide(path, &p.projects, "s", &mut update, "undo"),
        Err("conflict")
    );
    assert_eq!(p.invoke("read_memory", key).unwrap()["body"], "Newer");
}

#[test]
fn undo_does_not_restore_a_memory_deleted_again_elsewhere() {
    let p = Profile::new();
    let path = p.dir.path();
    let mut journal = Journal::default();
    let item = json!({"layer":"global","title":"Tools","description":"tooling","body":"Original"});
    let key = json!({"layer":"global","id":"tools"});
    p.invoke("remember", item).unwrap();
    let (_, mut deleted) = journal
        .write(
            path,
            &p.projects,
            "s",
            "forget_memory",
            key.as_object().unwrap(),
            true,
        )
        .unwrap();
    p.invoke(
        "remember",
        json!({"layer":"global","title":"Tools","description":"tooling","body":"Replacement"}),
    )
    .unwrap();
    p.invoke("forget_memory", key).unwrap();
    assert_eq!(
        journal.decide(path, &p.projects, "s", &mut deleted, "undo"),
        Err("conflict")
    );
    assert!(!path.join("memory/global/tools.md").exists());
}
