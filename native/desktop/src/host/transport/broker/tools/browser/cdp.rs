use super::*;

fn viewport(args: &Value) -> ResultOf<Value> {
    let side = |field: &str| {
        args[field]
            .as_u64()
            .filter(|n| (320..=2560).contains(n))
            .ok_or("invalid_request")
    };
    let (w, h, mobile) = match args["size"].as_str() {
        Some(_) if args.get("width").is_some() || args.get("height").is_some() => {
            return Err("invalid_request");
        }
        Some("desktop") => (1280, 800, false),
        Some("tablet") => (768, 1024, true),
        Some("phone") => (390, 844, true),
        None => (side("width")?, side("height")?, false),
        _ => return Err("invalid_request"),
    };
    Ok(json!({"width":w,"height":h,"deviceScaleFactor":1,"mobile":mobile}))
}

#[test]
fn browser_viewport_presets_and_custom_bounds() {
    assert_eq!(viewport(&json!({"size":"phone"})).unwrap()["width"], 390);
    assert_eq!(
        viewport(&json!({"width":320,"height":2560})).unwrap()["mobile"],
        false
    );
    for args in [
        json!({}),
        json!({"size":"tablet","width":400}),
        json!({"width":319,"height":480}),
    ] {
        assert!(viewport(&args).is_err())
    }
}

impl Page {
    pub(super) fn record(&mut self, method: &str, data: &Value) {
        let (log, mut entry) = match method {
            "Runtime.consoleAPICalled" | "Log.entryAdded" => {
                let text = if method == "Log.entryAdded" {
                    data["entry"]["text"].as_str().unwrap_or("").to_string()
                } else {
                    data["args"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|v| v["value"].as_str())
                        .take(20)
                        .collect::<Vec<_>>()
                        .join(" ")
                };
                (
                    &mut self.console,
                    json!({"level":data["type"].as_str().unwrap_or("log"),"text":redact_tool_text(&text.chars().take(1000).collect::<String>())}),
                )
            }
            "Network.requestWillBeSent" | "Network.responseReceived" => {
                let field = if method == "Network.requestWillBeSent" {
                    "request"
                } else {
                    "response"
                };
                let Some(mut target) = data[field]["url"].as_str().and_then(|v| url(v).ok()) else {
                    return;
                };
                target.set_query(None);
                target.set_fragment(None);
                (
                    &mut self.requests,
                    json!({"url":target.as_str(),"method":data[field]["method"],"status":data[field]["status"]}),
                )
            }
            _ => return,
        };
        entry["document"] = json!(self.document);
        if log.len() >= 200 {
            log.pop_front();
        }
        log.push_back(entry);
    }
}

impl Operation {
    pub(super) fn cdp(&self, method: &str, params: Value) -> ResultOf<Value> {
        self.request(json!({"op":"cdp","method":method,"params":params}))
    }

    fn eval(&self, element: Option<&str>, function: &str, params: Vec<Value>) -> ResultOf<Value> {
        let answer = if let Some(node) = element {
            let id = *self.active()?.nodes.get(node).ok_or("stale_ref")?;
            let object = self.cdp("DOM.resolveNode", json!({"backendNodeId":id}))?;
            let object = object["object"]["objectId"].as_str().ok_or("stale_ref")?;
            let args = params
                .into_iter()
                .map(|value| json!({"value":value}))
                .collect::<Vec<_>>();
            self.cdp("Runtime.callFunctionOn",json!({"objectId":object,"functionDeclaration":format!("function(...args){{return ({function})(this,...args)}}"),"arguments":args,"returnByValue":true,"awaitPromise":true,"userGesture":true}))?
        } else {
            let expression = format!("({function})(...{})", Value::Array(params));
            self.cdp("Runtime.evaluate",json!({"expression":expression,"returnByValue":true,"awaitPromise":true,"userGesture":true}))?
        };
        if !answer["exceptionDetails"].is_null() {
            return Err("evaluation_failed");
        }
        Ok(answer["result"]["value"].clone())
    }

