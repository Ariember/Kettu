//! WebView2 never receives a local path or a file-system capability. Pin the
//! document, input and approved bytes on the MCP thread, off the broker queue.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};
use std::{collections::HashSet, fs, io::Read};

const LIMIT: usize = 4 * 1024 * 1024;
const DENIED: &str = "file_upload_restricted";

#[cfg(windows)]
fn verify_handle(file: &fs::File, path: &Path) -> ResultOf<()> {
    use std::os::windows::{ffi::OsStrExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle, GetFinalPathNameByHandleW,
    };
    let handle = file.as_raw_handle();
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    let mut buffer = vec![0u16; 32768];
    let n = unsafe {
        if GetFileInformationByHandle(handle, &mut info) == 0
            || info.nNumberOfLinks != 1
            || info.dwFileAttributes & 0x406 != 0
        {
            return Err(DENIED);
        }
        GetFinalPathNameByHandleW(handle, buffer.as_mut_ptr(), buffer.len() as u32, 0)
    } as usize;
    if n == 0
        || n >= buffer.len()
        || !path
            .as_os_str()
            .encode_wide()
            .eq(buffer[..n].iter().copied())
    {
        return Err(DENIED);
    }
    Ok(())
}

#[cfg(unix)]
fn verify_handle(file: &fs::File, _: &Path) -> ResultOf<()> {
    use std::os::unix::fs::MetadataExt;
    if file.metadata().map_err(|_| DENIED)?.nlink() != 1 {
        return Err(DENIED);
    }
    Ok(())
}

#[derive(PartialEq)]
struct Payload {
    files: Vec<Value>,
    summary: Vec<Value>,
    detail: String,
}

fn file_type(name: &str, bytes: &[u8]) -> ResultOf<&'static str> {
    let lower = name.to_lowercase();
    if [
        "secret",
        "credential",
        "password",
        "private",
        "id_rsa",
        "id_ed25519",
        "token",
        "cookie",
        "apikey",
        "api_key",
    ]
    .iter()
    .any(|s| lower.contains(s))
    {
        return Err(DENIED);
    }
    match lower.rsplit_once('.').map(|(_, ext)| ext) {
        Some("png") if bytes.starts_with(b"\x89PNG\r\n\x1a\n") => Ok("image/png"),
        Some("jpg" | "jpeg") if bytes.starts_with(b"\xff\xd8\xff") => Ok("image/jpeg"),
        Some("webp") if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") => {
            Ok("image/webp")
        }
        Some("gif") if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") => {
            Ok("image/gif")
        }
        Some(ext @ ("txt" | "md" | "csv")) => {
            let text = std::str::from_utf8(bytes).map_err(|_| DENIED)?;
            if text.contains('\0') || redact_tool_text(text) != text {
                return Err(DENIED);
            }
            Ok(match ext {
                "csv" => "text/csv",
                "md" => "text/markdown",
                _ => "text/plain",
            })
        }
        _ => Err(DENIED),
    }
}

