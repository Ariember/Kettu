//! The local host uses BrowserCdp for action sequencing and approvals. Only its
//! built-in target comes here. No debugger socket or unrestricted CDP endpoint.
use super::{Command, Failure, Result, Session};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const AX_TREE: &str = include_str!("snapshot.js");
const RUNTIME: &str = include_str!("runtime.js");
pub(super) const METRICS: &str = r#"(() => {
    const root = document.scrollingElement || document.documentElement
    const viewport = { clientWidth: innerWidth, clientHeight: innerHeight, pageX: scrollX, pageY: scrollY }
    return {
        cssLayoutViewport: viewport,
        cssVisualViewport: viewport,
        cssContentSize: { x: 0, y: 0, width: Math.max(innerWidth, root.scrollWidth),
                          height: Math.max(innerHeight, root.scrollHeight) }
    }
})()"#;

fn field<'a>(data: &'a Value, key: &str) -> Result<&'a str> {
    data[key].as_str().ok_or(Failure::Invalid)
}

fn number(data: &Value, key: &str) -> Result<f32> {
    let n = data[key].as_f64().ok_or(Failure::Invalid)? as f32;
    n.is_finite().then_some(n).ok_or(Failure::Invalid)
}

fn mask(data: &Value, key: &str, max: u64) -> Result<u64> {
    match data.get(key) {
        None => Ok(0),
        Some(value) => value.as_u64().filter(|n| *n <= max).ok_or(Failure::Invalid),
    }
}

fn input(method: &str, p: &Value) -> Result<Command> {
    let modifiers = mask(p, "modifiers", 15)? as u8;
    match method {
        "Input.insertText" => Ok(Command::Ime {
            kind: "commit".into(),
            text: field(p, "text")?.to_owned(),
        }),
        "Input.dispatchKeyEvent" => {
            let key = field(p, "key")?;
            if key.is_empty() {
                return Err(Failure::Invalid);
            }
            Ok(Command::Key {
                down: match field(p, "type")? {
                    "keyDown" | "rawKeyDown" => true,
                    "keyUp" => false,
                    _ => return Err(Failure::Invalid),
                },
                key: key.to_owned(),
                code: p["code"].as_str().unwrap_or_default().to_owned(),
                repeat: p["autoRepeat"] == true,
                clipboard: None,
                modifiers,
            })
        }
        "Input.dispatchMouseEvent" => {
            let x = number(p, "x")?;
            let y = number(p, "y")?;
            let kind = match field(p, "type")? {
                "mouseWheel" => {
                    return Ok(Command::Wheel {
                        x,
                        y,
                        dx: number(p, "deltaX")?,
                        dy: number(p, "deltaY")?,
                        modifiers,
                    });
                }
                "mouseMoved" => "move",
                "mousePressed" => "down",
                "mouseReleased" => "up",
                _ => return Err(Failure::Invalid),
            };
            let button = match p["button"].as_str() {
                Some("left") => 0,
                Some("middle") => 1,
                Some("right") => 2,
                None | Some("none") if kind == "move" => 0,
                _ => return Err(Failure::Invalid),
            };
            Ok(Command::Pointer {
                kind: kind.into(),
                x,
                y,
                button,
                buttons: mask(p, "buttons", 31)? as u16,
                modifiers,
            })
        }
        _ => Err(Failure::Denied),
    }
}

fn remote(value: Value) -> Value {
    let kind = match &value {
        Value::Null => return json!({"result":{"type":"object","subtype":"null","value":null}}),
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) | Value::Object(_) => "object",
    };
    json!({"result":{"type":kind,"value":value}})
}

fn invocation(params: &Value, document: u64) -> Result<(u64, String)> {
    let object = field(params, "objectId")?;
    let id = if object == format!("global:{document}") {
        0
    } else {
        object
            .strip_prefix("node:")
            .and_then(|s| s.parse::<u64>().ok())
            .filter(|n| *n > 0)
            .ok_or(Failure::Stale)?
    };
    let mut values = Vec::new();
    if let Some(args) = params.get("arguments") {
        for arg in args.as_array().ok_or(Failure::Invalid)? {
            values.push(arg.get("value").ok_or(Failure::Invalid)?);
        }
    }
    let source = field(params, "functionDeclaration")?;
    let args = json!(values);
    // Lexical window/document must belong to the resolved element, including
    // elements in an accessible subframe. Only the function itself is source.
    Ok((
        id,
        format!(
            r#"(target, window, document) => (
        {source}
    ).apply(target, {args})"#
        ),
    ))
}

