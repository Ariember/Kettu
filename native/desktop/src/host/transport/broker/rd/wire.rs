use super::*;

fn keys(v: &Value, allowed: &[&str]) -> bool {
    v.as_object()
        .is_some_and(|map| map.keys().all(|k| allowed.contains(&k.as_str())))
}

fn valid_input(v: &Value) -> bool {
    let coords = || {
        ["x", "y"]
            .iter()
            .all(|k| v[*k].as_f64().is_some_and(|n| (0.0..=1.0).contains(&n)))
    };
    let optional = || (v.get("x").is_none() && v.get("y").is_none()) || coords();
    let delta = |k: &str| v[k].as_f64().is_some_and(|n| n.abs() <= 10_000.0);
    if let Some(modifiers) = v.get("modifiers")
        && !modifiers.as_array().is_some_and(|items| {
            items.len() <= 4
                && items
                    .iter()
                    .all(|m| matches!(m.as_str(), Some("meta" | "ctrl" | "alt" | "shift")))
        })
    {
        return false;
    }
    match v["kind"].as_str() {
        Some("mouseMove") => keys(v, &["kind", "x", "y"]) && coords(),
        Some("mouseMoveRel") => keys(v, &["kind", "dx", "dy"]) && delta("dx") && delta("dy"),
        Some("mouseButton") => {
            keys(v, &["kind", "x", "y", "button", "action", "modifiers"])
                && optional()
                && matches!(v["button"].as_str(), Some("left" | "right" | "middle"))
                && matches!(
                    v["action"].as_str(),
                    Some("down" | "up" | "click" | "doubleClick")
                )
        }
        Some("wheel") => {
            keys(v, &["kind", "deltaX", "deltaY", "x", "y"])
                && delta("deltaX")
                && delta("deltaY")
                && optional()
        }
        Some("key") => {
            keys(v, &["kind", "code", "action", "modifiers"])
                && v["code"].as_str().is_some_and(|s| {
                    (1..=32).contains(&s.len())
                        && s.as_bytes()[0].is_ascii_alphabetic()
                        && s.bytes().all(|b| b.is_ascii_alphanumeric())
                })
                && matches!(v["action"].as_str(), Some("down" | "up" | "press"))
        }
        Some("text") => {
            keys(v, &["kind", "text"])
                && v["text"]
                    .as_str()
                    .is_some_and(|s| (1..=4096).contains(&s.len()))
        }
        _ => false,
    }
}

pub(super) fn validate(data: &Value) -> ResultOf<&str> {
    let action = data["action"].as_str().ok_or("invalid_request")?;
    let fields: &[&str] = match action {
        "list" => &["action", "refresh"],
        "open" => &[
            "action",
            "hostId",
            "quality",
            "displayIndex",
            "bypassP2pBackoff",
        ],
        "close" | "takeOver" | "releaseAll" | "requestKeyframe" | "clipboardFocus"
        | "clipboardPaste" => &["action", "sessionSeq"],
        "setMode" => &["action", "sessionSeq", "mode"],
        "setQuality" => &["action", "sessionSeq", "quality"],
        "selectDisplay" => &["action", "sessionSeq", "displayIndex"],
        "input" => &["action", "sessionSeq", "event"],
        "pause" => &["action", "sessionSeq", "paused"],
        "ack" => &["action", "sessionSeq", "seq", "decodeMs"],
        _ => return Err("unsupported_op"),
    };
    if !keys(data, fields) {
        return Err("unexpected_field");
    }
    if fields.contains(&"sessionSeq")
        && (action != "close" || data.get("sessionSeq").is_some())
        && data["sessionSeq"]
            .as_u64()
            .is_none_or(|s| s == 0 || s > u32::MAX as u64)
    {
        return Err("invalid_request");
    }
    let valid = match action {
        "list" => data.get("refresh").is_none_or(Value::is_boolean),
        "open" => {
            data["hostId"].as_str().is_some_and(|s| {
                !s.trim().is_empty() && s.len() <= 128 && !s.chars().any(char::is_control)
            }) && data.get("bypassP2pBackoff").is_none_or(Value::is_boolean)
        }
        "pause" => data["paused"].is_boolean(),
        "setMode" => matches!(data["mode"].as_str(), Some("view" | "control")),
        "input" => valid_input(&data["event"]),
        "ack" => {
            data["seq"].as_u64().is_some_and(|n| n <= u32::MAX as u64)
                && data
                    .get("decodeMs")
                    .is_none_or(|v| v.as_f64().is_some_and(|n| (0.0..=60_000.0).contains(&n)))
        }
        _ => true,
    };
    if !valid
        || ((action == "setQuality" || data.get("quality").is_some())
            && !matches!(
                data["quality"].as_str(),
                Some("auto" | "smooth" | "crisp" | "native")
            ))
        || ((action == "selectDisplay" || data.get("displayIndex").is_some())
            && data["displayIndex"].as_u64().is_none_or(|n| n > 15))
    {
        return Err("invalid_request");
    }
    Ok(action)
}

pub(super) fn clean(v: &Value, limit: usize) -> String {
    v.as_str()
        .unwrap_or("")
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(limit)
        .collect()
}

