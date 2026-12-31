//! Three-way merge for the typed desktop preference allowlist.
use super::*;

fn entries(key: &str) -> bool {
    matches!(
        key,
        "appearance.sidebarHidden"
            | "notifications.sounds"
            | "usage.indicators"
            | "appearance.themeMix"
    )
}

fn combine(key: &str, base: &Value, local: &Value, remote: &Value, later: bool) -> ResultOf<Value> {
    if matches!(key, "appearance.sidebarHidden" | "usage.indicators") {
        let empty = Vec::new();
        let base = base.as_array().unwrap_or(&empty);
        let mine = local.as_array().ok_or("sync")?;
        let theirs = remote.as_array().ok_or("sync")?;
        let (first, last) = if later {
            (mine, theirs)
        } else {
            (theirs, mine)
        };
        let mut result = Vec::new();
        for value in first.iter().chain(last) {
            if !result.contains(value)
                && (!base.contains(value) || (mine.contains(value) && theirs.contains(value)))
            {
                result.push(value.clone());
            }
        }
        if key == "usage.indicators" {
            result.sort_by_key(|v| {
                ["context", "quota", "reset", "cacheHit"]
                    .iter()
                    .position(|s| v == *s)
            });
        }
        return Ok(Value::Array(result));
    }
    let mine = local.as_object().ok_or("sync")?;
    let theirs = remote.as_object().ok_or("sync")?;
    let mut result = Map::new();
    for name in mine.keys().chain(theirs.keys()) {
        let before = base.get(name);
        let local = mine.get(name);
        let remote = theirs.get(name);
        let chosen = if local == before || local == remote {
            remote
        } else if remote == before {
            local
        } else if later {
            local.or(remote)
        } else {
            remote.or(local)
        };
        if let Some(value) = chosen {
            result.insert(name.clone(), value.clone());
        }
    }
    Ok(Value::Object(result))
}

pub(super) struct Clock<'a> {
    pub value: u64,
    pub now: u64,
    pub device: &'a str,
}

impl Clock<'_> {
    pub fn tick(&mut self) -> ResultOf<u64> {
        if self.value >= store::MAX_SAFE_INTEGER {
            return Err("sync");
        }
        self.value += 1;
        Ok(self.value)
    }

    fn record(&mut self, key: &str, value: &Value) -> ResultOf<Value> {
        let mut record = json!({"value":value, "deviceId":self.device, "updatedAt":self.now, "lamport":self.tick()?});
        if entries(key) {
            record["merges"] = json!(true);
        }
        Ok(record)
    }

    pub fn merge(&mut self, local: &Value, prior: &Value, remote: &Value) -> ResultOf<Value> {
        let mut fields = remote.clone();
        for (key, value) in local.as_object().ok_or("storage")? {
            let before = &prior[key];
            let peer = &remote[key];
            if !peer.is_null()
                && (peer["value"] == *value || before.is_null() || before["value"] == *value)
            {
                continue;
            }
            let mine = self.record(key, value)?;
            if peer.is_null() || peer["value"] == before["value"] {
                fields[key] = mine;
                continue;
            }
            let later = (mine["lamport"].as_u64(), mine["deviceId"].as_str())
                > (peer["lamport"].as_u64(), peer["deviceId"].as_str());
            if entries(key) {
                let joined = combine(key, &before["value"], value, &peer["value"], later)?;
                if joined != peer["value"] {
                    self.value = self
                        .value
                        .max(json_safe_u64(&peer["lamport"]).ok_or("sync")?);
                    fields[key] = self.record(key, &joined)?;
                }
            } else if later {
                fields[key] = mine;
            }
        }
        for record in remote.as_object().ok_or("sync")?.values() {
            self.value = self
                .value
                .max(json_safe_u64(&record["lamport"]).ok_or("sync")?);
        }
        Ok(fields)
    }
}
