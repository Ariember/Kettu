//! Remote mutations use the bound row's active project. Only copied bytes
//! may cross the upload lane, never paths on the desktop or grants.
use super::*;
use crate::desktop::files as local;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};

fn relative(input: &Value) -> Result<&str, &'static str> {
    let path = input.as_str().ok_or(INVALID_PATH)?;
    if !local::is_safe_path(path) {
        return Err(INVALID_PATH);
    }
    Ok(path)
}

fn folder(input: &Value) -> Result<&str, &'static str> {
    if input == "" { Ok("") } else { relative(input) }
}

fn path_key(platform: HostPlatform, path: &str) -> String {
    if platform.is_windows() {
        path.to_lowercase()
    } else {
        path.to_owned()
    }
}

fn paths<'a>(
    platform: HostPlatform,
    values: &'a Value,
    destination: &str,
    moving: bool,
) -> Result<Vec<&'a str>, &'static str> {
    let items = values
        .as_array()
        .filter(|a| (1..=256).contains(&a.len()))
        .ok_or(INVALID_REQUEST)?;
    let mut keys = HashSet::new();
    let mut all = Vec::new();
    for value in items {
        let path = relative(value)?;
        let key = path_key(platform, path);
        if keys.insert(key.clone()) {
            all.push((path, key))
        }
    }
    let target = path_key(platform, destination);
    let mut names = HashSet::new();
    let mut result = Vec::new();
    for (path, key) in &all {
        if key
            .match_indices('/')
            .any(|(index, _)| keys.contains(&key[..index]))
        {
            continue;
        }
        if target == *key || target.starts_with(&format!("{key}/")) {
            return Err(INVALID_PATH);
        }
        if moving && !names.insert(key.rsplit('/').next().unwrap()) {
            return Err(CONFLICT);
        }
        result.push(*path);
    }
    Ok(result)
}

fn digest(value: &Value) -> bool {
    value.as_str().is_some_and(|v| {
        v.len() == 64
            && v.bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    })
}

fn image_part(
    response: RpcResponse,
    grant: &Value,
    expected: usize,
) -> Result<Vec<u8>, &'static str> {
    let RpcResponse::WithStreams {
        result,
        mut streams,
    } = response
    else {
        return Err(REQUEST_FAILED);
    };
    let media = &result["media"];
    if result["kind"] != "granted"
        || streams.len() != 1
        || ["size", "mimeType", "kind", "version"]
            .iter()
            .any(|key| media[*key] != grant[*key])
        || grant["mtimeMs"].as_f64().is_some_and(|ms| {
            media["mtimeMs"]
                .as_f64()
                .is_none_or(|other| (ms - other).abs() > 1.0)
        })
    {
        return Err(REQUEST_FAILED);
    }
    let id = result["bytes"]["$stream"]
        .as_u64()
        .and_then(|id| u32::try_from(id).ok())
        .ok_or(REQUEST_FAILED)?;
    streams
        .remove(&id)
        .filter(|data| data.len() == expected)
        .ok_or(REQUEST_FAILED)
}

