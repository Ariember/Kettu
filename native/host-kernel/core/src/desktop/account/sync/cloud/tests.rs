use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};

fn binding() -> Binding {
    let mut prefs = SyncPreferences::desktop_default(false);
    prefs.enabled = true;
    Binding {
        themes: None,
        id: "acct-a".into(),
        expected_generation: None,
        decision: None,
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
    let key = DomainKey::new(&binding().key, "settings").unwrap();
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

    fn get(
        &mut self,
        _domain: &str,
        group: &str,
        generation: u64,
        version: &Version,
    ) -> ResultOf<Vec<u8>> {
        assert_eq!(generation, 5);
        assert_eq!(version.etag, "new");
        DomainKey::new(&binding().key, "settings")?.seal(
            "acct-a",
            group,
            self.payload.as_ref().unwrap(),
        )
    }

    fn put(
        &mut self,
        _domain: &str,
        group: &str,
        generation: u64,
        device: &str,
        etag: Option<&str>,
        bytes: Vec<u8>,
    ) -> ResultOf<Version> {
        assert_eq!(
            (group, generation, device, etag),
            ("general", 5, "this-device", Some("old"))
        );
        self.uploads.push(bytes);
        Ok(Version {
            etag: "pushed".into(),
            revision: 42,
        })
    }

    fn reset(&mut self) -> ResultOf<(u64, u64)> {
        Ok((6, 0))
    }
}

#[test]
fn encrypts_only_selected_settings_and_fences_writes() {
    let mut server = Server::default();
    let binding = binding();
    settings::validate_state(&binding.state).unwrap();
    let local = settings::portable(
        &json!({
            "general":{"sendKey":"mod-enter","sessionTitleConstraints":"private"},
            "thread":{"confirmLinks":false}, "cloud":{"enabled":true}
        }),
        &binding.prefs,
    )
    .unwrap();
    assert_eq!(local, json!({"general.sendKey":"mod-enter"}));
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
    let payload = DomainKey::new(&binding.key, "settings")
        .unwrap()
        .open("acct-a", "general", &mut server.uploads[0])
        .unwrap();
    assert_eq!(
        payload,
        json!({"kind":"settings_group","groupId":"general",
        "fields":{"general.sendKey":{"value":"mod-enter","deviceId":"this-device","lamport":14,"updatedAt":200}}})
    );
}

#[test]
fn authenticates_remote_changes_without_overwriting_concurrent_edits() {
    let mut server = Server {
        payload: Some(json!({"kind":"settings_group","groupId":"general",
        "fields":{"general.sendKey":{"value":"mod-enter","deviceId":"peer","lamport":16,"updatedAt":190}}})),
        ..Default::default()
    };
    let binding = binding();
    let local = json!({"general.sendKey":"enter"});
    let update = settings::exchange(&binding, &local, &mut server, 200, || true).unwrap();
    assert_eq!(update.patch, json!({"general":{"sendKey":"mod-enter"}}));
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
        Err("sync")
    ));
    server.payload.as_mut().unwrap()["fields"]["general.restoreLastSession"] =
        json!({"value":false});
    assert!(matches!(
        settings::exchange(&binding, &local, &mut server, 200, || true),
        Err("sync")
    ));
    assert!(server.uploads.is_empty());
    assert_eq!(binding.state["cursor"], 40);
}