    fn snapshot(&self) -> ResultOf<Value> {
        let tree = self.cdp("Accessibility.getFullAXTree", json!({}))?;
        let mut refs = HashMap::new();
        let mut text = String::new();
        for item in tree["nodes"].as_array().ok_or("invalid_result")? {
            if item["ignored"] == true {
                continue;
            }
            let role = item["role"]["value"].as_str().unwrap_or("");
            let name = item["name"]["value"].as_str().unwrap_or("");
            if name.is_empty() && matches!(role, "generic" | "none" | "InlineTextBox") {
                continue;
            }
            if text.len() > 80_000 {
                text.push_str("[truncated]\n");
                break;
            }
            if let Some(id) = item["backendDOMNodeId"].as_u64() {
                let key = format!("e{}", next());
                text.push_str(&format!("[{key}] "));
                refs.insert(key, id);
            }
            text.push_str(role);
            text.push(' ');
            text.extend(name.chars().take(800));
            text.push('\n');
        }
        let mut p = self.active()?;
        p.nodes = refs;
        Ok(
            json!({"url":public_address(&p.url),"title":redact_tool_text(&p.title),"snapshot":redact_tool_text(&text)}),
        )
    }

    fn key(&self, raw: &str) -> ResultOf<()> {
        let mut parts = raw.split('+').collect::<Vec<_>>();
        let key = parts.pop().ok_or("invalid_request")?;
        let mut modifiers = 0;
        for part in parts {
            modifiers |= match part {
                "Control" | "Ctrl" => 2,
                "Alt" => 1,
                "Meta" => 4,
                "Shift" => 8,
                _ => return Err("invalid_request"),
            };
        }
        let code = match key {
            "Enter" => 13,
            "Tab" => 9,
            "Escape" => 27,
            "Backspace" => 8,
            "Delete" => 46,
            "Space" => 32,
            "ArrowLeft" => 37,
            "ArrowRight" => 39,
            "ArrowUp" => 38,
            "ArrowDown" => 40,
            "Home" => 36,
            "End" => 35,
            "PageUp" => 33,
            "PageDown" => 34,
            v if v.len() == 1 && v.is_ascii() => v.as_bytes()[0].to_ascii_uppercase(),
            _ => return Err("invalid_request"),
        };
        let text = if modifiers & !8 != 0 {
            ""
        } else {
            match key {
                "Enter" => "\r",
                "Space" => " ",
                _ if key.len() == 1 => key,
                _ => "",
            }
        };
        for kind in ["keyDown", "keyUp"] {
            self.cdp(
                "Input.dispatchKeyEvent",
                json!({"type":kind,"modifiers":modifiers,"key":key,
                "windowsVirtualKeyCode":code,"text":if kind=="keyDown"{text}else{""}}),
            )?;
        }
        Ok(())
    }

    fn rect(&self, node: Option<&str>) -> ResultOf<Value> {
        let rect=self.eval(node,"el=>{el.scrollIntoView({block:'center',inline:'center'}); const r=el.getBoundingClientRect(); return {x:r.x,y:r.y,width:r.width,height:r.height}}",vec![])?;
        if rect["width"].as_f64().unwrap_or(0.) <= 0. || rect["height"].as_f64().unwrap_or(0.) <= 0.
        {
            return Err("stale_ref");
        }
        Ok(rect)
    }

