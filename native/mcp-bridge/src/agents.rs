//! Read-only commands implemented by the native desktop's local CLI endpoint.
use super::*;
use serde_json::{Value, json};

const HELP: &str = "Usage: kettu agents list [--agent <id>] [--host local] [--data <dir>] [--json]
       kettu agents status [--data <dir>] [--json]

list    List agents, models and modes on this computer.
status  Show whether local CLI agent control is enabled.";
const INVALID: &str = "Invalid local CLI response.";
const UNAVAILABLE: &str = "Local CLI is unavailable. Check the Command line setting in Oinas.";
const RESPONSE_LIMIT: usize = 16 * 1024 * 1024;
const REQUEST_LIMIT: usize = 1024;

struct Options {
    body: Value,
    data: Option<PathBuf>,
    json: bool,
}

fn parse_args(args: impl Iterator<Item = OsString>) -> Result<Option<Options>, &'static str> {
    let mut args = args.map(|arg| arg.into_string().map_err(|_| "Invalid argument encoding."));
    let mut body = json!({});
    let mut data = None;
    let mut json = false;
    let mut help = false;
    while let Some(arg) = args.next() {
        let arg = arg?;
        let (name, inline) = arg
            .split_once('=')
            .map_or((arg.as_str(), None), |(n, v)| (n, Some(v)));
        match name {
            "help" | "-h" | "--help" if inline.is_none() => help = true,
            "status" | "list" if inline.is_none() && body["action"].is_null() => {
                body["action"] = json!(name)
            }
            "--json" if !json && inline.is_none() => json = true,
            "--agent" | "--host" | "--data" => {
                let v = match inline {
                    Some(v) => v.to_owned(),
                    None => args.next().ok_or("Missing option value.")??,
                };
                if v.is_empty() || v.starts_with('-') || v.chars().any(char::is_control) {
                    return Err("Invalid option value.");
                }
                match name {
                    "--data" if data.is_none() => data = Some(PathBuf::from(v)),
                    "--agent" if body["agent"].is_null() => body["agent"] = json!(v),
                    "--host" if body["host"].is_null() => {
                        if !matches!(v.as_str(), "self" | "local" | "this") {
                            return Err("Only the local Oinas host supports this command.");
                        }
                        body["host"] = json!(v);
                    }
                    _ => return Err("Duplicate option."),
                }
            }
            _ => return Err("Unsupported command, option or argument."),
        }
    }
    if help || body["action"].is_null() {
        return Ok(None);
    }
    if body["action"] == "status" && (!body["agent"].is_null() || !body["host"].is_null()) {
        return Err("Only list accepts --agent and --host.");
    }
    if body.to_string().len() > REQUEST_LIMIT {
        return Err("Request is too large.");
    }
    Ok(Some(Options { body, data, json }))
}

fn discover(data: Option<&Path>) -> Result<Dialed, (u8, &'static str)> {
    // A session's environment carries a different, scoped MCP credential.
    let mut error = (3, NOT_RUNNING);
    for dir in data_folders(data) {
        let target = match read_connect(&dir) {
            Ok(None) => continue,
            Ok(Some(target)) => target,
            Err(_) => {
                error = (1, "Cannot read a private Oinas bridge file.");
                continue;
            }
        };
        let url = target.url.strip_suffix('/').unwrap_or(&target.url);
        if !url.strip_prefix("http://").is_some_and(|authority| {
            !authority.contains('/')
                && (authority.starts_with("127.0.0.1:") || authority.starts_with("localhost:"))
        }) || !target.key.bytes().all(|b| b.is_ascii_graphic())
        {
            error = (1, "Invalid local CLI address or credential.");
            continue;
        }
        match dial(target) {
            Ok(Some(dialed)) => return Ok(dialed),
            Ok(None) => {}
            Err(_) => error = (1, "Cannot connect to the local CLI."),
        }
    }
    Err(error)
}

fn request(
    Dialed {
        mut stream,
        port,
        token,
    }: Dialed,
    body: &Value,
) -> Result<Value, &'static str> {
    let data = body.to_string();
    stream
        .set_write_timeout(Some(CONNECT_TIMEOUT))
        .map_err(|_| UNAVAILABLE)?;
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .map_err(|_| UNAVAILABLE)?;
    write!(stream, "POST /cli/agents HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{data}", data.len()).map_err(|_| UNAVAILABLE)?;
    let head = read_head(&mut stream).map_err(|_| UNAVAILABLE)?;
    match status_of(&head) {
        Some(200) => (),
        Some(401 | 403) => return Err("Local CLI authentication failed."),
        _ => return Err(UNAVAILABLE),
    }
    if header_of(&head, "transfer-encoding").is_some()
        || !header_of(&head, "content-type")
            .and_then(|v| v.split(';').next())
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("application/json"))
    {
        return Err(INVALID);
    }
    let length = header_of(&head, "content-length")
        .and_then(|s| s.parse::<usize>().ok())
        .filter(|&n| n <= RESPONSE_LIMIT)
        .ok_or(INVALID)?;
    let mut bytes = vec![0; length];
    stream.read_exact(&mut bytes).map_err(|_| INVALID)?;
    let mut response: Value = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
    match response["ok"].as_bool() {
        Some(false) if response["error"]["code"] == "disabled" => {
            Err("Local CLI agent control is disabled.")
        }
        Some(false) => Err("Oinas could not complete the local CLI request."),
        Some(true) => {
            let result = response["data"].take();
            if result.to_string().contains(&token) {
                return Err(INVALID);
            }
            Ok(result)
        }
        None => Err(INVALID),
    }
}

