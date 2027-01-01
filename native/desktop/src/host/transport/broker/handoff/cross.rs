use super::*;
use kettu_host_core::desktop::ssh::workspace::dispatch::Target;

fn connect<'a>(destination: &'a remote::Destination) -> Target<'a> {
    Target {
        host: &destination.host,
        generation: destination.generation,
        platform: destination.platform,
        channel: &destination.channel,
    }
}

fn prompt(data: &Value, title: &str) -> ResultOf<String> {
    let task = data["taskText"].as_str().ok_or("missing_text")?.trim();
    let context = data["contextText"].as_str().unwrap_or("").trim();
    if data["includeContext"] != true || context.is_empty() {
        return Ok(task.to_owned());
    }
    let host = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "This computer".to_owned());
    let clean = |s: &str| {
        s.chars()
            .filter(|c| !c.is_control())
            .take(120)
            .collect::<String>()
    };
    Ok(format!(
        "{task}\n\n---\nShared context from {} ({}):\n{context}",
        clean(&host),
        clean(title)
    ))
}

impl Snapshot {
    fn resolve(
        &self,
        path: &Path,
        hosts: Option<&mut remote::Hosts>,
        host: &str,
    ) -> ResultOf<remote::Destination> {
        if self.info["child"] == true
            || self.info["rewound"] == true
            || !self
                .hosts
                .iter()
                .any(|h| h["hostId"] == host && h["selectable"] == true)
        {
            return Err("operation_restricted");
        }
        hosts.ok_or("conflict")?.handoff_destination(path, host)
    }

    pub(super) fn probe(
        &mut self,
        path: &Path,
        hosts: Option<&mut remote::Hosts>,
        data: &Value,
    ) -> ResultOf<Value> {
        let host = opaque(&data["hostId"])?;
        self.probes.remove(host);
        let destination = self.resolve(path, hosts, host)?;
        let listing = connect(&destination).run(
            "list_targets",
            json!({"host":host}).as_object().ok_or("invalid_request")?,
            opaque(&self.info["id"])?,
            &|| false,
        )?;
        let listed = &listing["targets"][0];
        let projects: Vec<_> = listed["projects"]
            .as_array()
            .ok_or("request_failed")?
            .iter()
            .take(200)
            .map(|p| json!({"name":p["name"],"path":p["path"],"missing":false}))
            .collect();
        let agents: Vec<_> = listed["agents"]
            .as_array()
            .ok_or("request_failed")?
            .iter()
            .filter(|a| a["state"] != "missing")
            .take(100)
            .map(|a| {
                let state = match a["state"].as_str() {
                    Some("unchecked" | "available") => "ready",
                    Some("auth_required") => "needs_sign_in",
                    _ => "failed",
                };
                json!({"id":a["id"],"name":a["name"],"harnessId":a["id"],"harnessName":a["name"],
                    "selectable":state=="ready","state":state})
            })
            .collect();
        let default = agents
            .iter()
            .filter(|a| a["selectable"] == true)
            .min_by_key(|a| a["id"] != self.info["agentId"])
            .map(|a| &a["id"]);
        let reply = json!({"action":"crossHostTarget","hostId":host,"projects":projects,
            "agents":agents,"defaultAgentId":default});
        self.probes
            .insert(host.to_owned(), (destination.generation, reply.clone()));
        Ok(reply)
    }

    pub(super) fn send(
        &self,
        path: &Path,
        hosts: Option<&mut remote::Hosts>,
        data: &Value,
    ) -> ResultOf<Value> {
        let host = opaque(&data["targetHostId"])?;
        let destination = self.resolve(path, hosts, host)?;
        let (_, probe) = self
            .probes
            .get(host)
            .filter(|(generation, _)| *generation == destination.generation)
            .ok_or("conflict")?;
        let host_row = self
            .hosts
            .iter()
            .find(|h| h["hostId"] == host)
            .ok_or("conflict")?;
        let project = data["targetProjectPath"].as_str();
        let project_name = project
            .map(|p| {
                probe["projects"]
                    .as_array()
                    .and_then(|list| {
                        list.iter()
                            .find(|v| v["path"] == p && v["missing"] == false)
                    })
                    .map(|p| &p["name"])
                    .ok_or("operation_restricted")
            })
            .transpose()?;
        let agent = opaque(&data["targetAgentId"])?;
        let target = probe["agents"]
            .as_array()
            .and_then(|list| {
                list.iter()
                    .find(|a| a["id"] == agent && a["selectable"] == true)
            })
            .ok_or("operation_restricted")?;
        let message = prompt(data, self.info["title"].as_str().unwrap_or("Session"))?;
        let created = connect(&destination).delegate(
            opaque(&self.info["id"])?,
            &destination.device,
            &destination.ledger,
            project,
            agent,
            &message,
            data["mode"] == "full-access",
            data["worktree"] == true,
        )?;
        let title = created["title"]
            .as_str()
            .or_else(|| data["taskText"].as_str())
            .unwrap_or("Session")
            .chars()
            .filter(|c| !c.is_control())
            .take(120)
            .collect::<String>();
        let mut reply = json!({"action":"crossHostDelegate","delegationId":created["delegation_id"],
            "targetHostId":host,"targetHostName":host_row["name"],"targetSessionId":created["id"],
            "targetProjectPath":project,"targetProjectName":project_name,"targetAgentId":agent,
            "targetAgentName":target["name"],"targetTitle":title});
        if let Some(error) = created.get("tracking_error") {
            eprintln!("Remote delegation tracking could not be saved");
            reply["trackingError"] = error.clone();
        }
        Ok(reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn context_is_only_sent_when_opted_in() {
        let mut data = json!({"taskText":" work ","contextText":"private"});
        assert_eq!(prompt(&data, "Title").unwrap(), "work");
        data["includeContext"] = json!(true);
        assert!(
            prompt(&data, "Title")
                .unwrap()
                .ends_with("(Title):\nprivate")
        );
    }
}