fn snapshot(root: &Path, paths: &Value) -> ResultOf<Payload> {
    let root = fs::canonicalize(root).map_err(|_| DENIED)?;
    let mut used = HashSet::new();
    let mut remaining = LIMIT;
    let mut payload = Payload {
        files: vec![],
        summary: vec![],
        detail: String::new(),
    };
    let paths = paths
        .as_array()
        .filter(|p| (1..=20).contains(&p.len()))
        .ok_or("invalid_request")?;
    for value in paths {
        let raw = value.as_str().ok_or("invalid_request")?;
        if raw.contains(':') || raw.chars().any(|c|c.is_control()||matches!(c,'\u{200b}'..='\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}')){
            return Err(DENIED)
        }
        let mut path = root.clone();
        for part in raw.split(['/', '\\']) {
            if part.is_empty()
                || part.trim() != part
                || part.starts_with('.')
                || part.ends_with('.')
                || matches!(
                    part.to_ascii_lowercase().as_str(),
                    "node_modules" | "secrets" | "credentials"
                )
            {
                return Err(DENIED);
            }
            path.push(part);
            let meta = fs::symlink_metadata(&path).map_err(|_| DENIED)?;
            if meta.is_symlink() {
                return Err(DENIED);
            }
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if meta.file_attributes() & 0x406 != 0 {
                    return Err(DENIED);
                }
            }
        }
        if !path.is_file()
            || fs::canonicalize(&path).map_err(|_| DENIED)? != path
            || !used.insert(path.to_string_lossy().to_lowercase())
        {
            return Err(DENIED);
        }
        let name = path.file_name().and_then(|s| s.to_str()).ok_or(DENIED)?;
        let mut options = fs::OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.share_mode(1).custom_flags(0x00200000);
        }
        let file = options.open(&path).map_err(|_| DENIED)?;
        verify_handle(&file, &path)?;
        let info = file.metadata().map_err(|_| DENIED)?;
        if !info.is_file()
            || info.len() > remaining as u64
            || fs::canonicalize(&path).map_err(|_| DENIED)? != path
        {
            return Err(DENIED);
        }
        let mut bytes = Vec::new();
        file.take(remaining as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| DENIED)?;
        if bytes.len() > remaining || bytes.len() as u64 != info.len() {
            return Err(DENIED);
        }
        remaining -= bytes.len();
        let mime = file_type(name, &bytes)?;
        let digest = format!("{:x}", Sha256::digest(&bytes));
        payload.detail.push_str(&format!(
            "\n{} ({} bytes)\nSHA-256 {digest}",
            raw,
            bytes.len()
        ));
        payload
            .summary
            .push(json!({"name":name,"size":bytes.len()}));
        payload
            .files
            .push(json!({"name":name,"mime":mime,"data":STANDARD.encode(&bytes)}));
    }
    Ok(payload)
}

fn object(data: &Value) -> ResultOf<String> {
    if !data["exceptionDetails"].is_null() {
        return Err("invalid_file_input");
    }
    data["result"]["objectId"]
        .as_str()
        .map(str::to_owned)
        .ok_or("invalid_file_input")
}

impl Operation {
    fn input_object(&self, args: &Value, count: usize) -> ResultOf<String> {
        let value = match (args["ref"].as_str(), args["selector"].as_str()) {
            (Some(key), None) => {
                let id = *self.active()?.nodes.get(key).ok_or("stale_ref")?;
                let resolved = self.cdp("DOM.resolveNode", json!({"backendNodeId":id}))?;
                let id = resolved["object"]["objectId"].as_str().ok_or("stale_ref")?;
                self.cdp("Runtime.callFunctionOn",json!({"objectId":id,"functionDeclaration":"function(){return this.control || this}"}))?
            }
            (None, Some(selector)) => {
                let query = format!(
                    "(()=>{{const q=document.querySelectorAll({});return q.length===1?q[0]:null}})()",
                    json!(selector)
                );
                self.cdp("Runtime.evaluate", json!({"expression":query}))?
            }
            _ => return Err("invalid_request"),
        };
        let id = object(&value)?;
        let result=self.cdp("Runtime.callFunctionOn",json!({"objectId":id,"returnByValue":true,
            "functionDeclaration":"function(n){return self===top && this.ownerDocument===document && this.isConnected && this instanceof HTMLInputElement && this.type==='file' && !this.disabled && !this.webkitdirectory && (n===1 || this.multiple)}","arguments":[{"value":count}]}))?;
        if result["result"]["value"] != true {
            return Err("invalid_file_input");
        }
        Ok(id)
    }