#[test]
fn backup_index_points_to_rollback_compatible_local_settings() {
    let root = tempfile::tempdir().unwrap();
    let local = json!({"general.sendKey":"enter"});
    backup::backup(root.path(), "acct-a", &local, true, 1).unwrap();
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

#[derive(Default)]
struct Vault {
    items: BTreeMap<(String, String), (u64, Vec<u8>)>,
    generation: u64,
    cursor: u64,
    moved: bool,
}

impl Backend for Vault {
    fn status(&mut self) -> ResultOf<Value> {
        Ok(
            json!({"enabled":true,"vaultGeneration":self.generation, "cursor":self.cursor, "usedBytes":self.items.len()}),
        )
    }

    fn list(&mut self, since: u64) -> ResultOf<Value> {
        let items: Vec<_> = self
            .items
            .iter()
            .filter(|(_, (revision, _))| *revision > since)
            .map(|((domain, name), (revision, _))| {
                json!({"domain":domain,"itemId":name,
                "schemaVersion":1,"deleted":false,"revision":revision,"etag":revision.to_string()})
            })
            .collect();
        let list =
            json!({"items":items,"vaultGeneration":self.generation,"nextCursor":self.cursor});
        if self.moved {
            self.generation += 1;
        }
        Ok(list)
    }

    fn get(
        &mut self,
        domain: &str,
        group: &str,
        generation: u64,
        version: &Version,
    ) -> ResultOf<Vec<u8>> {
        assert_eq!(generation, self.generation);
        let (revision, bytes) = &self.items[&(domain.into(), group.into())];
        assert_eq!(version.revision, *revision);
        Ok(bytes.clone())
    }

    fn put(
        &mut self,
        domain: &str,
        group: &str,
        generation: u64,
        device: &str,
        etag: Option<&str>,
        bytes: Vec<u8>,
    ) -> ResultOf<Version> {
        assert_eq!(generation, self.generation);
        assert!(!device.is_empty());
        let name = (domain.into(), group.into());
        assert_eq!(
            self.items.get(&name).map(|(r, _)| r.to_string()),
            etag.map(str::to_owned)
        );
        self.cursor += 1;
        self.items.insert(name, (self.cursor, bytes));
        Ok(Version {
            etag: self.cursor.to_string(),
            revision: self.cursor,
        })
    }

    fn reset(&mut self) -> ResultOf<(u64, u64)> {
        self.items.clear();
        self.generation += 1;
        self.cursor = 0;
        Ok((self.generation, 0))
    }
}

#[test]
fn initializes_only_a_stable_empty_vault_and_recovers_only_an_authenticated_key() {
    let mut remote = Vault {
        generation: 7,
        moved: true,
        ..Default::default()
    };
    assert_eq!(bootstrap::empty_vault(&mut remote), Err("generation"));
    remote.moved = false;
    assert_eq!(bootstrap::empty_vault(&mut remote), Ok(8));
    let b = binding();
    let key = DomainKey::new(&b.key, "settings").unwrap();
    let bytes = key
        .seal(&b.id, "general", &json!({"kind":"settings_group"}))
        .unwrap();
    remote
        .put("settings", "general", 8, "peer", None, bytes)
        .unwrap();
    assert_eq!(bootstrap::empty_vault(&mut remote), Err("vault-not-empty"));
    assert_eq!(bootstrap::verify(&mut remote, &b), Ok(8));
    let code = bootstrap::encode(&b.key).unwrap();
    assert_eq!(
        bootstrap::recovery(code.as_str().unwrap())
            .unwrap()
            .as_bytes(),
        b.key.as_bytes()
    );
    assert!(bootstrap::recovery(&format!("{}A", code.as_str().unwrap())).is_err());
    let mut wrong = binding();
    wrong.key = SecretBytes::new(vec![37; 32]);
    assert_eq!(bootstrap::verify(&mut remote, &wrong), Err("key"));
    assert!(validate_target("settings", "../other").is_err());
}

#[test]
#[cfg(windows)]
fn private_first_use_writes_never_replace_key_or_device() {
    let root = tempfile::tempdir().unwrap();
    let profile = root.path();
    let key = binding().key;
    bootstrap::install(profile, "acct-a", &key, &SystemCredentialCipher).unwrap();
    assert!(
        bootstrap::install(
            profile,
            "acct-a",
            &SecretBytes::new(vec![49; 32]),
            &SystemCredentialCipher
        )
        .is_err()
    );
    assert_eq!(
        vault::sync_key(profile, "acct-a", &SystemCredentialCipher)
            .unwrap()
            .as_bytes(),
        key.as_bytes()
    );
    let device = bootstrap::device(profile).unwrap();
    assert_eq!(bootstrap::device(profile).unwrap(), device);
    assert_eq!(store::read_device_id(profile).unwrap(), Some(device));
}

#[test]
fn color_themes_sync_only_when_granted_and_never_replace_an_existing_file() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let file = json!({"kettuTheme":1,"name":"Meadow","light":{"colors":{}},"dark":{"colors":{}}});
    fs::create_dir(a.path().join("themes")).unwrap();
    fs::write(a.path().join("themes/meadow.json"), file.to_string()).unwrap();
    let mut remote = Vault {
        generation: 1,
        ..Default::default()
    };
    let mut sender = binding();
    sender.state = read_state(a.path(), &sender.id).unwrap();
    let local = json!({});
    let skipped = settings::exchange(&sender, &local, &mut remote, 100, || true).unwrap();
    assert_eq!(skipped.pushed, 0);
    sender.prefs.collections.insert("themes".into(), true);
    sender.themes = Some(themes::scan(a.path()).unwrap());
    let sent = settings::exchange(&sender, &local, &mut remote, 101, || true).unwrap();
    assert_eq!(sent.pushed, 1);
    assert!(
        remote
            .items
            .contains_key(&("themes".into(), "meadow".into()))
    );
    let mut peer = binding();
    peer.prefs.collections.insert("themes".into(), true);
    peer.state = read_state(b.path(), &peer.id).unwrap();
    peer.themes = Some(themes::scan(b.path()).unwrap());
    let got = settings::exchange(&peer, &local, &mut remote, 102, || true).unwrap();
    assert_eq!(got.pulled, 1);
    settings::validate_state(&got.state).unwrap();
    assert_eq!(
        themes::install(b.path(), &peer, &got.state, || false),
        Err("conflict")
    );
    assert!(!b.path().join("themes").exists());
    themes::install(b.path(), &peer, &got.state, || true).unwrap();
    assert_eq!(
        themes::scan(b.path()).unwrap(),
        *sender.themes.as_ref().unwrap()
    );
    assert_eq!(
        themes::install(b.path(), &peer, &got.state, || true),
        Err("conflict")
    );
    let mut changed = file.clone();
    changed["name"] = json!("Another");
    fs::write(b.path().join("themes/meadow.json"), changed.to_string()).unwrap();
    peer.themes = Some(themes::scan(b.path()).unwrap());
    assert!(matches!(
        settings::exchange(&peer, &local, &mut remote, 103, || true),
        Err("conflict")
    ));
    assert_eq!(
        fs::read_to_string(b.path().join("themes/meadow.json")).unwrap(),
        changed.to_string()
    );
    changed["unknown"] = json!("do not upload");
    fs::write(b.path().join("themes/meadow.json"), changed.to_string()).unwrap();
    assert!(themes::scan(b.path()).is_err());
    assert!(!themes::valid_id("con"));
    assert!(!themes::valid_id("../meadow"));
}