    fn screenshot(&self, args: &Value) -> ResultOf<Value> {
        let mut params = json!({"format":"png"});
        let node = args["ref"].as_str();
        if node.is_some() || args["full_page"] == true {
            let mut clip = if node.is_some() {
                let mut rect = self.rect(node)?;
                let metrics = self.cdp("Page.getLayoutMetrics", json!({}))?;
                let view = &metrics["cssVisualViewport"];
                rect["x"] = json!(
                    rect["x"].as_f64().ok_or("invalid_result")?
                        + view["pageX"].as_f64().ok_or("invalid_result")?
                );
                rect["y"] = json!(
                    rect["y"].as_f64().ok_or("invalid_result")?
                        + view["pageY"].as_f64().ok_or("invalid_result")?
                );
                rect
            } else {
                self.cdp("Page.getLayoutMetrics", json!({}))?["cssContentSize"].clone()
            };
            let w = clip["width"].as_f64().ok_or("invalid_result")?.min(8000.);
            let h = clip["height"].as_f64().ok_or("invalid_result")?.min(8000.);
            clip["width"] = json!(w);
            clip["height"] = json!(h);
            clip["scale"] = json!((2000. / w.max(h)).min(1.));
            params["clip"] = clip;
            params["captureBeyondViewport"] = json!(true);
        }
        let photo = self.cdp("Page.captureScreenshot", params)?;
        let image = photo["data"]
            .as_str()
            .filter(|s| s.starts_with("iVBORw0KGgo"))
            .ok_or("invalid_result")?;
        let p = self.active()?;
        Ok(
            json!({"content":[{"type":"image","data":image,"mimeType":"image/png"}],"structuredContent":{"url":public_address(&p.url),"title":redact_tool_text(&p.title)}}),
        )
    }

