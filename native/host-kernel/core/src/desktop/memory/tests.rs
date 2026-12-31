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