#[test]
fn color_packages_and_tweaks_round_trip_with_the_original_wire_ids() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let dir = a.path().join("themes/fern");
    let tweak = a.path().join("theme-tweaks/kettu");
    fs::create_dir_all(&dir).unwrap();
    fs::create_dir_all(&tweak).unwrap();
    let file = json!({"kettuTheme":2,"name":"Fern","dark":{"colors":{"bg-app":"#10141c"}}});
    let patch = json!({"version":1,"light":{"colors":{"text-primary":"#141820"}}});
    fs::write(dir.join("theme.json"), file.to_string()).unwrap();
    fs::write(tweak.join("tweak.json"), patch.to_string()).unwrap();
    let mut sender = binding();
    sender.state = read_state(a.path(), &sender.id).unwrap();
    sender.prefs.collections.insert("themes".into(), true);
    sender.themes = Some(themes::scan(a.path()).unwrap());
    let mut remote = Vault {
        generation: 3,
        ..Default::default()
    };
    let local = json!({});
    let sent = settings::exchange(&sender, &local, &mut remote, 100, || true).unwrap();
    assert_eq!(sent.pushed, 2);
    assert!(
        remote
            .items
            .contains_key(&("themes".into(), "_e1_tweak_3akettu".into()))
    );
    assert_eq!(
        sent.state["items"]["themes\0tweak:kettu"]["record"]["value"],
        json!({"kind":"tweak","themeId":"kettu","tweak":patch})
    );
    settings::validate_state(&sent.state).unwrap();
    let mut peer = binding();
    peer.prefs.collections.insert("themes".into(), true);
    peer.themes = Some(themes::scan(b.path()).unwrap());
    peer.state = read_state(b.path(), &peer.id).unwrap();
    let got = settings::exchange(&peer, &local, &mut remote, 102, || true).unwrap();
    assert_eq!(got.pulled, 2);
    themes::install(b.path(), &peer, &got.state, || true).unwrap();
    assert_eq!(
        themes::scan(b.path()).unwrap(),
        *sender.themes.as_ref().unwrap()
    );
    assert!(b.path().join("themes/fern.json").is_file());
    assert!(b.path().join("theme-tweaks/kettu/tweak.json").is_file());
    assert!(themes::logical("_e1_tweak_3a../secret").is_err());
    assert!(themes::logical("_e1_tweak_3acon").is_err());
    fs::write(a.path().join("themes/fern.json"), file.to_string()).unwrap();
    assert_eq!(themes::scan(a.path()), Err("conflict"));
    fs::write(b.path().join("theme-tweaks/kettu/custom.css"), "x").unwrap();
    assert!(!offers_themes(b.path()));
}