pub(super) fn displays(v: &Value) -> Value {
    Value::Array(
        v.as_array()
            .into_iter()
            .flatten()
            .filter_map(|d| {
                let index = d["index"].as_u64().filter(|n| *n <= 15)?;
                let id = d["id"].as_u64().filter(|n| *n < (1 << 53))?;
                let width = d["width"].as_u64().filter(|n| (1..=32768).contains(n))?;
                let height = d["height"].as_u64().filter(|n| (1..=32768).contains(n))?;
                let scale = d["scaleFactor"]
                    .as_f64()
                    .filter(|n| *n > 0.0 && *n <= 16.0)?;
                let primary = d["primary"].as_bool()?;
                let name = clean(&d["name"], 80);
                Some(json!({"id":id,"index":index,
            "name":if name.is_empty(){format!("Display {}",index+1)}else{name},
            "width":width,"height":height,"scaleFactor":scale,"primary":primary}))
            })
            .take(16)
            .collect(),
    )
}

pub(super) fn controller(v: &Value) -> Value {
    let id = clean(&v["viewerId"], 64);
    if id.is_empty() {
        return Value::Null;
    }
    json!({"viewerId":id,"deviceName":clean(&v["deviceName"],80),
        "via":match v["via"].as_str(){Some(s@("p2p"|"relay"|"local"))=>s,_=>"direct"}})
}

pub(super) fn notice(v: &Value) -> Option<&str> {
    v.as_str().filter(|s| {
        matches!(
            *s,
            "uipi_blocked"
                | "uipi_cleared"
                | "permission_lost"
                | "encoder_fallback"
                | "display_asleep"
                | "no_active_display"
                | "screen_saver_view_only"
                | "screen_saver_protected"
                | "screen_saver_active"
                | "screen_saver_cleared"
                | "screen_locked"
                | "screen_unlocked"
        )
    })
}

pub(super) fn encode(msg: &Value) -> ResultOf<Vec<u8>> {
    let mut packet = vec![0; 4];
    serde_json::to_writer(&mut packet, msg).map_err(|_| "invalid_frame")?;
    let len = packet.len() - 4;
    if len > 65_536 {
        return Err("frame_too_large");
    }
    packet[..4].copy_from_slice(&(len as u32).to_be_bytes());
    Ok(packet)
}

#[derive(Default)]
pub(super) struct Decoder {
    pending: Vec<u8>,
}

impl Decoder {
    pub(super) fn read(
        &mut self,
        bytes: &[u8],
        video: bool,
        mut accept: impl FnMut(&[u8]) -> ResultOf<()>,
    ) -> ResultOf<()> {
        self.pending.extend_from_slice(bytes);
        let (header, max) = if video {
            (24, 4 * 1024 * 1024)
        } else {
            (4, 65_536)
        };
        let mut offset = 0;
        while self.pending.len() - offset >= header {
            let p = &self.pending[offset..];
            if video && (p[0] != 1 || p[2] > 15 || p[8] > 0 || p[9] > 31) {
                return Err("invalid_frame");
            }
            let n = u32::from_be_bytes(
                p[header - 4..header]
                    .try_into()
                    .map_err(|_| "invalid_frame")?,
            ) as usize;
            if n > max {
                return Err("frame_too_large");
            }
            if n == 0 {
                return Err("invalid_frame");
            }
            if p.len() < header + n {
                break;
            }
            accept(&p[..header + n])?;
            offset += header + n;
        }
        self.pending.drain(..offset);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn open_cannot_request_control_or_supply_lane_metadata() {
        assert_eq!(
            validate(&json!({"action":"open","hostId":"h","mode":"control"})),
            Err("unexpected_field")
        );
        assert_eq!(
            validate(&json!({"action":"open","hostId":"h","viewerId":"v"})),
            Err("unexpected_field")
        );
        assert_eq!(
            validate(&json!({"action":"open","hostId":"h","quality":"auto"})),
            Ok("open")
        );
    }

    #[test]
    fn input_is_bounded_and_typed() {
        assert!(valid_input(
            &json!({"kind":"key","code":"KeyA","action":"down","modifiers":["ctrl"]})
        ));
        assert!(!valid_input(
            &json!({"kind":"key","code":"KeyA","action":"down","payload":1})
        ));
        assert!(!valid_input(
            &json!({"kind":"wheel","deltaX":1,"deltaY":-10001})
        ));
        assert!(!valid_input(&json!({"kind":"mouseMove","x":-0.1,"y":0.5})));
        assert!(!valid_input(
            &json!({"kind":"text","text":"a".repeat(4097)})
        ));
    }

    #[test]
    fn control_frames_can_be_split_or_coalesced() {
        let packet = encode(&json!({"type":"video.requestKeyframe"})).unwrap();
        let mut d = Decoder::default();
        let mut count = 0;
        d.read(&packet[..3], false, |_| panic!("partial frame"))
            .unwrap();
        d.read(&[&packet[3..], &packet[..]].concat(), false, |frame| {
            assert_eq!(frame, packet.as_slice());
            count += 1;
            Ok(())
        })
        .unwrap();
        assert_eq!(count, 2);
        assert_eq!(
            d.read(&u32::MAX.to_be_bytes(), false, |_| Ok(())),
            Err("frame_too_large")
        );
    }
}