impl Workspace {
    fn remote_image(
        &self,
        project: &str,
        path: &str,
        grant: &Value,
    ) -> Result<Value, &'static str> {
        let Some(mime @ ("image/png" | "image/jpeg" | "image/webp" | "image/gif")) =
            grant["mimeType"]
                .as_str()
                .filter(|_| grant["kind"] == "image")
        else {
            return Ok(json!({"kind":"media","path":path,"reason":"unsupported"}));
        };
        let size = grant["size"]
            .as_u64()
            .filter(|n| *n > 0 && *n <= MAX_SAFE_GENERATION)
            .ok_or(REQUEST_FAILED)?;
        if size > local::IMAGE_PREVIEW_LIMIT || grant["tooLarge"] == true {
            return Ok(
                json!({"kind":"media","mediaKind":"image","mimeType":mime,"size":size,"tooLarge":true,"limit":local::IMAGE_PREVIEW_LIMIT,"reason":"too-large"}),
            );
        }
        let size = size as usize;
        let mut bytes = Vec::with_capacity(size);
        while bytes.len() < size {
            let length = (size - bytes.len()).min(1024 * 1024);
            let params =
                json!({"projectPath":project,"path":path,"offset":bytes.len(),"length":length});
            if !self.is_open() || !self.channel_matches_generation() {
                return Err(SESSION_CLOSED);
            }
            if !is_remote_host_method_allowed("media.read", &params) {
                return Err(OPERATION_RESTRICTED);
            }
            let response = self
                .channel
                .media(params)
                .map_err(|e| map_hub_error(&e, REQUEST_FAILED))?;
            if !self.channel_matches_generation() {
                return Err(SESSION_CLOSED);
            }
            bytes.extend(image_part(response, grant, length)?);
        }
        if let Some(version) = grant.get("version") {
            let parts = version
                .as_str()
                .ok_or(REQUEST_FAILED)?
                .split(':')
                .collect::<Vec<_>>();
            let hash = format!(
                "{:x}",
                Sha256::digest(&bytes[..bytes.len().min(local::MEDIA_HEAD_BYTES)])
            );
            if parts.len() != 4
                || parts[0].parse::<usize>() != Ok(size)
                || parts[1].is_empty()
                || parts[2].is_empty()
                || parts[3] != &hash[..16]
            {
                return Err(REQUEST_FAILED);
            }
        }
        local::inline_image(mime, &bytes, None)
    }

    pub(super) fn read_remote_file(
        &mut self,
        project: &str,
        action: &str,
        data: &Map<String, Value>,
    ) -> Result<Value, &'static str> {
        check_allowed_keys(data, &["action", "project", "path", "editor", "root"])?;
        let path = relative(data.get("path").ok_or(INVALID_PATH)?)?;
        let editor = local::parse_editor_flag(data)?;
        if data.get("root").is_some_and(|v| {
            v.as_str()
                .is_none_or(|r| !self.host_platform.same_path(r, project))
        }) || (!editor || action == "preview") && local::is_sensitive_file(path)
        {
            return Err(OPERATION_RESTRICTED);
        }
        let file = self.rpc_request(
            "files.read",
            json!({"projectPath":project,"path":path,"asText":action!="preview"}),
            None,
        )?;
        if file["path"] != path {
            return Err(INVALID_PATH);
        }
        if file["kind"] == "media" {
            if action != "preview" {
                return Err(OPERATION_RESTRICTED);
            }
            return self.remote_image(project, path, file.get("media").unwrap_or(&file["grant"]));
        }
        let size = file["size"]
            .as_u64()
            .filter(|s| *s <= MAX_SAFE_GENERATION)
            .ok_or(REQUEST_FAILED)?;
        let limit = local::file_read_limit(path);
        if file["kind"] == "too-large" || size > limit {
            return Ok(json!({"kind":"too-large","size":size,"limit":limit}));
        }
        if file["kind"] == "binary" {
            return Ok(json!({"kind":"binary","size":size}));
        }
        if file["kind"] != "text" {
            return Err(REQUEST_FAILED);
        }
        let raw = file["text"]
            .as_str()
            .filter(|s| s.len() as u64 <= limit)
            .ok_or(REQUEST_FAILED)?;
        let text = if editor {
            raw.to_owned()
        } else {
            local::redact_log_text(raw)
        };
        let redacted = !editor && (text != raw || text.contains("<redacted>"));
        let version = if !redacted && file["editable"] == true && digest(&file["version"]) {
            file["version"].clone()
        } else {
            Value::Null
        };
        let mut doc = json!({"kind":"text","size":size,"version":version,"redacted":redacted});
        if action != "probe" {
            doc["text"] = json!(text);
        }
        Ok(doc)
    }

    pub(super) fn request_with_source(
        &mut self,
        method: &str,
        params: Value,
        bytes: Option<Vec<u8>>,
    ) -> Result<Value, &'static str> {
        let Some(bytes) = bytes else {
            return self.rpc_request(method, params, None);
        };
        if !self.is_open() || !self.channel_matches_generation() {
            return Err(SESSION_CLOSED);
        }
        if !matches!(method, "files.upload" | "attachments.add")
            || !is_remote_host_method_allowed(method, &params)
        {
            return Err(OPERATION_RESTRICTED);
        }
        let result = self
            .channel
            .upload(method, params, bytes)
            .map_err(|e| map_hub_error(&e, REQUEST_FAILED))?;
        if !self.channel_matches_generation() {
            return Err(SESSION_CLOSED);
        }
        Ok(result)
    }

    pub(super) fn file_mutation(
        &mut self,
        row_id: usize,
        project: &str,
        action: &str,
        data: &Map<String, Value>,
    ) -> Result<Value, &'static str> {
        let bound = if self.rows.contains_key(&row_id) {
            let sid = self
                .require_writable_bound_session(row_id, false)
                .ok_or(OPERATION_RESTRICTED)?;
            self.resolve_session_attachment_project(&sid)?
        } else {
            self.drafts.get(&row_id).and_then(|d| d.project.clone())
        };
        if !bound.is_some_and(|p| self.host_platform.same_path(&p, project))
            || data.get("root").is_some_and(|v| {
                v.as_str()
                    .is_none_or(|root| !self.host_platform.same_path(root, project))
            })
        {
            return Err(OPERATION_RESTRICTED);
        }
        let get = |name: &str| data.get(name).ok_or(INVALID_REQUEST);
        match action {
            "delete" => {
                check_allowed_keys(
                    data,
                    &[
                        "action",
                        "project",
                        "root",
                        "paths",
                        "permanently",
                        "confirmed",
                    ],
                )?;
                if get("confirmed")? != true {
                    return Err(OPERATION_RESTRICTED);
                }
                let permanently = get("permanently")?.as_bool().ok_or(INVALID_REQUEST)?;
                let paths = paths(self.host_platform, get("paths")?, "", false)?;
                let params = json!({"projectPath":project,"paths":paths,"permanently":permanently});
                if !self.is_open() || !self.channel_matches_generation() {
                    return Err(SESSION_CLOSED);
                }
                if !is_remote_host_method_allowed("files.delete", &params) {
                    return Err(OPERATION_RESTRICTED);
                }
                let result = self.channel.request("files.delete", params, None);
                if !self.channel_matches_generation() {
                    return Err(SESSION_CLOSED);
                }
                let status = match result {
                    Ok(_) => "done",
                    Err(HubError::Rpc(e))
                        if !permanently
                            && matches!(
                                e.code,
                                PortErrorCode::Unavailable | PortErrorCode::Restricted
                            ) =>
                    {
                        "no-trash"
                    }
                    Err(e) => return Err(map_hub_error(&e, REQUEST_FAILED)),
                };
                Ok(json!({"status":status,"paths":paths}))
            }
            "upload" => {
                if data.contains_key("localPath") || data.contains_key("grantId") {
                    return Err(OPERATION_RESTRICTED);
                }
                check_allowed_keys(
                    data,
                    &[
                        "action",
                        "project",
                        "root",
                        "folder",
                        "name",
                        "dataBase64",
                        "uploadTicket",
                        "replace",
                    ],
                )?;
                let folder = folder(get("folder")?)?;
                let name = relative(get("name")?)?;
                if name.contains('/') {
                    return Err(INVALID_PATH);
                }
                let path = if folder.is_empty() {
                    name.to_owned()
                } else {
                    format!("{folder}/{name}")
                };
                if !local::is_safe_path(&path) {
                    return Err(INVALID_PATH);
                }
                let replace = match data.get("replace") {
                    None => false,
                    Some(v) => v.as_bool().ok_or(INVALID_REQUEST)?,
                };
                let bytes = match (data.get("dataBase64"), data.get("uploadTicket")) {
                    (Some(Value::String(encoded)), None) => {
                        if encoded.len() > MAX_REQUEST_BYTES {
                            return Err(TEXT_TOO_LONG);
                        }
                        STANDARD.decode(encoded).map_err(|_| INVALID_REQUEST)?
                    }
                    (None, Some(Value::String(ticket))) => uploads::redeem(
                        ticket,
                        uploads::Destination {
                            host: self.host_id.clone(),
                            workspace: self.workspace_id.clone(),
                            generation: self.workspace_generation,
                            row: row_id,
                            project: project.to_owned(),
                            folder: folder.to_owned(),
                        },
                        name,
                        replace,
                    )?,
                    _ => return Err(INVALID_REQUEST),
                };
                let size = bytes.len();
                self.request_with_source(
                    "files.upload",
                    json!({"projectPath":project,"path":path,"source":{},"replace":replace}),
                    Some(bytes),
                )?;
                Ok(json!({"path":path,"size":size}))
            }
            "create" => {
                check_allowed_keys(data, &["action", "project", "root", "path", "kind"])?;
                let path = relative(get("path")?)?;
                let kind = get("kind")?;
                if !matches!(kind.as_str(), Some("folder" | "file")) {
                    return Err(INVALID_REQUEST);
                }
                self.rpc_request(
                    "files.create",
                    json!({"projectPath":project,"path":path,"kind":kind}),
                    None,
                )?;
                Ok(Value::Null)
            }
            "rename" => {
                check_allowed_keys(data, &["action", "project", "root", "from", "to"])?;
                let from = relative(get("from")?)?;
                let to = relative(get("to")?)?;
                if from == to
                    || path_key(self.host_platform, to)
                        .starts_with(&format!("{}/", path_key(self.host_platform, from)))
                {
                    return Err(INVALID_PATH);
                }
                self.rpc_request(
                    "files.rename",
                    json!({"projectPath":project,"from":from,"to":to}),
                    None,
                )?;
                Ok(Value::Null)
            }
            "copy" | "move" => {
                check_allowed_keys(data, &["action", "project", "root", "paths", "folder"])?;
                if get("paths")?.as_array().is_some_and(|a| a.len() > 50) {
                    return Err(INVALID_REQUEST);
                }
                let folder = folder(get("folder")?)?;
                let paths = paths(self.host_platform, get("paths")?, folder, action == "move")?;
                let method = if action == "copy" {
                    "files.copy"
                } else {
                    "files.move"
                };
                let result = self.rpc_request(
                    method,
                    json!({"projectPath":project,"folder":folder,"paths":paths}),
                    None,
                )?;
                let returned = result.as_array().ok_or(REQUEST_FAILED)?;
                if returned.len() > paths.len()
                    || action == "copy" && returned.len() != paths.len()
                    || !returned.iter().all(|value| {
                        relative(value)
                            .is_ok_and(|p| p.rsplit_once('/').map_or("", |(dir, _)| dir) == folder)
                    })
                {
                    return Err(REQUEST_FAILED);
                }
                Ok(json!({"paths":result}))
            }
            "write" | "saveCopy" => {
                check_allowed_keys(
                    data,
                    &[
                        "action", "project", "root", "path", "text", "version", "editor",
                    ],
                )?;
                let path = relative(get("path")?)?;
                if data.get("editor") != Some(&Value::Bool(true)) {
                    return Err(OPERATION_RESTRICTED);
                }
                let text = get("text")?.as_str().ok_or(INVALID_REQUEST)?;
                if text.contains('\0') {
                    return Err(INVALID_REQUEST);
                }
                if text.len() as u64 > local::file_read_limit(path) {
                    return Err(TEXT_TOO_LONG);
                }
                if action == "saveCopy" {
                    if data.contains_key("version") {
                        return Err(INVALID_REQUEST);
                    }
                    let (prefix, name) =
                        path.rsplit_once('/').map_or(("", path), |(folder, name)| {
                            (&path[..folder.len() + 1], name)
                        });
                    for n in 1..=100 {
                        let copy =
                            local::copy_file_name(name, n, false, self.host_platform.is_windows())
                                .ok_or(INVALID_PATH)?;
                        let candidate = format!("{prefix}{copy}");
                        if !local::is_safe_path(&candidate) {
                            return Err(INVALID_PATH);
                        }
                        let params = json!({"projectPath":project,"path":candidate,"source":{},"replace":false});
                        match self.request_with_source(
                            "files.upload",
                            params,
                            Some(text.as_bytes().to_vec()),
                        ) {
                            Ok(_) => {
                                return Ok(
                                    json!({"path":candidate,"size":text.len(),"version":format!("{:x}",Sha256::digest(text.as_bytes()))}),
                                );
                            }
                            Err(CONFLICT) => continue,
                            Err(e) => return Err(e),
                        }
                    }
                    return Err(CONFLICT);
                }
                let version = get("version")?;
                if !digest(version) {
                    return Err(INVALID_REQUEST);
                }
                let current = self.rpc_request(
                    "files.read",
                    json!({"projectPath":project,"path":path,"asText":true}),
                    None,
                )?;
                if current["kind"] != "text"
                    || current["path"] != path
                    || current["editable"] != true
                {
                    return Err(OPERATION_RESTRICTED);
                }
                if &current["version"] != version {
                    return Err(CONFLICT);
                }
                let saved = self.rpc_request(
                    "files.write",
                    json!({"projectPath":project,"path":path,"version":version,"text":text}),
                    None,
                )?;
                let expected = format!("{:x}", Sha256::digest(text.as_bytes()));
                if saved["size"] != text.len() || saved["version"] != expected {
                    return Err(REQUEST_FAILED);
                }
                Ok(json!({"size":text.len(),"version":expected}))
            }
            _ => Err(UNSUPPORTED_OP),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn image_download_checks_the_grant_and_stream_before_returning_bytes() {
        let grant =
            json!({"size":3,"mimeType":"image/png","kind":"image","version":"v1","mtimeMs":100});
        let reply = |version: &str, stream: u32| {
            let mut media = grant.clone();
            media["version"] = json!(version);
            RpcResponse::WithStreams {
                result: json!({"kind":"granted","media":media,"bytes":{"$stream":stream}}),
                streams: std::collections::BTreeMap::from([(2, vec![1, 2, 3])]),
            }
        };
        assert_eq!(
            image_part(reply("v1", 2), &grant, 3).unwrap(),
            vec![1, 2, 3]
        );
        assert!(image_part(reply("v2", 2), &grant, 3).is_err());
        assert!(image_part(reply("v1", 4), &grant, 3).is_err());
        assert!(image_part(reply("v1", 2), &grant, 4).is_err());
    }

    #[test]
    fn remote_batches_reject_traversal_self_moves_and_colliding_targets() {
        for path in [
            "../private",
            "/root",
            r"C:\temp",
            r"a\..\b",
            "a//b",
            "./file",
            "dir/file:stream",
            ".. /b",
        ] {
            assert_eq!(relative(&json!(path)), Err(INVALID_PATH));
        }
        assert_eq!(
            paths(HostPlatform::Win32, &json!(["Docs"]), "docs/nested", true),
            Err(INVALID_PATH)
        );
        assert_eq!(
            paths(HostPlatform::Win32, &json!(["a/One", "b/one"]), "out", true),
            Err(CONFLICT)
        );
        assert_eq!(
            paths(
                HostPlatform::Win32,
                &json!(["Docs/nested", "docs", "other", "OTHER"]),
                "out",
                false
            )
            .unwrap(),
            vec!["docs", "other"]
        );
    }

    #[test]
    fn copies_preflight_the_entire_batch_and_release_after_failed_upload() {
        use super::super::message::AttachmentSelection;
        let copy = AttachmentSelection::Copy {
            name: "notes.txt".into(),
            data: "aGk=".into(),
        };
        let invalid = AttachmentSelection::Picture {
            name: "wrong.png".into(),
            data: "aGk=".into(),
            thumb: None,
        };
        let platform = HostPlatform::Win32;
        assert_eq!(
            stage_remote_attachments(
                &[copy.clone(), invalid],
                None,
                platform,
                0,
                &mut |_, _, _| panic!("preflight reached host")
            ),
            Err(INVALID_REQUEST)
        );
        let mut calls = Vec::new();
        let result = stage_remote_attachments(
            &[copy.clone(), copy],
            None,
            platform,
            0,
            &mut |method, params, data| {
                calls.push(method.to_owned());
                if method == "attachments.add" {
                    assert_eq!(
                        params["source"],
                        json!({"name":"notes.txt","mimeType":"text/plain"})
                    );
                    assert_eq!(data.unwrap(), b"hi");
                    if calls.len() == 1 {
                        return Ok(
                            json!({"id":"att-1","name":"notes.txt","sent":null,"size":2,"type":"text"}),
                        );
                    }
                    return Err(SESSION_CLOSED);
                }
                assert_eq!(params["id"], "att-1");
                assert!(data.is_none());
                Ok(Value::Null)
            },
        );
        assert_eq!(result, Err(SESSION_CLOSED));
        assert_eq!(
            calls,
            vec!["attachments.add", "attachments.add", "attachments.remove"]
        );
    }
}