    fn act(&self, name: &str, args: &Value) -> ResultOf<Value> {
        let node = args["ref"].as_str();
        match name {
            "browser_navigate" | "browser_navigate_back" | "browser_reload" => {
                for domain in ["Network.enable", "Runtime.enable", "Log.enable"] {
                    self.cdp(domain, json!({}))?;
                }
                let op = match name {
                    "browser_reload" => "reload",
                    "browser_navigate_back" => "back",
                    _ => "navigate",
                };
                self.request(json!({"op":op,"url":args["url"]}))?;
                let page = self.active()?;
                if page.failed
                    || page.url.is_empty()
                    || url(&page.url)?.origin().ascii_serialization() != page.origin
                {
                    return Err("navigation_failed");
                }
            }
            "browser_snapshot" => {}
            "browser_resize" => {
                let size = viewport(args)?;
                self.cdp("Emulation.setDeviceMetricsOverride", size.clone())?;
                let mut page = self.snapshot()?;
                page["viewport"] = size;
                return Ok(page);
            }
            "browser_evaluate" => {
                return Ok(
                    json!({"result":self.eval(node,args["function"].as_str().ok_or("invalid_request")?,vec![])?}),
                );
            }
            "browser_click" => {
                let rect = self.rect(node)?;
                let x = rect["x"].as_f64().ok_or("invalid_result")?
                    + rect["width"].as_f64().ok_or("invalid_result")? / 2.;
                let y = rect["y"].as_f64().ok_or("invalid_result")?
                    + rect["height"].as_f64().ok_or("invalid_result")? / 2.;
                let count = if args["double"] == true { 2 } else { 1 };
                for i in 1..=count {
                    for kind in ["mousePressed", "mouseReleased"] {
                        self.cdp("Input.dispatchMouseEvent",json!({"type":kind,"x":x,"y":y,"button":args["button"].as_str().unwrap_or("left"),"clickCount":i}))?;
                    }
                }
            }
            "browser_type" => {
                if self.eval(node,"el=>{if(el.type==='password'||el.disabled||el.readOnly)return false;el.focus();el.select?.();return true}",vec![])?!=true{return Err("operation_restricted")}
                let text = args["text"].as_str().ok_or("invalid_request")?;
                if args["slowly"] == true {
                    if text.chars().count() > 1000 {
                        return Err("invalid_request");
                    }
                    for ch in text.chars() {
                        self.cdp("Input.insertText", json!({"text":ch}))?;
                    }
                } else if text.is_empty() {
                    self.key("Backspace")?
                } else {
                    self.cdp("Input.insertText", json!({"text":text}))?;
                }
                if args["submit"] == true {
                    self.key("Enter")?;
                }
            }
            "browser_press_key" => self.key(args["key"].as_str().ok_or("invalid_request")?)?,
            "browser_scroll" => {
                let amount = args["amount"].as_i64().unwrap_or(600);
                let (x, y) = match args["direction"].as_str() {
                    Some("up") => (0, -amount),
                    Some("down") => (0, amount),
                    Some("left") => (-amount, 0),
                    _ => (amount, 0),
                };
                self.eval(
                    node,
                    if node.is_some() {
                        "(el,x,y)=>el.scrollBy(x,y)"
                    } else {
                        "(x,y)=>window.scrollBy(x,y)"
                    },
                    vec![json!(x), json!(y)],
                )?;
            }
            "browser_select_option" => {
                self.eval(node,"(el,values)=>{if(el.tagName!=='SELECT'||el.disabled||(!el.multiple&&values.length>1))throw Error();const options=Array.from(el.options);if(!values.every(v=>options.some(o=>o.value===v&&!o.disabled)))throw Error();for(const o of options)o.selected=values.includes(o.value);for(const type of ['input','change'])el.dispatchEvent(new Event(type,{bubbles:true}))}",vec![args["values"].clone()])?;
            }
            "browser_wait_for" => {
                if args.as_object().is_none_or(|o| o.is_empty()) {
                    return Err("invalid_request");
                }
                let start = Instant::now();
                let duration = args["time"].as_f64().unwrap_or(30.);
                loop {
                    let elapsed = start.elapsed().as_secs_f64();
                    if !args["text"].is_null() || !args["text_gone"].is_null() {
                        if self.eval(None,"(shown,gone)=>{const text=document.body?.innerText||'';return (!shown||text.includes(shown))&&(!gone||!text.includes(gone))}",vec![args["text"].clone(),args["text_gone"].clone()])?==true {break}
                        if elapsed >= duration {
                            return Err("timeout");
                        }
                    } else if elapsed >= duration {
                        break;
                    }
                    drop(self.active()?);
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
            "browser_network_requests" | "browser_console_messages" => {
                let p = self.active()?;
                let console = name == "browser_console_messages";
                let entries = if console { &p.console } else { &p.requests };
                let list: Vec<_> = entries
                    .iter()
                    .filter(|v| args["since_navigation"] != true || v["document"] == p.document)
                    .collect();
                return Ok(if console {
                    json!({"messages":list})
                } else {
                    json!({"requests":list})
                });
            }
            "browser_ask_user" => {
                let mut p = lock(&self.page)?;
                let reason = args["reason"].as_str().ok_or("invalid_request")?;
                if p.completed_step.as_deref() == Some(reason) && p.control == "agent" {
                    p.completed_step = None;
                    drop(p);
                    let mut response = self.snapshot()?;
                    response["outcome"] = json!("done");
                    return Ok(response);
                }
                if p.control == "asks" && p.reason != reason {
                    return Err("user_has_control");
                }
                if !matches!(p.control, "agent" | "asks") || p.closed || self.cancel.is_cancelled()
                {
                    return Err("browser_stopped");
                }
                p.reason = reason.to_owned();
                p.set_control("asks", &self.responses)?;
                drop(p);
                let start = Instant::now();
                loop {
                    let mut p = lock(&self.page)?;
                    if p.closed || self.cancel.is_cancelled() {
                        return Err("cancelled");
                    }
                    if p.control == "idle" {
                        p.completed_step = None;
                        p.set_control("agent", &self.responses)?;
                        break;
                    }
                    if start.elapsed() >= Duration::from_secs(20) {
                        return Ok(json!({"waiting":true}));
                    }
                    drop(p);
                    std::thread::sleep(Duration::from_millis(100));
                }
                let mut response = self.snapshot()?;
                response["outcome"] = json!("done");
                return Ok(response);
            }
            _ => return Err("unsupported_op"),
        }
        self.snapshot()
    }

    pub(super) fn run(&self, name: &str, args: &Value) -> ToolResult {
        if name == "browser_take_screenshot" {
            return match self.screenshot(args) {
                Ok(data) => Ok(data),
                Err(e) => result(Err(e)),
            };
        }
        result(self.act(name, args))
    }
}
