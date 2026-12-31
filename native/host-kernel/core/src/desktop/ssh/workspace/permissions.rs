//! Permission questions and elicitation forms, projected from the remote
//! schema. Keys and enum values never cross into the desktop protocol.
use super::*;
use sha2::{Digest, Sha256};

const INVALID_ANSWERS: &str = "invalid_permission_answers";
const INVALID_FORM: &str = "invalid_permission_form";
const LIMIT: usize = 10_000;

fn text(value: &Value, limit: usize) -> Option<&str> {
    value
        .as_str()
        .filter(|s| !s.trim().is_empty() && !s.contains('\0') && utf16_len(s) <= limit)
}

fn questions(raw: &Value) -> Option<Vec<Value>> {
    let items = raw.as_array()?;
    if items.is_empty() || items.len() > 20 {
        return None;
    }
    items.iter().map(|q|{
        let header=q["header"].as_str()?;
        let question=q["question"].as_str()?;
        let allows=q["allowsText"].as_bool()?;
        let options=q["options"].as_array()?;
        if (header.trim().is_empty() && question.trim().is_empty()) || (options.is_empty() && !allows) {
            return None
        }
        let options=options.iter().map(|option|{
            let mut out=json!({"label":text(&option["label"],LIMIT)?});
            if let Some(description)=option.get("description"){
                out["description"]=json!(description.as_str()?);
            }
            Some(out)
        }).collect::<Option<Vec<_>>>()?;
        Some(json!({"header":header,"question":question,"allowsText":allows,"multiSelect":q["multiSelect"].as_bool()?,
            "secret":q["secret"].as_bool()?,"options":options}))
    }).collect()
}

fn form(raw: &Value) -> Option<Vec<Value>> {
    let fields = raw.as_array()?;
    if fields.len() > 100 {
        return None;
    }
    let mut keys = HashSet::new();
    fields.iter().map(|f|{
        if !keys.insert(text(&f["key"],200)?){return None}
        let kind=f["type"].as_str()?;
        let mut options=Vec::new();
        let mut field=json!({"type":kind,"required":f["required"].as_bool()?});
        let bounds=match kind {
            "number"=>{
                if f["integer"].as_bool()? {field["type"]=json!("integer");}
                Some(("minimum","maximum"))
            }
            "text"=>{
                if let Some(format)=f.get("format"){
                    if !matches!(format.as_str(),Some("email"|"uri"|"date"|"date-time")){return None}
                    field["type"]=format.clone();
                }
                Some(("minLength","maxLength"))
            }
            "boolean"=>{
                options=vec![json!({"label":"true"}),json!({"label":"false"})];
                None
            }
            "choice"|"choices"=>{
                let mut values=HashSet::new();
                for choice in f["choices"].as_array()? {
                    let value=choice["value"].as_str()?;
                    if !values.insert(value) || utf16_len(value)>if kind=="choice"{LIMIT}else{1000}{return None}
                    options.push(json!({"label":text(&choice["label"],LIMIT)?}));
                }
                if options.is_empty(){return None}
                (kind=="choices").then_some(("minItems","maxItems"))
            }
            _=>return None
        };
        if let Some((low,high))=bounds{
            for (name,key) in [("min",low),("max",high)] {
                if let Some(v)=f.get(key){
                    if !v.is_number() || kind!="number" && v.as_u64().is_none(){return None}
                    field[name]=json!(v.to_string());
                }
            }
        }
        let description=match f.get("description"){Some(v)=>v.as_str()?,None=>""};
        Some(json!({"header":text(&f["title"],LIMIT)?,"question":description,
            "multiSelect":kind=="choices","allowsText":matches!(kind,"text"|"number"),"secret":false,
            "options":options,"field":field}))
    }).collect()
}

pub(super) fn structured(entry: &Value) -> bool {
    let p = &entry["permission"];
    !p["questions"].is_null() || !p["elicitation"].is_null() || !entry["elicitation"].is_null()
}