#[cfg(windows)]
#[test]
fn fresh_dialog_prepares_exactly_the_available_default_domains() {
    let root = tempfile::tempdir().unwrap();
    let profile = root.path();
    let raw = json!({"version":1,"cloud":{"enabled":true},"proxy":{"mode":"off"}});
    fs::write(profile.join("settings.json"), raw.to_string()).unwrap();
    let (_, settings) = crate::desktop::settings::load_settings(profile, false, None).unwrap();
    fs::create_dir(profile.join("remote")).unwrap();
    let encrypted = SystemCredentialCipher
        .encrypt(b"synthetic-refresh")
        .unwrap();
    fs::write(store::account_file(profile),json!({
        "version":1,"profile":{"id":"acct-a","email":"test@example.invalid","name":null,"avatarUrl":null},
        "subscription":"active","token":STANDARD.encode(encrypted),"encrypted":true,"plainText":false
    }).to_string()).unwrap();
    let request = |status: &Value| {
        json!({"action":"syncEnableFresh","confirmed":true,
        "revision":status["revision"], "starter":{"settings":true,"clientPrefs":true,"themes":status["freshThemes"]}})
    };
    let status = service(profile, &raw, &json!({"action":"syncStatus"})).unwrap();
    assert_eq!(status["freshThemes"], true);
    let mut task = Task::prepare(profile, &raw, &settings, Some(&request(&status))).unwrap();
    let binding = task.sync.as_mut().unwrap();
    assert!(binding.prefs.settings && binding.prefs.client_prefs);
    assert!(binding.themes.is_some());
    binding.device = "device".into();
    let mut vault = Vault {
        generation: 1,
        ..Default::default()
    };
    let first = settings::exchange(binding, &task.local, &mut vault, 100, || true).unwrap();
    assert_eq!(first.pushed, 5);
    assert!(first.review.is_none());
    let dir = profile.join("themes/fern");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("custom.css"), "x").unwrap();
    let mut session = Session::default();
    assert!(matches!(
        task.execute(&mut session, &AtomicBool::new(false)),
        Err("sync")
    ));
    assert!(session.0.is_none());
    assert!(
        inspect_sync_key_readonly(profile, "acct-a", &SystemCredentialCipher)
            == SyncKeyInspection::Missing
    );
    let status = service(profile, &raw, &json!({"action":"syncStatus"})).unwrap();
    assert_eq!(status["freshThemes"], false);
    let task = Task::prepare(profile, &raw, &settings, Some(&request(&status))).unwrap();
    let binding = task.sync.unwrap();
    assert!(binding.prefs.settings && binding.prefs.client_prefs);
    assert!(binding.themes.is_none());
    assert!(binding.prefs.collections.is_empty());
    assert!(task.local.get("appearance.colorTheme").is_none());
}

