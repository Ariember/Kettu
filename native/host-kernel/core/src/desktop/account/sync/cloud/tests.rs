use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};

fn binding() -> Binding {
    let mut prefs = SyncPreferences::desktop_default(false);
    prefs.enabled = true;
    Binding {
        id: "acct-a".into(),
        device: "this-device".into(),
        key: SecretBytes::new(vec![34; 32]),
        prefs,
        state: json!({
            "version":1, "vaultGeneration": 5, "cursor":40, "lamport":13, "lastSyncAt":100,
            "settingsGroups":{"general":{
                "etag":"old", "revision":40,"fields":{
                    "general.sendKey":{"value":"enter","lamport":13,"deviceId":"peer","updatedAt":100}
                }
            }},
            "items":{}, "stagedExecutables":{}, "conflicts":[]
        }),
    }
}

#[test]
fn opens_node_envelope_and_checks_every_binding() {
    let key = SettingsKey::new(&binding().key).unwrap();
    // Fixture from Node's hkdfSync + aes-256-gcm with an all-07 test IV.
    let mut bytes = STANDARD
        .decode("S1RTWQEABwcHBwcHBwcHBwcHx91fib4aLnza1MIXBmlQ5QyFxqL5vZ7QwrZsp153pHekGvSrvQ==")
        .unwrap();
    assert_eq!(
        key.open("acct-a", "general", &mut bytes.clone()).unwrap(),
        json!({"groupId":"general"})
    );
    assert_eq!(
        key.open("acct-b", "general", &mut bytes.clone()),
        Err("key")
    );
    assert_eq!(key.open("acct-a", "thread", &mut bytes.clone()), Err("key"));
    bytes[22] ^= 1;
    assert_eq!(key.open("acct-a", "general", &mut bytes), Err("key"));
    assert_eq!(key.open("acct-a", "general", &mut bytes[..16]), Err("key"));
}

#[derive(Default)]
struct Server {
    payload: Option<Value>,
    uploads: Vec<Vec<u8>>,
    wrong_generation: bool,
}

impl Backend for Server {
    fn status(&mut self) -> ResultOf<Value> {
        Ok(json!({"enabled":true,"vaultGeneration":if self.wrong_generation {6} else {5}}))
    }

    fn list(&mut self, since: u64) -> ResultOf<Value> {
        assert!(!self.wrong_generation);
        assert_eq!(since, 40);
        let items = if self.payload.is_some() {
            json!([{"domain":"settings","itemId":"general","schemaVersion":1,"deleted":false,"etag":"new","revision":41}])
        } else {
            json!([])
        };
        Ok(json!({"vaultGeneration":5,"nextCursor":41,"items":items}))
    }

    fn get(&mut self, group: &str, generation: u64, version: &Version) -> ResultOf<Vec<u8>> {
        assert_eq!(generation, 5);
        assert_eq!(version.etag, "new");
        SettingsKey::new(&binding().key)?.seal("acct-a", group, self.payload.as_ref().unwrap())
    }

    fn put(
        &mut self,
        group: &str,
        generation: u64,
        device: &str,
        etag: &str,
        bytes: Vec<u8>,
    ) -> ResultOf<Version> {
        assert_eq!(
            (group, generation, device, etag),
            ("general", 5, "this-device", "old")
        );
        self.uploads.push(bytes);
        Ok(Version {
            etag: "pushed".into(),
            revision: 42,
        })
    }
}

#[test]
fn encrypts_only_selected_settings_and_fences_writes() {
    let mut server = Server::default();
    let binding = binding();
    settings::validate_state(&binding.state).unwrap();
    let local = settings::portable(&json!({
        "general":{"sendKey":"modEnter","sessionTitleConstraints":"private"},
        "thread":{"confirmLinks":false}, "cloud":{"enabled":true}
    }))
    .unwrap();
    assert_eq!(local, json!({"general.sendKey":"modEnter"}));
    assert!(matches!(
        settings::exchange(&binding, &local, &mut server, 200, || false),
        Err("account")
    ));
    server.wrong_generation = true;
    assert!(matches!(
        settings::exchange(&binding, &local, &mut server, 200, || true),
        Err("generation")
    ));
    assert!(server.uploads.is_empty());
    server.wrong_generation = false;
    let update = settings::exchange(&binding, &local, &mut server, 200, || true).unwrap();
    assert_eq!(update.pushed, 1);
    assert_eq!(update.pulled, 0);
    assert!(update.patch.is_null());
    assert_eq!(
        update.state["settingsGroups"]["general"]["base"]["etag"],
        "pushed"
    );
    let payload = SettingsKey::new(&binding.key)
        .unwrap()
        .open("acct-a", "general", &mut server.uploads[0])
        .unwrap();
    assert_eq!(
        payload,
        json!({"kind":"settings_group","groupId":"general",
        "fields":{"general.sendKey":{"value":"modEnter","deviceId":"this-device","lamport":14,"updatedAt":200}}})
    );
}

#[test]
fn authenticates_remote_changes_without_overwriting_concurrent_edits() {
    let mut server = Server {
        payload: Some(json!({"kind":"settings_group","groupId":"general",
        "fields":{"general.sendKey":{"value":"modEnter","deviceId":"peer","lamport":16,"updatedAt":190}}})),
        ..Default::default()
    };
    let binding = binding();
    let local = json!({"general.sendKey":"enter"});
    let update = settings::exchange(&binding, &local, &mut server, 200, || true).unwrap();
    assert_eq!(update.patch, json!({"general":{"sendKey":"modEnter"}}));
    assert_eq!(update.state["lamport"], 16);
    assert_eq!(update.state["cursor"], 41);
    assert_eq!(update.state["settingsGroups"]["general"]["etag"], "new");
    assert_eq!(
        update.state["settingsGroups"]["general"]["fields"]["general.sendKey"]["deviceId"],
        "peer"
    );
    assert!(matches!(
        settings::exchange(
            &binding,
            &json!({"general.sendKey":"another"}),
            &mut server,
            200,
            || true
        ),
        Err(NEEDS_HOST)
    ));
    server.payload.as_mut().unwrap()["fields"]["general.restoreLastSession"] =
        json!({"value":false});
    assert!(matches!(
        settings::exchange(&binding, &local, &mut server, 200, || true),
        Err(NEEDS_HOST)
    ));
    assert!(server.uploads.is_empty());
    assert_eq!(binding.state["cursor"], 40);
}

#[test]
fn backup_index_points_to_rollback_compatible_local_settings() {
    let root = tempfile::tempdir().unwrap();
    let local = json!({"general.sendKey":"enter"});
    settings::backup(root.path(), "acct-a", &local, true, 1).unwrap();
    let LocalMetaResult::Ok(meta) = inspect_local_meta_readonly(root.path(), "acct-a") else {
        panic!("metadata invalid")
    };
    let path = sync_account_data_dir(root.path(), "acct-a")
        .join("backups")
        .join(format!("{}.json", meta.backups[0].id));
    let saved: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(saved["state"]["settings"], local);
    assert_eq!(saved["snapshot"]["sizeBytes"], meta.backups[0].size_bytes);
}