pub(super) fn project(session: &str, entry: &Value, original: &Value) -> Option<Value> {
    let permission = &entry["permission"];
    if !structured(entry)
        || !entry["permissionResult"].is_null()
        || !permission["plan"].is_null()
        || permission["requestId"] != original["request"]
    {
        return None;
    }
    parse_entry_id_str(permission["requestId"].as_str()?).ok()?;
    let opts = permission["options"].as_array()?;
    let mut card = original.clone();
    card.as_object_mut()?.remove("unsupported");
    let elicitation = &permission["elicitation"];
    if !permission["questions"].is_null() {
        if !elicitation.is_null() || !entry["elicitation"].is_null() {
            return None;
        }
        card["questions"] = Value::Array(questions(&permission["questions"])?);
        card["options"] = json!([]);
    } else if elicitation["kind"] == "url" {
        use crate::desktop::history::review::{
            authorization_origin, sanitize_authorization_server,
        };
        let server = sanitize_authorization_server(elicitation["server"].as_str())?;
        let target = elicitation["url"].as_str()?;
        if !elicitation["message"].is_string()
            || elicitation.get("fields").is_some()
            || entry.get("question").is_some()
            || entry.get("elicitation").is_some_and(|e| {
                !e.is_null()
                    && (e["kind"] != "url"
                        || e["server"] != elicitation["server"]
                        || e.get("url").is_some_and(|url| url != target))
            })
        {
            return None;
        }
        let mut ids = HashSet::new();
        let mut kinds = HashSet::new();
        let mut reject = None;
        for option in opts {
            let id = option["id"].as_str()?;
            let kind = option["kind"].as_str()?;
            parse_entry_id_str(id).ok()?;
            if !ids.insert(id)
                || !kinds.insert(kind)
                || !matches!(kind, "allow_once" | "reject_once")
                || option.get("note").is_some_and(|v| v != false)
            {
                return None;
            }
            if kind == "reject_once" {
                reject = Some(id)
            }
        }
        // A remote host may never open a URL on the desktop. Do not include
        // upstream labels, descriptions, or the URL in this projection.
        card["title"] = json!(server);
        card["detail"] = json!("");
        card["options"] = json!([{"id":reject?,"kind":"reject_once","name":"Decline"}]);
        card["authorization"] =
            json!({"server":server,"origin":authorization_origin(target),"canOpen":false});
    } else {
        let server = text(&elicitation["server"], LIMIT)?;
        if elicitation["kind"] != "form"
            || elicitation.get("url").is_some()
            || !elicitation["message"].is_string()
        {
            return None;
        }
        if let Some(e) = entry.get("elicitation")
            && !e.is_null()
            && (e["kind"] != "form" || e["server"] != server || e.get("url").is_some())
        {
            return None;
        }
        let mut kinds = HashSet::new();
        let mut ids = HashSet::new();
        let mut options = Vec::new();
        for opt in opts {
            let id = opt["id"].as_str()?;
            parse_entry_id_str(id).ok()?;
            let kind = opt["kind"].as_str()?;
            if !matches!(kind, "allow_once" | "reject_once")
                || !kinds.insert(kind)
                || !ids.insert(id)
                || opt.get("note").is_some_and(|v| v != false)
            {
                return None;
            }
            let mut option = json!({"id":id,"name":text(&opt["name"],LIMIT)?,"kind":kind});
            if let Some(description) = opt.get("description") {
                option["description"] = json!(description.as_str()?);
            }
            options.push(option);
        }
        if !kinds.contains("allow_once") {
            return None;
        }
        card["form"] = json!(server);
        card["questions"] = Value::Array(form(&elicitation["fields"])?);
        card["options"] = Value::Array(options);
    }
    // Include the private mapping so a label reused for a new value cannot
    // authorize the new request before GPUI paints its replacement.
    card["binding"] = binding(session, entry, &card)?;
    Some(card)
}