#[test]
fn default_starter_and_optional_settings_round_trip_with_conditional_versions() {
    let root = tempfile::tempdir().unwrap();
    let (_, settings) = crate::desktop::settings::load_settings(root.path(), false, None).unwrap();
    let mut b = binding();
    b.state = read_state(root.path(), &b.id).unwrap();
    b.prefs.client_prefs = true;
    b.prefs.collections.insert("themes".into(), true);
    assert!(eligible(root.path(), &b.prefs));
    let local = settings::portable(&settings, &b.prefs).unwrap();
    let mut remote = Vault {
        generation: 7,
        ..Default::default()
    };
    let result = settings::exchange(&b, &local, &mut remote, 100, || true).unwrap();
    assert_eq!(result.pushed, 5);
    assert!(result.patch.is_null());
    assert!(result.review.is_none());
    assert!(
        remote
            .items
            .contains_key(&(client::DOMAIN.into(), client::WIRE.into()))
    );
    b.state = result.state;
    settings::validate_state(&b.state).unwrap();
    let result = settings::exchange(&b, &local, &mut remote, 110, || true).unwrap();
    assert_eq!(result.pushed, 0);
    assert_eq!(result.pulled, 0);
    b.state = result.state;
    b.prefs.usage = true;
    b.prefs.layout = true;
    b.prefs.terminal = true;
    let local = settings::portable(&settings, &b.prefs).unwrap();
    let result = settings::exchange(&b, &local, &mut remote, 120, || true).unwrap();
    assert_eq!(result.pushed, 4);
    assert!(result.patch.is_null());
    assert_eq!(
        result.state["settingsGroups"]["terminal"]["fields"]["terminal.fontSize"]["value"],
        settings["terminal"]["fontSize"]
    );
    assert!(
        result.state["settingsGroups"]["general"]["fields"]
            .get("general.restoreLastSession")
            .is_none()
    );
}

#[test]
fn conflicting_changes_use_three_way_merge_and_require_fresh_client_approval() {
    let mut clock = merge::Clock {
        value: 7,
        now: 100,
        device: "device",
    };
    let result = clock.merge(
        &json!({"appearance.sidebarHidden":["a","local"], "appearance.theme":"dark"}),
        &json!({"appearance.sidebarHidden":{"value":["a","b"]},"appearance.theme":{"value":"system"}}),
        &json!({"appearance.sidebarHidden":{"value":["a","b","remote"],"lamport":20,"deviceId":"peer"},
            "appearance.theme":{"value":"light","lamport":23,"deviceId":"peer"}}),
    ).unwrap();
    assert_eq!(
        result["appearance.sidebarHidden"]["value"],
        json!(["a", "remote", "local"])
    );
    assert_eq!(result["appearance.theme"]["value"], "light");
    let root = tempfile::tempdir().unwrap();
    let mut b = binding();
    b.state = read_state(root.path(), &b.id).unwrap();
    b.prefs.settings = false;
    b.prefs.client_prefs = true;
    let mut remote = Vault {
        generation: 1,
        ..Default::default()
    };
    let peer = json!({"general.language":"zh-CN"});
    let mine = json!({"general.language":"en"});
    settings::exchange(&b, &peer, &mut remote, 100, || true).unwrap();
    let conflict = settings::exchange(&b, &mine, &mut remote, 101, || true).unwrap();
    let (fingerprint, summary) = conflict.review.unwrap();
    assert_eq!(
        summary,
        json!({"fields":["general.language"],"usage":false,"clientOnly":true})
    );
    assert_eq!(conflict.pushed, 0);
    b.decision = Some((fingerprint, false));
    assert!(matches!(
        settings::exchange(
            &b,
            &json!({"general.language":"system"}),
            &mut remote,
            102,
            || true
        ),
        Err("conflict")
    ));
    let accepted = settings::exchange(&b, &mine, &mut remote, 103, || true).unwrap();
    assert_eq!(accepted.patch, json!({"general":{"language":"zh-CN"}}));
    assert_eq!(accepted.pushed, 0);
}