    fn frame(&self) -> ResultOf<(String, String, String)> {
        let data = self.cdp("Page.getFrameTree", json!({}))?;
        let frame = &data["frameTree"]["frame"];
        let loader = frame["loaderId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or("navigation_changed")?;
        let location = frame["url"].as_str().ok_or("navigation_changed")?;
        let origin = url(location)?.origin().ascii_serialization();
        let p = self.active()?;
        if self.document != p.document
            || p.failed
            || p.loading
            || origin != p.origin
            || p.url.split('#').next() != location.split('#').next()
        {
            return Err("navigation_changed");
        }
        Ok((origin, loader.to_owned(), location.to_owned()))
    }

    pub(super) fn upload(
        &self,
        args: &Value,
        scope: terminal::Scope,
        wake: Sender<Next>,
        generation: u64,
        request: ToolCallRequest,
    ) -> ResultOf<Value> {
        let target = self.frame()?;
        let count = args["paths"].as_array().ok_or("invalid_request")?.len();
        let input = self.input_object(args, count)?;
        let project = PathBuf::from(&scope.project);
        let payload = snapshot(&project, &args["paths"])?;
        let detail = format!(
            "Allow this site to read these project files once?\n{}{}",
            target.0, payload.detail
        );
        if self.frame()? != target {
            return Err("navigation_changed");
        }
        let (reply, rx) = mpsc::sync_channel(1);
        wake.try_send(Next::Tool(Call {
            generation,
            request,
            reply,
            upload: Some((scope, detail)),
        }))
        .map_err(|_| "session_closed")?;
        loop {
            if self.cancel.is_cancelled() {
                return Err("cancelled");
            }
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(Answer::Deferred(check)) => {
                    check().map_err(|_| "permission_denied")?;
                    break;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => (),
                _ => return Err("permission_denied"),
            }
        }
        if snapshot(&project, &args["paths"])? != payload {
            return Err("file_changed");
        }
        if self.frame()? != target {
            return Err("navigation_changed");
        }
        // Object IDs belong to a single execution context. Never resolve a CSS
        // selector again after approval, even on a same-origin navigation.
        let applied=self.cdp("Runtime.callFunctionOn",json!({
            "objectId":input,"returnByValue":true,"userGesture":true,
            "arguments":[{"value":target.0},{"value":target.2},{"value":payload.files}],
            "functionDeclaration":r#"function(origin,url,files){
                if (self!==top || location.origin!==origin || location.href.split('#')[0]!==url.split('#')[0]
                  || !this.isConnected || this.ownerDocument!==document || !(this instanceof HTMLInputElement)
                  || this.type!=='file' || this.disabled || this.webkitdirectory || (files.length>1 && !this.multiple)) return false;
                const dt=new DataTransfer();
                for(const f of files) dt.items.add(new File([Uint8Array.from(atob(f.data),c=>c.charCodeAt(0))],f.name,{type:f.mime}));
                this.files=dt.files;
                if(this.files.length!==files.length) return false;
                for(const type of ['input','change'])this.dispatchEvent(new Event(type,{bubbles:true}));
                return true;
            }"#
        }))?;
        if applied["result"]["value"] != true {
            return Err("upload_failed");
        }
        self.active()?.nodes.clear();
        Ok(json!({"origin":target.0,"files":payload.summary}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn browser_upload_binds_exact_bytes_and_omits_absolute_paths() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("public.txt");
        fs::write(&file, "first").unwrap();
        let paths = json!(["public.txt"]);
        let first = snapshot(root.path(), &paths).unwrap();
        assert!(!first.detail.contains(root.path().to_str().unwrap()));
        assert_eq!(first.files[0]["data"], STANDARD.encode("first"));
        fs::write(&file, "other").unwrap();
        assert!(snapshot(root.path(), &paths).unwrap() != first);
        for value in [
            json!(["../public.txt"]),
            json!(["public.txt", "public.txt"]),
            json!(["C:/public.txt"]),
            json!([".env"]),
        ] {
            assert!(snapshot(root.path(), &value).is_err());
        }
        fs::write(&file, "Authorization: Bearer confidentialtoken123456789").unwrap();
        assert!(snapshot(root.path(), &paths).is_err());
        fs::write(&file, vec![0; LIMIT + 1]).unwrap();
        assert!(snapshot(root.path(), &paths).is_err());
        fs::write(&file, "normal").unwrap();
        fs::hard_link(&file, root.path().join("linked.txt")).unwrap();
        assert!(snapshot(root.path(), &paths).is_err());
    }
}