fn binding(session: &str, entry: &Value, card: &Value) -> Option<Value> {
    let mut projection = card.clone();
    projection.as_object_mut()?.remove("binding");
    let bytes = serde_json::to_vec(&(session, projection, &entry["permission"])).ok()?;
    if bytes.len() > MAX_REQUEST_BYTES {
        return None;
    }
    Some(json!(format!("{:x}", Sha256::digest(bytes))))
}

fn in_range(value: f64, f: &Value, min: &str, max: &str) -> bool {
    f[min].as_f64().is_none_or(|m| value >= m) && f[max].as_f64().is_none_or(|m| value <= m)
}

fn format_valid(format: Option<&str>, value: &str) -> bool {
    match format {
        None => true,
        Some("email") => value.split_once('@').is_some_and(|(user, host)| {
            !user.is_empty()
                && !host.is_empty()
                && !host.contains('@')
                && !value.contains(char::is_whitespace)
        }),
        Some("uri") => {
            reqwest::Url::parse(value).is_ok_and(|u| matches!(u.scheme(), "http" | "https"))
        }
        Some("date" | "date-time") => {
            let Some(date) = value.get(..10) else {
                return false;
            };
            if !date
                .parse::<jiff::civil::Date>()
                .is_ok_and(|d| d.year() >= 100 && d.to_string() == date)
            {
                return false;
            }
            if format == Some("date") {
                return value.len() == 10;
            }
            static TIME: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
            TIME.get_or_init(||regex::Regex::new(r"(?i)^T([01][0-9]|2[0-3]):[0-5][0-9](:[0-5][0-9](\.[0-9]+)?)?(Z|[+-]([01][0-9]|2[0-3]):[0-5][0-9])$").unwrap()).is_match(&value[10..])
        }
        _ => false,
    }
}

fn field_value(field: &Value, choices: &[usize], typed: Option<&str>) -> Option<Value> {
    match field["type"].as_str()? {
        "boolean" => Some(json!(*choices.first()? == 0)),
        "choice" => Some(field["choices"][*choices.first()?]["value"].clone()),
        "choices" if in_range(choices.len() as f64, field, "minItems", "maxItems") => {
            Some(Value::Array(
                choices
                    .iter()
                    .map(|&i| field["choices"][i]["value"].clone())
                    .collect(),
            ))
        }
        "number" => {
            let n = typed?.trim().parse::<f64>().ok()?;
            if !n.is_finite() || !in_range(n, field, "minimum", "maximum") {
                return None;
            }
            if n.fract() == 0.0 {
                return (n.abs() <= MAX_SAFE_GENERATION as f64).then(|| json!(n as i64));
            }
            (field["integer"] != true).then(|| json!(n))
        }
        "text" => {
            let s = typed?;
            (in_range(s.chars().count() as f64, field, "minLength", "maxLength")
                && format_valid(field["format"].as_str(), s))
            .then(|| json!(s))
        }
        _ => None,
    }
}

fn answers(card: &Value, fields: Option<&Value>, input: &Value) -> Option<Value> {
    let questions = card["questions"].as_array()?;
    let items = input.as_array()?;
    if items.len() > questions.len() {
        return None;
    }
    let mut seen = HashSet::new();
    let mut values = json!({});
    for item in items {
        check_allowed_keys(item.as_object()?, &["question", "choices", "text"]).ok()?;
        let index = usize::try_from(item["question"].as_u64()?).ok()?;
        if !seen.insert(index) {
            return None;
        }
        let q = questions.get(index)?;
        let options = q["options"].as_array()?;
        let arr = item["choices"].as_array()?;
        if arr.len() > 100 {
            return None;
        }
        let mut choices = Vec::new();
        for choice in arr {
            let idx = usize::try_from(choice.as_u64()?).ok()?;
            if idx >= options.len() || choices.contains(&idx) {
                return None;
            }
            choices.push(idx);
        }
        let typed = match item.get("text") {
            Some(value) if q["allowsText"] == true => Some(text(value, LIMIT)?),
            Some(_) => return None,
            None => None,
        };
        let n = choices.len() + usize::from(typed.is_some());
        if n == 0 || n > 1 && q["multiSelect"] != true {
            return None;
        }
        if let Some(schema) = fields {
            let f = &schema[index];
            values[f["key"].as_str()?] = field_value(f, &choices, typed)?;
        }
    }
    if let Some(schema) = fields {
        if schema
            .as_array()?
            .iter()
            .enumerate()
            .any(|(i, f)| f["required"] == true && !seen.contains(&i))
        {
            return None;
        }
        Some(values)
    } else {
        Some(input.clone())
    }
}