#[test]
fn rotation_preserves_ten_usable_points_and_rejects_a_stale_selection() {
    let root = tempfile::tempdir().unwrap();
    let profile = root.path();
    for i in 0..SYNC_MAX_BACKUPS {
        backup::backup(
            profile,
            "acct-a",
            &json!({"appearance.textSize":i}),
            true,
            1,
        )
        .unwrap();
    }
    let LocalMetaResult::Ok(meta) = inspect_local_meta_readonly(profile, "acct-a") else {
        panic!()
    };
    issue_sync_snapshot(
        profile,
        true,
        Some("acct-a".into()),
        "ready",
        true,
        None,
        Some(&meta),
        None,
        None,
        false,
    );
    assert_eq!(
        backup::read(profile, "acct-a", 9).unwrap(),
        json!({"appearance.textSize":0})
    );
    backup::backup(
        profile,
        "acct-a",
        &json!({"appearance.textSize":12}),
        true,
        1,
    )
    .unwrap();
    assert!(matches!(backup::read(profile, "acct-a", 9), Err(CONFLICT)));
    let LocalMetaResult::Ok(after) = inspect_local_meta_readonly(profile, "acct-a") else {
        panic!()
    };
    assert_eq!(after.backups.len(), 10);
    assert_eq!(after.backups[9].id, meta.backups[8].id);
    let dir = sync_account_data_dir(profile, "acct-a").join("backups");
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 11);
    assert!(!dir.join(format!("{}.json", meta.backups[9].id)).exists());
}

#[test]
fn compatibility_copy_never_reverts_newer_desktop_choices() {
    let current = json!({"general.runningSend.choice":"quickReply","appearance.appIcon.choice":"curled-warm"});
    let mut both = current.clone();
    both["general.runningSend"] = json!("queue");
    both["appearance.appIcon"] = json!("kettu");
    assert!(settings::patch(&current, &both).unwrap().is_null());
    both["general.runningSend.choice"] = json!("steer");
    assert_eq!(
        settings::patch(&current, &both).unwrap(),
        json!({"general":{"runningSend":"steer"}})
    );
}