#[derive(Debug, PartialEq, Eq)]
enum Action {
    Metrics,
    Screenshot,
    Snapshot,
    Input,
    Evaluate,
    Invoke,
}

// The host subscribes before SurfaceControls.begin. All reads and mutations
// below need the subsequent, exclusive ownership message.
fn action(method: &str, agent: bool) -> Result<Action> {
    if !agent {
        return Err(Failure::Denied);
    }
    match method {
        "Page.getLayoutMetrics" => Ok(Action::Metrics),
        "Page.captureScreenshot" => Ok(Action::Screenshot),
        "Accessibility.getFullAXTree" => Ok(Action::Snapshot),
        "Input.insertText" | "Input.dispatchKeyEvent" | "Input.dispatchMouseEvent" => {
            Ok(Action::Input)
        }
        "Runtime.evaluate" => Ok(Action::Evaluate),
        "DOM.resolveNode"
        | "DOM.describeNode"
        | "DOM.focus"
        | "DOM.scrollIntoViewIfNeeded"
        | "Runtime.callFunctionOn" => Ok(Action::Invoke),
        _ => Err(Failure::Denied),
    }
}

impl Session {
    pub(super) fn cdp(&mut self, data: &Value, deadline: Instant) -> Result<Value> {
        if !self.shared {
            return Err(Failure::Denied);
        }
        let method = field(data, "method")?;
        let p = &data["params"];
        if method == "Page.enable" {
            self.send(Command::Watch(true))?;
            self.watching = true;
            return Ok(json!({}));
        }
        if !self.watching {
            return Err(Failure::Denied);
        }
        match method {
            // Watch covers all of the built-in domains. The AX traversal folds
            // same-origin frames directly into their parent iframe nodes.
            "DOM.enable"
            | "Runtime.enable"
            | "Log.enable"
            | "Network.enable"
            | "Accessibility.enable" => return Ok(json!({})),
            "Page.getFrameTree" => return Ok(json!({"frameTree":{"frame":self.frame(&self.url)}})),
            _ => {}
        }
        let action = action(method, self.agent)?;
        let origin = self.origin.as_deref().ok_or(Failure::Denied)?;
        if super::origin(&self.url).as_deref() != Some(origin) || self.navigation.is_some() {
            return Err(Failure::Denied);
        }
        let origin = json!(origin);
        let key = json!(self.scope);
        match action {
            Action::Metrics => self.evaluate(METRICS.into(), deadline),
            Action::Screenshot => self.capture(p, deadline),
            Action::Snapshot => {
                if p["frameId"]
                    .as_str()
                    .is_some_and(|id| !matches!(id, "" | "main"))
                {
                    return Err(Failure::Stale);
                }
                let serial = self.id();
                let tree =
                    self.evaluate(format!("({AX_TREE})({origin},{key},{serial})"), deadline)?;
                if tree["nodes"]
                    .as_array()
                    .is_none_or(|nodes| nodes.is_empty())
                {
                    return Err(Failure::Invalid);
                }
                Ok(tree)
            }
            Action::Input if method == "Input.insertText" && p["text"] == "" => {
                // browser_type selects the field first. An empty IME commit
                // does nothing in Servo, so delete the current selection.
                for down in [true, false] {
                    self.send(Command::Key {
                        down,
                        key: "Backspace".into(),
                        code: "Backspace".into(),
                        repeat: false,
                        clipboard: None,
                        modifiers: 0,
                    })?;
                }
                Ok(json!({}))
            }
            Action::Input => {
                self.send(input(method, p)?)?;
                Ok(json!({}))
            }
            Action::Evaluate => {
                let expression = field(p, "expression")?;
                if expression == "globalThis" {
                    return Ok(
                        json!({"result":{"type":"object","objectId":format!("global:{}",self.document)}}),
                    );
                }
                // Evaluate the script itself, so a page CSP need not permit eval().
                let script =
                    format!("if (location.origin !== {origin}) throw new Error();\n{expression}");
                self.evaluate(script, deadline).map(remote)
            }
            Action::Invoke => {
                let (id, invoke) = if method == "Runtime.callFunctionOn" {
                    invocation(p, self.document)?
                } else {
                    let id = p["backendNodeId"]
                        .as_u64()
                        .filter(|id| *id > 0)
                        .ok_or(Failure::Stale)?;
                    (id, "null".into())
                };
                let wait = p["awaitPromise"] == true;
                let script = format!(
                    "({RUNTIME})({origin},{key},{},{id},{invoke},{wait})",
                    json!(method)
                );
                let mut value = self.evaluate(script, deadline)?;
                if wait && value["pending"] == true {
                    let poll = format!(
                        r#"(() => {{
                        const state = globalThis[{key} + '_task']
                        if (!state || location.origin !== {origin}) return {{failure:'stale_ref'}}
                        if (!state.ready) return {{pending:true}}
                        delete globalThis[{key} + '_task']
                        return state.value
                    }})()"#
                    );
                    while value["pending"] == true {
                        if Instant::now() >= deadline {
                            return Err(Failure::Timeout);
                        }
                        std::thread::sleep(Duration::from_millis(20));
                        value = self.evaluate(poll.clone(), deadline)?;
                    }
                }
                match value["failure"].as_str() {
                    Some("stale_ref") => Err(Failure::Stale),
                    Some("not_allowed") => Err(Failure::Denied),
                    Some(_) => Err(Failure::Invalid),
                    None if !wait && value.get("exceptionDetails").is_some() => {
                        Err(Failure::Invalid)
                    }
                    None if value.is_object() => Ok(value),
                    None => Err(Failure::Invalid),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_browser_limits_devtools_and_requires_control_for_page_actions() {
        for method in [
            "DOM.setFileInputFiles",
            "Network.getAllCookies",
            "Browser.close",
            "Target.createTarget",
        ] {
            assert_eq!(action(method, true), Err(Failure::Denied));
        }
        for method in [
            "Runtime.evaluate",
            "Runtime.callFunctionOn",
            "Input.dispatchMouseEvent",
            "DOM.focus",
            "Page.captureScreenshot",
            "Accessibility.getFullAXTree",
        ] {
            assert_eq!(action(method, false), Err(Failure::Denied));
            assert!(action(method, true).is_ok());
        }
    }

    #[test]
    fn maps_logical_coordinates_dom_buttons_wheels_and_modifiers() {
        let mouse = |params| input("Input.dispatchMouseEvent", &params).unwrap();
        let down = mouse(
            json!({"type":"mousePressed","x":1.5,"y":2.25,"button":"right","buttons":2,"modifiers":9}),
        );
        assert!(
            matches!(down, Command::Pointer {kind,x,y,button:2,buttons:2,modifiers:9} if kind=="down" && x==1.5 && y==2.25)
        );
        let wheel = mouse(json!({"type":"mouseWheel","x":20,"y":10,"deltaX":-12,"deltaY":40}));
        assert!(matches!(wheel, Command::Wheel{dx,dy,..} if dx == -12. && dy == 40.));
        assert!(
            input(
                "Input.dispatchMouseEvent",
                &json!({"type":"mousePressed","x":0,"y":0,"button":"bad"})
            )
            .is_err()
        );
        assert!(
            input(
                "Input.dispatchKeyEvent",
                &json!({"type":"keyUp","key":"K","modifiers":16})
            )
            .is_err()
        );
    }

    #[test]
    fn preserves_key_identity_and_commits_text_without_simulating_keystrokes() {
        let key = input(
            "Input.dispatchKeyEvent",
            &json!({"type":"rawKeyDown","key":"a","code":"KeyA","modifiers":2}),
        )
        .unwrap();
        assert!(
            matches!(key, Command::Key{down:true, key, code, modifiers:2, repeat:false, clipboard:None} if key=="a" && code=="KeyA")
        );
        let paste = input("Input.dispatchKeyEvent",
            &json!({"type":"rawKeyDown","key":"v","code":"KeyV","modifiers":2,"clipboard":{"Paste":"injected"}}),
        ).unwrap();
        assert!(matches!(
            paste,
            Command::Key {
                clipboard: None,
                ..
            }
        ));
        let text = input("Input.insertText", &json!({"text":"\u{4f60}\u{597d}"})).unwrap();
        assert!(
            matches!(text,Command::Ime{kind,text} if kind=="commit" && text=="\u{4f60}\u{597d}")
        );
    }

    #[test]
    fn rejects_stale_globals_and_non_value_arguments() {
        let mut p = json!({"objectId":"global:2","functionDeclaration":"() => 42"});
        assert_eq!(invocation(&p, 3), Err(Failure::Stale));
        p["objectId"] = json!("node:12");
        p["arguments"] = json!([{"objectId":"global:3"}]);
        assert_eq!(invocation(&p, 3), Err(Failure::Invalid));
    }
}