fn label(value: &Value) -> Result<&str, &'static str> {
    value
        .as_str()
        .filter(|s| !s.chars().any(char::is_control))
        .ok_or(INVALID)
}

fn levels(value: &Value, sep: &str) -> Result<String, &'static str> {
    if value.is_null() {
        return Ok(String::new());
    }
    Ok(value
        .as_array()
        .ok_or(INVALID)?
        .iter()
        .map(label)
        .collect::<Result<Vec<_>, _>>()?
        .join(sep))
}

// JSON output also crosses a trust boundary. Refuse unrecognized payloads
// instead of forwarding extra host-internal fields to scripts and terminals.
fn fields(record: &Value, scalar: &[&str], arrays: &[&str]) -> Result<(), &'static str> {
    for (key, value) in record.as_object().ok_or(INVALID)? {
        if scalar.contains(&key.as_str())
            && (value.is_string() || value.is_null() || value.is_boolean())
        {
            continue;
        }
        if arrays.contains(&key.as_str()) && (value.is_null() || value.is_array()) {
            continue;
        }
        return Err(INVALID);
    }
    Ok(())
}

fn render(options: &Options, data: Value) -> Result<String, &'static str> {
    let mut lines = vec![];
    if options.body["action"] == "status" {
        let enabled = data["enabled"].as_bool().ok_or(INVALID)?;
        if options.json {
            return serde_json::to_string_pretty(&json!({"enabled":enabled})).map_err(|_| INVALID);
        }
        lines.push(format!(
            "Local CLI agent control: {}",
            if enabled { "on" } else { "off" }
        ));
    } else {
        fields(&data, &["hostId", "hostName"], &["agents", "roles"])?;
        let agents = data["agents"].as_array().ok_or(INVALID)?;
        if !data["hostId"].is_null() || !data["hostName"].is_null() {
            return Err(INVALID);
        }
        for role in data["roles"].as_array().ok_or(INVALID)? {
            fields(
                role,
                &["id", "name", "description", "agent", "model", "effort"],
                &[],
            )?;
        }
        if agents.is_empty() {
            lines.push("No agents available.".to_owned());
        }
        for a in agents {
            fields(
                a,
                &["id", "name", "harness", "status"],
                &["modes", "models", "efforts", "serviceTiers"],
            )?;
            for tier in a["serviceTiers"].as_array().into_iter().flatten() {
                fields(tier, &["id", "name"], &[])?;
            }
            let id = label(&a["id"])?;
            if options.body["agent"]
                .as_str()
                .is_some_and(|selected| selected != id)
            {
                return Err(INVALID);
            }
            lines.push(format!(
                "{} ({}, {}) \u{2014} {}",
                id,
                label(&a["name"])?,
                label(&a["harness"])?,
                label(&a["status"])?
            ));
            let modes = a["modes"]
                .as_array()
                .ok_or(INVALID)?
                .iter()
                .map(|m| {
                    fields(m, &["id", "name", "look", "description", "fullAccess"], &[])?;
                    label(&m["id"])
                })
                .collect::<Result<Vec<_>, _>>()?;
            if !modes.is_empty() {
                lines.push(format!("  modes: {}", modes.join(", ")));
            }
            let mut models = vec![];
            if !a["models"].is_null() {
                for m in a["models"].as_array().ok_or(INVALID)? {
                    fields(m, &["id", "name"], &["efforts"])?;
                    let id = label(&m["id"])?;
                    let efforts = levels(&m["efforts"], "/")?;
                    models.push(if efforts.is_empty() {
                        id.to_owned()
                    } else {
                        format!("{id} [{efforts}]")
                    });
                }
            }
            let efforts = levels(&a["efforts"], ", ")?;
            if !models.is_empty() {
                lines.push(format!("  models: {}", models.join(", ")));
            } else if !efforts.is_empty() {
                lines.push(format!("  efforts: {efforts}"));
            }
        }
        if options.json {
            return serde_json::to_string_pretty(&data).map_err(|_| INVALID);
        }
    }
    Ok(lines.join("\n"))
}

fn execute(args: impl Iterator<Item = OsString>) -> Result<String, (u8, &'static str)> {
    let Some(options) = parse_args(args).map_err(|reason| (2, reason))? else {
        return Ok(HELP.to_owned());
    };
    let dialed = discover(options.data.as_deref())?;
    request(dialed, &options.body)
        .and_then(|result| render(&options, result))
        .map_err(|reason| (1, reason))
}

pub(super) fn run(args: impl Iterator<Item = OsString>) -> ExitCode {
    match execute(args) {
        Ok(output) => match writeln!(io::stdout().lock(), "{output}") {
            Ok(()) => ExitCode::SUCCESS,
            Err(_) => ExitCode::FAILURE,
        },
        Err((code, message)) => {
            eprintln!("kettu agents: {message}");
            if code == 2 {
                eprintln!("{HELP}");
            }
            ExitCode::from(code)
        }
    }
}