#[cfg(windows)]
#[test]
fn unsupported_collections_report_an_error_and_can_be_disabled_offline() {
    let root = tempfile::tempdir().unwrap();
    let profile = root.path();
    let mut raw = json!({"version":1,"cloud":{"enabled":true}});
    let (_, mut settings) = crate::desktop::settings::load_settings(profile, false, None).unwrap();
    fs::create_dir(profile.join("remote")).unwrap();
    fs::write(store::account_file(profile),json!({
        "version":1,"profile":{"id":"acct-a","email":"test@example.invalid","name":null,"avatarUrl":null},
        "subscription":"active","token":"synthetic","encrypted":false,"plainText":true
    }).to_string()).unwrap();
    let mut b = binding();
    b.prefs.collections.insert("workflows".into(), true);
    b.state["items"]["workflows\0local"] = json!({"pendingUpload":true});
    bootstrap::install(profile, &b.id, &b.key, &SystemCredentialCipher).unwrap();
    let dir = sync_account_data_dir(profile, &b.id);
    ensure_private_dir(profile, &dir).unwrap();
    let path = dir.join("state.json");
    fs::write(&path, b.state.to_string()).unwrap();
    save_local_grant(
        &sync_preferences_file(profile, &b.id),
        &SystemCredentialCipher,
        &b.id,
        &b.prefs.to_json(),
    )
    .unwrap();
    assert!(!handles_sync(profile, &raw));
    let status = service(profile, &raw, &json!({"action":"syncStatus"})).unwrap();
    assert_eq!(status["state"], "error");
    assert_eq!(status["problem"], "sync");
    let notice = failure_snapshot(profile, &raw, "network").unwrap();
    assert_eq!(notice["problem"], "network");
    b.prefs.enabled = false;
    let request = json!({"action":"syncConfigure","confirmed":true,"preferences":b.prefs.to_json(),"revision":notice["revision"]});
    let task = Task::prepare(profile, &raw, &settings, Some(&request)).unwrap();
    let mut session = Session::default();
    let outcome = task
        .run(&mut session, Arc::new(AtomicBool::new(false)))
        .commit(&mut raw, &mut settings, false, None)
        .unwrap();
    assert!(session.0.is_none());
    assert_eq!(outcome.response["preferences"]["enabled"], false);
    assert_eq!(fs::read_to_string(path).unwrap(), b.state.to_string());
    assert!(handles_sync(profile, &raw));
}

#[cfg(windows)]
#[test]
fn offline_restore_uses_a_revision_bound_snapshot_and_keeps_a_new_rollback_point() {
    let root = tempfile::tempdir().unwrap();
    let profile = root.path();
    let mut raw = json!({"version":1,"cloud":{"enabled":true}});
    fs::write(profile.join("settings.json"), raw.to_string()).unwrap();
    let (_, mut settings) = crate::desktop::settings::load_settings(profile, false, None).unwrap();
    fs::create_dir(profile.join("remote")).unwrap();
    fs::write(store::account_file(profile),json!({
        "version":1,"profile":{"id":"acct-a","email":"test@example.invalid","name":null,"avatarUrl":null},
        "subscription":"active","token":"synthetic","encrypted":false,"plainText":true
    }).to_string()).unwrap();
    bootstrap::install(profile, "acct-a", &binding().key, &SystemCredentialCipher).unwrap();
    backup::backup(
        profile,
        "acct-a",
        &json!({"general.sendKey":"mod-enter","general.restoreLastSession":false}),
        false,
        1,
    )
    .unwrap();
    let status = service(profile, &raw, &json!({"action":"syncStatus"})).unwrap();
    assert_eq!(status["state"], "ready");
    let request =
        json!({"action":"syncRollback","confirmed":true,"revision":status["revision"],"backup":0});
    let task = Task::prepare(profile, &raw, &settings, Some(&request)).unwrap();
    let mut session = Session::default();
    let outcome = task
        .run(&mut session, Arc::new(AtomicBool::new(false)))
        .commit(&mut raw, &mut settings, false, None)
        .unwrap();
    assert!(session.0.is_none());
    assert_eq!(outcome.response["rolledBack"], true);
    assert_eq!(outcome.response["backupCount"], 2);
    assert_eq!(settings["general"]["sendKey"], "mod-enter");
    assert_eq!(settings["general"]["restoreLastSession"], true);
    assert!(matches!(
        Task::prepare(profile, &raw, &settings, Some(&request)),
        Err(CONFLICT)
    ));
}

