use super::{PROJECT, Value, json};

pub(super) const BOT: &str = "orbit-releases";
pub(super) const PLUGIN: &str = "2vvizkluv2";

fn listing(id: &str, slug: &str, name: &str, kind: &str, description: &str) -> Value {
    json!({
        "id": id,
        "handle": "kettu",
        "slug": slug,
        "name": name,
        "kind": kind,
        "official": true,
        "version": "1.0.1",
        "description": description,
        "installs": 1120,
        "updatedAt": "2026-10-01T00:00:00Z"
    })
}

pub(super) fn market(action: &str, data: &Value) -> Value {
    let github = listing(
        PLUGIN,
        "github",
        "GitHub",
        "plugin",
        "Connect repositories and review pull requests.",
    );
    let telegram = listing(
        "lbqgphgn6n",
        "telegram",
        "Telegram",
        "plugin",
        "Chat with your bots from Telegram.",
    );
    let skill = listing(
        "rj8au33wwj",
        "review",
        "Code review",
        "skill",
        "Check a change before merging.",
    );
    let workflow = listing(
        "7l4b9n8m6e",
        "release",
        "Release notes",
        "workflow",
        "Summarize changes since the last release.",
    );
    let remote =
        json!({"catalog":"ready","skills":"ready","ownPlugins":"disabled","community":"ready"});
    let community =
        json!({"items":[github,telegram,skill,workflow],"featured":[github,telegram],"total":4});
    match action {
        "nativeext.overview" => json!({"action":action,"localAvailable":true,"nativePlugins":[]}),
        "overview" => json!({
            "action":"overview","generatedAt":0,"cloudEnabled":true,
            "signedIn":false,"remote":remote,"community":community
        }),
        "discover" => json!({"remote":remote}),
        "communityPage" => community,
        "detail" => {
            assert_eq!(data["id"], PLUGIN);
            json!({
                "kind":"community", "id":PLUGIN,
                "detail":{"kind":"community","state":"listed","item":github,
                    "about":"## GitHub\n\nConnect **repositories** to the workspace.\n\n- Read issues\n- Review pull requests",
                    "canPreviewInstall": true,
                    "adds":[{"label":"Tools","items":["List issues","Review changes"]}]}
            })
        }
        "views.list" => {
            json!({"action":"views.list","plugins":[],"badges":{},"pendingProjectAdds":[]})
        }
        "slots.list" => json!({"entries":[]}),
        "images.get" => json!({"found":false}),
        "images.batch" => {
            json!({"results":vec![json!({"found":false}); data["items"].as_array().unwrap().len()]})
        }
        _ => panic!("unexpected market action {action}"),
    }
}

pub(super) fn bots(action: &str, data: &Value) -> Value {
    let releases = json!({
        "id":BOT, "name":"Orbit", "handle":"orbit", "agentId":"codex",
        "description":"Coordinates Orbit releases.",
        "roleMarkdown":"Check builds and draft the release notes.",
        "avatar":{"kind":"preset","preset":"fox","palette":"fox"},
        "roleHash":"a".repeat(64),"model":"gpt-5.2-codex","effort":"medium",
        "status":"idle","chatLevel":"read","memoryCount":3,"todayCount":2,
        "projectGrants":[{"path":PROJECT,"name":"Orbit","level":"read"}],
        "mainSessionId":"release-chat","defaultChatId":"main",
        "chats":[{"id":"main","kind":"main","sessionId":"release-chat",
            "title":"Release checklist","isDefault":true,"level":"read","createdAt":100,"updatedAt":200}]
    });
    match action {
        "list" => {
            assert_eq!(data, &json!({"action":"list"}));
            json!({"bots":[releases,{
                "id":"orbit-writer","name":"Atlas","handle":"atlas","agentId":"codex",
                "status":"paused","paused":true,"description":"Maintains the project handbook."
            }],"requests":[]})
        }
        "agentOptions" => {
            json!({"options":[{"agentId":"codex","models":[{"value":"gpt-5.2-codex","name":"GPT-5.2 Codex"}]}]})
        }
        "listResources" => json!({"targets":[],"sshServers":[],"mcpServers":[]}),
        "listAvatarPacks" => json!({"packs":[]}),
        "show" => json!({"ok":true}),
        "get" => {
            assert_eq!(data["botId"], BOT);
            json!({"bot":releases})
        }
        "chatHistory" => {
            assert_eq!(data["sessionId"], "release-chat");
            json!({"botId":BOT,"sessionId":"release-chat","status":"idle","entries":[
                {"id":"q","kind":"user","text":"Is the release ready?"},
                {"id":"a","kind":"assistant","text":"All builds passed. The release notes are ready for review."}
            ]})
        }
        _ => panic!("unexpected bots action {action}"),
    }
}
