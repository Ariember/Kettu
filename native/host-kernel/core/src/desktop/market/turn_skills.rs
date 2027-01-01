//! Reads only installed copies, scoped to the requesting agent.
use super::{
    native_skill,
    storage::{self, SkillAgents, StoredSkill},
};
use serde_json::{Value, json};
use std::{collections::HashSet, path::Path};

type ResultOf<T> = Result<T, &'static str>;

fn installed(profile: &Path, raw: &Value, agent: &str) -> ResultOf<Vec<StoredSkill>> {
    let mut settings = storage::load_effective_settings(profile, raw)?;
    if let Some(managed) = settings.raw_obj.get("managedSkills") {
        for row in managed["skills"].as_array().ok_or("request_failed")? {
            let skill = storage::parse_stored_skill(row).ok_or("request_failed")?;
            if settings.skills.iter().any(|s| s.id == skill.id) {
                return Err("conflict");
            }
            settings.skills.push(skill);
        }
    }
    settings.skills.retain(|s| {
        s.on && !s.is_plugin()
            && match &s.agents {
                SkillAgents::All => true,
                SkillAgents::List(ids) => ids.iter().any(|id| id == agent),
            }
    });
    Ok(settings.skills)
}

fn read(profile: &Path, s: &StoredSkill) -> ResultOf<Value> {
    let dir = storage::managed_skill_dir(profile, s);
    for ancestor in dir.ancestors().take_while(|d| *d != profile) {
        if !storage::validate_profile_dir(ancestor)? {
            return Err("skill_unavailable");
        }
    }
    let tree = storage::read_skill_tree(&dir)?.ok_or("skill_unavailable")?;
    Ok(json!({"name":s.name,"id":s.id,"text":tree.skill_md,"truncated":tree.truncated}))
}

pub fn agent_skill(
    profile: &Path,
    raw: &Value,
    agent: &str,
    name: Option<&str>,
) -> ResultOf<Value> {
    let skills = installed(profile, raw, agent)?;
    if let Some(key) = name {
        // A managed skill must never shadow an Oinas guide.
        if key.starts_with("kettu-") {
            return native_skill(profile, raw, name);
        }
        let mut found = skills.iter().filter(|s| s.name == key || s.id == key);
        let Some(skill) = found.next() else {
            return native_skill(profile, raw, name);
        };
        if found.next().is_some() {
            return Err("conflict");
        }
        return read(profile, skill);
    }
    let mut out = native_skill(profile, raw, None)?;
    out["skills"]
        .as_array_mut()
        .ok_or("request_failed")?
        .extend(
            skills
                .iter()
                .filter(|s| !s.name.starts_with("kettu-"))
                .map(|s| json!({"id":s.id,"name":s.name,"description":s.description})),
        );
    Ok(out)
}

pub fn required_skills(
    profile: &Path,
    raw: &Value,
    agent: &str,
    required: &[String],
) -> ResultOf<String> {
    let mut context = String::new();
    let mut seen = HashSet::new();
    for key in required {
        let skill = agent_skill(profile, raw, agent, Some(key))?;
        let name = skill["name"].as_str().ok_or("skill_unavailable")?;
        if !seen.insert(name.to_string()) {
            continue;
        }
        let body = skill["text"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .ok_or("skill_unavailable")?;
        if skill["truncated"] == true || context.len() + body.len() > 128 * 1024 {
            return Err("skill_too_large");
        }
        context.push_str(&format!("<skill name=\"{name}\">\n{body}\n</skill>\n"));
    }
    Ok(context)
}

#[test]
fn required_skills_respect_agent_grants_and_the_installed_copy() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path();
    let raw = json!({"version":1,"marketplace":{"skills":[{
        "name":"audit","description":"checks","id":"local:audit","on":true,
        "source":"local","origin":"local","agents":["codex"]
    }]}});
    let skill = installed(profile, &raw, "codex").unwrap().pop().unwrap();
    let path = storage::managed_skill_dir(profile, &skill);
    std::fs::create_dir_all(&path).unwrap();
    std::fs::write(path.join("SKILL.md"), "Audit the diff").unwrap();
    let keys = ["audit".into(), "local:audit".into()];
    let prompt = required_skills(profile, &raw, "codex", &keys).unwrap();
    assert_eq!(prompt.matches("Audit the diff").count(), 1);
    assert!(required_skills(profile, &raw, "pi", &keys).is_err());
}