#[test]
fn cloud_off_sign_out_task_removes_account_offline_and_vault_reset_validates_status() {
    let root = tempfile::tempdir().unwrap();
    let profile = root.path();
    let mut raw = json!({"version":1,"cloud":{"enabled":false}});
    fs::write(profile.join("settings.json"), raw.to_string()).unwrap();
    let (_, mut settings) = crate::desktop::settings::load_settings(profile, false, None).unwrap();
    fs::create_dir(profile.join("remote")).unwrap();
    fs::write(
        store::account_file(profile),
        json!({
            "version":1,
            "profile":{"id":"acct-signout","email":"out@example.invalid","name":null,"avatarUrl":null},
            "subscription":"active",
            "token":"synthetic",
            "encrypted":false,
            "plainText":true
        })
        .to_string(),
    )
    .unwrap();

    let task = Task::prepare(
        profile,
        &raw,
        &settings,
        Some(&json!({"action":"sign-out"})),
    )
    .unwrap();
    let mut session = Session::default();
    let outcome = task
        .run(&mut session, Arc::new(AtomicBool::new(false)))
        .commit(&mut raw, &mut settings, false, None)
        .unwrap();
    assert!(session.0.is_none());
    assert!(outcome.signed_out);
    assert_eq!(outcome.response["account"]["state"], "signed-out");
    assert_eq!(outcome.response["problem"], "revoke");
    assert!(!store::account_file(profile).exists());

    // Remote reset status validation enforces pro/enabled and positive vault generation.
    assert_eq!(
        validate_remote_reset_status(
            &json!({"enabled":false,"vaultGeneration":1,"cursor":0,"usedBytes":0})
        ),
        Err(OPERATION_RESTRICTED)
    );
    assert_eq!(
        validate_remote_reset_status(
            &json!({"enabled":true,"proRequired":true,"vaultGeneration":1,"cursor":0,"usedBytes":0})
        ),
        Err(OPERATION_RESTRICTED)
    );
    assert_eq!(
        validate_remote_reset_status(
            &json!({"enabled":true,"vaultGeneration":0,"cursor":0,"usedBytes":0})
        ),
        Err(REQUEST_FAILED)
    );
    assert_eq!(
        validate_remote_reset_status(
            &json!({"enabled":true,"vaultGeneration":3,"cursor":12,"usedBytes":512,"itemCount":4})
        ),
        Ok((3, 12, 512, Some(4)))
    );
}

#[cfg(windows)]
#[test]
fn remote_enabled_does_not_block_official_cloud_sync_or_reset_prepare() {
    let root = tempfile::tempdir().unwrap();
    let profile = root.path();
    let raw = json!({"version":1,"cloud":{"enabled":true},"remote":{"enabled":true},"hosting":{"enabled":true}});
    fs::write(profile.join("settings.json"), raw.to_string()).unwrap();
    let (_, settings) = crate::desktop::settings::load_settings(profile, false, None).unwrap();
    fs::create_dir(profile.join("remote")).unwrap();
    let encrypted = SystemCredentialCipher
        .encrypt(b"synthetic-refresh")
        .unwrap();
    fs::write(
        store::account_file(profile),
        json!({
            "version":1,
            "profile":{"id":"acct-rem","email":"rem@example.invalid","name":null,"avatarUrl":null},
            "subscription":"active",
            "token":STANDARD.encode(encrypted),
            "encrypted":true,
            "plainText":false
        })
        .to_string(),
    )
    .unwrap();
    bootstrap::install(profile, "acct-rem", &binding().key, &SystemCredentialCipher).unwrap();
    assert!(handles_sync(profile, &raw));
    let status = service(profile, &raw, &json!({"action":"syncStatus"})).unwrap();
    assert_eq!(status["state"], "ready");
    let rev = status["revision"].as_u64().unwrap();

    // syncResetVault without a prior syncResetReview fails closed with conflict.
    assert!(matches!(
        Task::prepare(
            profile,
            &raw,
            &settings,
            Some(&json!({"action":"syncResetVault","confirmed":true,"revision":rev})),
        ),
        Err(CONFLICT)
    ));
    // syncResetReview prepares cleanly even when remote/hosting are enabled.
    assert!(
        Task::prepare(
            profile,
            &raw,
            &settings,
            Some(&json!({"action":"syncResetReview","confirmed":true,"revision":rev})),
        )
        .is_ok()
    );
}