pub(super) fn response(
    session: &str,
    entry: &Value,
    card: &Value,
    choice: &Map<String, Value>,
) -> Result<Value, &'static str> {
    let mut params = json!({"sessionId":session,"requestId":card["request"]});
    if choice.get("binding") != card.get("binding")
        || !card["binding"].is_string()
        || binding(session, entry, card).as_ref() != card.get("binding")
    {
        return Err("permission_request_mismatch");
    }
    if !entry["permission"]["questions"].is_null() {
        if ["note", "fields", "option"]
            .iter()
            .any(|k| choice.contains_key(*k))
        {
            return Err(INVALID_ANSWERS);
        }
        params["answers"] = answers(card, None, choice.get("answers").ok_or(INVALID_ANSWERS)?)
            .ok_or(INVALID_ANSWERS)?;
    } else {
        let option = choice
            .get("option")
            .and_then(Value::as_str)
            .ok_or("permission_option_missing")?;
        let picked = card["options"]
            .as_array()
            .and_then(|list| list.iter().find(|v| v["id"] == option))
            .ok_or("permission_option_missing")?;
        if choice.contains_key("note") || choice.contains_key("answers") {
            return Err(INVALID_FORM);
        }
        if picked["kind"] == "allow_once" {
            let schema = &entry["permission"]["elicitation"]["fields"];
            params["values"] = answers(
                card,
                Some(schema),
                choice.get("fields").ok_or(INVALID_FORM)?,
            )
            .ok_or(INVALID_FORM)?;
        } else {
            if choice.contains_key("fields") {
                return Err(INVALID_FORM);
            }
            params["optionId"] = json!(option);
        }
    }
    Ok(params)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(permission: Value) -> (RemoteThreadReplica, Value) {
        let payload = json!({"session":{"id":"s","status":"awaiting_permission"},"entries":[
            {"kind":"tool","id":"tool","title":"Confirm","status":"pending","permission":permission}]});
        let (replica, frame) =
            RemoteThreadReplica::from_snapshot(1, 2, "s", &payload, None).unwrap();
        let card = frame["messages"][0].clone();
        assert_eq!(card["kind"], "permission");
        assert!(card["binding"].is_string(), "{card}");
        (replica, card)
    }

    fn choose(
        replica: &RemoteThreadReplica,
        card: &Value,
        mut value: Value,
    ) -> Result<Value, &'static str> {
        value["binding"] = card["binding"].clone();
        replica.choose(
            "tool",
            "req",
            value.as_object().unwrap(),
            value["binding"].as_str(),
            None,
        )
    }

    #[test]
    fn remote_url_only_allows_declining_the_painted_request() {
        let mut perm = json!({"requestId":"req","options":[
            {"id":"ok","kind":"allow_once","name":"secret"},
            {"id":"no","kind":"reject_once","name":"secret","description":"secret"}
        ],"elicitation":{"kind":"url","server":"provider","message":"secret","url":"https://example.test/login?code=secret"}});
        let (replica, card) = request(perm.clone());
        assert_eq!(
            card["authorization"],
            json!({"server":"provider","origin":"https://example.test","canOpen":false})
        );
        assert!(!card.to_string().contains("secret"));
        assert_eq!(
            choose(&replica, &card, json!({"option":"ok"})),
            Err("permission_option_missing")
        );
        assert_eq!(
            choose(&replica, &card, json!({"option":"no"})).unwrap()["optionId"],
            "no"
        );
        perm["elicitation"]["url"] = json!("https://example.test/login?code=changed");
        let (new_replica, _) = request(perm);
        assert_eq!(
            choose(&new_replica, &card, json!({"option":"no"})),
            Err("permission_request_mismatch")
        );
    }

    #[test]
    fn questions_validate_indices_and_reject_replayed_or_mixed_answers() {
        let (mut replica, card) = request(json!({"requestId":"req","options":[],"questions":[{
            "header":"Target","question":"Choose one","multiSelect":false,"allowsText":true,
            "secret":false,"options":[{"label":"test"},{"label":"dev"}]
        }]}));
        let input = json!({"answers":[{"question":0,"choices":[1]}]});
        let response = choose(&replica, &card, input.clone()).unwrap();
        assert_eq!(
            response,
            json!({"sessionId":"s","requestId":"req","answers":input["answers"]})
        );
        for value in [
            json!({"answers":[{"question":1,"choices":[0]}]}),
            json!({"answers":[{"question":0,"choices":[2]}]}),
            json!({"answers":[{"question":0,"choices":[0,1]}]}),
            json!({"answers":[{"question":0,"choices":[1],"text":"another"}]}),
            json!({"answers":[{"question":0,"choices":[0]},{"question":0,"choices":[1]}]}),
            json!({"answers":input["answers"],"option":"ok"}),
        ] {
            assert_eq!(choose(&replica, &card, value), Err(INVALID_ANSWERS));
        }
        replica.mark_permission_answered("req", "tool");
        assert_eq!(
            choose(&replica, &card, input),
            Err("permission_already_answered")
        );
    }

    #[test]
    fn form_binds_private_keys_validates_required_and_converts_typed_fields() {
        let mut perm = json!({"requestId":"req",
        "options":[{"id":"ok","kind":"allow_once","name":"OK"},{"id":"no","kind":"reject_once","name":"No"}],
        "elicitation":{"kind":"form","server":"service","message":"fill", "fields":[
            {"key":"hidden-key","type":"choice","title":"Region","required":true,"choices":[{"label":"One","value":"hidden-value"}]},
            {"key":"count","type":"number","title":"Count","integer":true,"minimum":1,"maximum":4,"required":true},
            {"key":"silent","type":"boolean","title":"Quiet","required":false}
        ]}});
        let (replica, card) = request(perm.clone());
        assert_eq!(card["form"], "service");
        assert!(!card.to_string().contains("hidden-"));
        let mut value = json!({"option":"ok","fields":[{"question":0,"choices":[0]},{"question":1,"choices":[],"text":"2"},{"question":2,"choices":[1]}]});
        assert_eq!(
            choose(&replica, &card, value.clone()).unwrap(),
            json!({"sessionId":"s","requestId":"req","values":{"hidden-key":"hidden-value","count":2,"silent":false}})
        );
        assert_eq!(
            choose(&replica, &card, json!({"option":"no"})).unwrap()["optionId"],
            "no"
        );
        assert_eq!(
            choose(&replica, &card, json!({"option":"ok","fields":[]})),
            Err(INVALID_FORM)
        );
        perm["elicitation"]["fields"][0]["choices"][0]["value"] = json!("changed");
        let (new_replica, new_card) = request(perm);
        assert_ne!(new_card["binding"], card["binding"]);
        assert_eq!(
            choose(&new_replica, &card, value.clone()),
            Err("permission_request_mismatch")
        );
        value["fields"][1]["text"] = json!("1.5");
        assert_eq!(choose(&replica, &card, value), Err(INVALID_FORM));
    }
}
