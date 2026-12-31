//! Workflow YAML schema parser, validator, tool checker, and AST inspector.
//!
//! Faithfully mirrors `src/agent-host/workflow/format.ts`,
//! `src/shared/workflow.ts`, and `src/shared/workflow-ast.ts` (`inspectWorkflowYaml`,
//! `defaultWorkflowYaml`) for both `format: 1` and `format: 2` workflows.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use super::state::{KnownTools, StepPick, WORKFLOW_FILE_BYTES, is_valid_listing_id, utf16_len};
use super::yaml::{YamlError, YamlValue, parse_yaml_core};

pub(super) const DEFAULT_WORKFLOW_YAML: &str = r#"format: 2
name: Feature Delivery Flow
short_name: Feature
description: Plan the interface, implement and verify, then review before shipping.
steps:
  - id: plan
    name: Design & Contract
    mode: review
    output: document
    prompt: |
      Analyze the codebase and write a concise implementation plan document.
    next: implement
    options:
      model_hint: Architecture and scope decisions; prefer a strong reasoning model.
  - id: implement
    name: Implement & Test
    mode: auto
    prompt: |
      Implement the approved plan cleanly and run unit/type checks.
    next: review
    options:
      model_hint: Standard implementation and verification; a balanced model works well.
  - id: review
    name: Cross Code Review
    mode: auto
    prompt: |
      Review the diff for regressions, edge cases and tests; send back if issues remain.
    branches:
      - label: Done
        end: done
      - label: Needs changes
        to: implement
    options:
      review_of: [implement]
      model_hint: Cross-check with a different model or agent than the implementer.
"#;

pub(super) const WORKFLOW_FORMAT_V1: i64 = 1;
pub(super) const WORKFLOW_FORMAT_V2: i64 = 2;
pub(super) const MAX_WORKFLOW_STEPS: usize = 30;
pub(super) const MAX_OUTCOMES: usize = 8;
pub(super) const MAX_TOOLS: usize = 20;
pub(super) const DEFAULT_SEND_BACK_LIMIT: i64 = 3;
pub(super) const MAX_SEND_BACK_LIMIT: i64 = 20;
pub(super) const MAX_WORKFLOW_PARALLEL: i64 = 12;
pub(super) const MAX_TASK_STEPS: i64 = 3;
pub(super) const MAX_WORKFLOW_ROUNDS: i64 = 500;
pub(super) const MAX_WORKFLOW_DURATION_MINUTES: i64 = 10_080;
pub(super) const WORKFLOW_NAME_CHARS: usize = 80;
pub(super) const WORKFLOW_SHORT_NAME_CHARS: usize = 32;
pub(super) const WORKFLOW_DESCRIPTION_CHARS: usize = 2_000;
pub(super) const STEP_PREFIX_CHARS: usize = 32;
pub(super) const STEP_PROMPT_CHARS: usize = 20_000;
pub(super) const STEP_HINT_CHARS: usize = 500;
pub(super) const STEP_HOST_CHARS: usize = 120;
pub(super) const STEP_PROJECT_CHARS: usize = 500;
pub(super) const STEP_INPUT_PLACEHOLDER_CHARS: usize = 240;
pub(super) const STEP_INPUT_CHOICE_CHARS: usize = 80;
pub(super) const MAX_STEP_INPUT_CHOICES: usize = 12;
pub(super) const MAX_STEP_ALLOWED_PATHS: usize = 20;
pub(super) const STEP_ALLOWED_PATH_CHARS: usize = 260;
const STEP_ID_MAX: usize = 40;
const OUTCOME_CHARS: usize = 60;
const MAX_LOCALES: usize = 20;
const MAX_TAGS: usize = 12;
const TAG_CHARS: usize = 32;
const MAX_PROBLEMS_RECORDED: usize = 50;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct WorkflowProblem {
    pub(super) at: String,
    pub(super) message: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct StepTools {
    pub(super) mcp: Vec<String>,
    pub(super) skills: Vec<String>,
}

impl Default for StepTools {
    fn default() -> Self {
        Self {
            mcp: Vec::new(),
            skills: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub(super) struct StepInputConfig {
    pub(super) placeholder: Option<String>,
    pub(super) allow_attachments: Option<bool>,
    pub(super) required: Option<bool>,
    pub(super) choices: Option<Vec<String>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct WorkflowOutcome {
    pub(super) name: String,
    pub(super) to: Vec<String>,
    pub(super) end: Option<String>, // "done" | "dropped"
    pub(super) limit: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct WorkflowStep {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) prefix: Option<String>,
    pub(super) mode: String,   // "auto" | "input" | "collab" | "review"
    pub(super) output: String, // "note" | "document"
    pub(super) prompt: String,
    pub(super) input: Option<StepInputConfig>,
    pub(super) by: String,      // "agent" | "you"
    pub(super) hand_in: String, // "document" | "outcome" | "note"
    pub(super) outcomes: Vec<WorkflowOutcome>,
    pub(super) you_review: bool,
    pub(super) interactive: bool,
    pub(super) hint: Option<String>,
    pub(super) review_of: Vec<String>,
    pub(super) tools: StepTools,
    pub(super) role: Option<String>,
    pub(super) host: Option<String>,
    pub(super) project: Option<String>,
    #[allow(dead_code)]
    pub(super) permission: Option<String>,
    #[allow(dead_code)]
    pub(super) allowed_paths: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Workflow {
    pub(super) format: i64,
    pub(super) name: String,
    pub(super) short_name: Option<String>,
    pub(super) description: String,
    pub(super) when: Option<String>,
    pub(super) send_back_limit: i64,
    pub(super) parallel: Option<i64>,
    pub(super) max_rounds: Option<i64>,
    pub(super) max_duration_minutes: Option<i64>,
    pub(super) steps: Vec<WorkflowStep>,
}

#[derive(Clone, Debug)]
pub(super) struct WorkflowRead {
    pub(super) workflow: Option<Workflow>,
    pub(super) problems: Vec<WorkflowProblem>,
}

#[derive(Clone, Debug)]
pub(super) struct WorkflowAstStep {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) mode: String,
    pub(super) output: String,
    pub(super) prompt: String,
    pub(super) role: String,
    pub(super) host: String,
    pub(super) project: String,
    pub(super) hint: String,
    pub(super) you_review: bool,
    pub(super) tools: StepTools,
    pub(super) outcomes: Vec<WorkflowOutcome>,
}

#[derive(Clone, Debug)]
pub(super) struct WorkflowAstView {
    pub(super) format: Option<i64>,
    pub(super) name: String,
    pub(super) short_name: String,
    pub(super) description: String,
    pub(super) when: String,
    pub(super) send_back_limit: i64,
    pub(super) max_rounds: Option<i64>,
    pub(super) max_duration_minutes: Option<i64>,
    pub(super) locales_count: usize,
    pub(super) has_comments: bool,
    pub(super) steps: Vec<WorkflowAstStep>,
    pub(super) workflow: Option<Workflow>,
    pub(super) problems: Vec<WorkflowProblem>,
}

#[derive(Clone, Debug)]
pub(super) struct WorkflowAstInspection {
    pub(super) view: Option<WorkflowAstView>,
    pub(super) syntax_error: Option<String>,
}

pub(super) fn is_local_host_alias(host: Option<&str>) -> bool {
    match host {
        None => true,
        Some(h) => {
            let norm = h.trim().to_ascii_lowercase();
            norm.is_empty() || matches!(norm.as_str(), "local" | "self" | "this")
        }
    }
}

pub(super) fn is_valid_step_id(id: &str) -> bool {
    if id.is_empty() || id.len() > STEP_ID_MAX {
        return false;
    }
    let bytes = id.as_bytes();
    if !bytes[0].is_ascii_lowercase() {
        return false;
    }
    let mut prev_dash = false;
    for &b in &bytes[1..] {
        if b == b'-' {
            if prev_dash {
                return false;
            }
            prev_dash = true;
        } else if b.is_ascii_lowercase() || b.is_ascii_digit() {
            prev_dash = false;
        } else {
            return false;
        }
    }
    !prev_dash
}

pub(super) fn is_valid_tool_name(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.is_empty() || bytes.len() > 128 {
        return false;
    }
    bytes[0].is_ascii_alphanumeric()
        && bytes[1..]
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'/' | b'-'))
}

pub(super) fn market_tool_ref(kind: &str, reference: &str) -> bool {
    if let Some(rest) = reference.strip_prefix("kettu:")
        && is_valid_listing_id(rest)
    {
        return true;
    }
    if kind == "mcp" {
        // REGISTRY_REF = /^[A-Za-z0-9.-]+\/[A-Za-z0-9._-]+$/
        let Some((left, right)) = reference.split_once('/') else {
            return false;
        };
        !left.is_empty()
            && !right.is_empty()
            && left
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
            && right
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    } else {
        // SKILL_CATALOG_REF = /^[A-Za-z0-9._-]+\/[A-Za-z0-9._-]+:[A-Za-z0-9._-]+$/
        let Some((before_colon, after_colon)) = reference.split_once(':') else {
            return false;
        };
        let Some((owner, repo)) = before_colon.split_once('/') else {
            return false;
        };
        let ok = |part: &str| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        };
        ok(owner) && ok(repo) && ok(after_colon)
    }
}

/// Parses and validates a workflow YAML source. Returns `Err("needs_host")` only
/// when the YAML uses an unsupported exotic YAML construct so the caller can
/// delegate cleanly before any mutation.
pub(super) fn parse_workflow(source: &str) -> Result<WorkflowRead, &'static str> {
    if source.len() > WORKFLOW_FILE_BYTES {
        return Ok(WorkflowRead {
            workflow: None,
            problems: vec![WorkflowProblem {
                at: String::new(),
                message: format!("the file is larger than {} KB", WORKFLOW_FILE_BYTES / 1024),
            }],
        });
    }
    let doc = match parse_yaml_core(source) {
        Ok(doc) => doc,
        Err(YamlError::NeedsHost) => return Err("needs_host"),
        Err(YamlError::AliasNotAllowed) => {
            return Ok(WorkflowRead {
                workflow: None,
                problems: vec![WorkflowProblem {
                    at: String::new(),
                    message: "YAML aliases are not allowed".to_owned(),
                }],
            });
        }
        Err(YamlError::Syntax(reason)) => {
            let first_line = reason.lines().next().unwrap_or(&reason);
            return Ok(WorkflowRead {
                workflow: None,
                problems: vec![WorkflowProblem {
                    at: String::new(),
                    message: format!("not valid YAML: {first_line}"),
                }],
            });
        }
    };

    let mut p = Problems::default();
    let workflow = read_workflow(&doc.value, &mut p);
    if workflow.is_none() || !p.list.is_empty() {
        let problems = if p.list.is_empty() {
            vec![WorkflowProblem {
                at: String::new(),
                message: "not a workflow".to_owned(),
            }]
        } else {
            p.list
        };
        return Ok(WorkflowRead {
            workflow: None,
            problems,
        });
    }
    Ok(WorkflowRead {
        workflow,
        problems: Vec::new(),
    })
}

/// Inspects a draft YAML matching `inspectWorkflowYaml` in `src/shared/workflow-ast.ts`
/// for the `workflows.validate` action.
pub(super) fn inspect_workflow_yaml(source: &str) -> Result<WorkflowAstInspection, &'static str> {
    if source.len() > WORKFLOW_FILE_BYTES {
        return Ok(WorkflowAstInspection {
            view: None,
            syntax_error: Some(format!(
                "the file is larger than {} KB",
                WORKFLOW_FILE_BYTES / 1024
            )),
        });
    }
    let doc = match parse_yaml_core(source) {
        Ok(doc) => doc,
        Err(YamlError::NeedsHost) => return Err("needs_host"),
        Err(YamlError::AliasNotAllowed) => {
            return Ok(WorkflowAstInspection {
                view: None,
                syntax_error: Some("YAML aliases are not allowed".to_owned()),
            });
        }
        Err(YamlError::Syntax(reason)) => {
            return Ok(WorkflowAstInspection {
                view: None,
                syntax_error: Some(reason.lines().next().unwrap_or(&reason).to_owned()),
            });
        }
    };

    let Some(root_map) = doc.value.as_map() else {
        return Ok(WorkflowAstInspection {
            view: None,
            syntax_error: Some("the file must be a mapping".to_owned()),
        });
    };

    let mut p = Problems::default();
    let strict_workflow = read_workflow(&doc.value, &mut p);
    let format = doc.value.map_get("format").and_then(YamlValue::as_i64);
    let is_v2 = format == Some(WORKFLOW_FORMAT_V2);

    let name = doc
        .value
        .map_get("name")
        .and_then(YamlValue::as_str)
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();
    let short_name = doc
        .value
        .map_get("short_name")
        .and_then(YamlValue::as_str)
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();
    let description = doc
        .value
        .map_get("description")
        .and_then(YamlValue::as_str)
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();
    let when = doc
        .value
        .map_get("when")
        .and_then(YamlValue::as_str)
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();

    let (send_back_limit, max_rounds, max_duration_minutes) = if is_v2 {
        let lim = doc.value.map_get("limits");
        (
            lim.and_then(|l| l.map_get("send_back"))
                .and_then(YamlValue::as_i64)
                .filter(|&n| (1..=MAX_SEND_BACK_LIMIT).contains(&n))
                .unwrap_or(DEFAULT_SEND_BACK_LIMIT),
            lim.and_then(|l| l.map_get("max_rounds"))
                .and_then(YamlValue::as_i64)
                .filter(|&n| (1..=MAX_WORKFLOW_ROUNDS).contains(&n)),
            lim.and_then(|l| l.map_get("max_minutes"))
                .and_then(YamlValue::as_i64)
                .filter(|&n| (1..=MAX_WORKFLOW_DURATION_MINUTES).contains(&n)),
        )
    } else {
        (
            doc.value
                .map_get("send_back_limit")
                .and_then(YamlValue::as_i64)
                .filter(|&n| (1..=MAX_SEND_BACK_LIMIT).contains(&n))
                .unwrap_or(DEFAULT_SEND_BACK_LIMIT),
            doc.value
                .map_get("max_rounds")
                .and_then(YamlValue::as_i64)
                .filter(|&n| (1..=MAX_WORKFLOW_ROUNDS).contains(&n)),
            doc.value
                .map_get("max_duration_minutes")
                .and_then(YamlValue::as_i64)
                .filter(|&n| (1..=MAX_WORKFLOW_DURATION_MINUTES).contains(&n)),
        )
    };

    let locales_count = doc
        .value
        .map_get("locales")
        .and_then(YamlValue::as_map)
        .map(|m| m.len())
        .unwrap_or(0);

    let mut ast_steps = Vec::new();
    let mut best_effort_steps = Vec::new();
    if let Some(steps_seq) = doc.value.map_get("steps").and_then(YamlValue::as_seq) {
        for raw_step in steps_seq.iter().take(MAX_WORKFLOW_STEPS) {
            if let Some((ast_step, wf_step)) = extract_best_effort_step(raw_step, is_v2) {
                ast_steps.push(ast_step);
                best_effort_steps.push(wf_step);
            }
        }
    }

    let best_effort_workflow = if let Some(wf) = strict_workflow {
        Some(wf)
    } else if !best_effort_steps.is_empty() && !root_map.is_empty() {
        Some(Workflow {
            format: format.unwrap_or(WORKFLOW_FORMAT_V2),
            name: if name.is_empty() {
                "Untitled".to_owned()
            } else {
                name.clone()
            },
            short_name: (!short_name.is_empty()).then_some(short_name.clone()),
            description: description.clone(),
            when: (!when.is_empty()).then_some(when.clone()),
            send_back_limit,
            parallel: None,
            max_rounds,
            max_duration_minutes,
            steps: best_effort_steps,
        })
    } else {
        None
    };

    Ok(WorkflowAstInspection {
        view: Some(WorkflowAstView {
            format,
            name,
            short_name,
            description,
            when,
            send_back_limit,
            max_rounds,
            max_duration_minutes,
            locales_count,
            has_comments: doc.has_comments,
            steps: ast_steps,
            workflow: best_effort_workflow,
            problems: p.list,
        }),
        syntax_error: None,
    })
}

fn extract_best_effort_step(
    raw: &YamlValue,
    is_v2: bool,
) -> Option<(WorkflowAstStep, WorkflowStep)> {
    let _ = raw.as_map()?;
    let id = raw
        .map_get("id")
        .and_then(YamlValue::as_str)
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())?;
    let name = raw
        .map_get("name")
        .and_then(YamlValue::as_str)
        .map(|s| s.trim().to_owned())
        .unwrap_or_else(|| id.clone());
    let prompt = raw
        .map_get("prompt")
        .and_then(YamlValue::as_str)
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();

    let (
        mode,
        output,
        by,
        hand_in,
        you_review,
        interactive,
        hint,
        review_of,
        tools,
        role,
        host,
        project,
        outcomes,
    ) = if is_v2 {
        let mode = raw
            .map_get("mode")
            .and_then(YamlValue::as_str)
            .filter(|m| matches!(*m, "auto" | "input" | "collab" | "review"))
            .unwrap_or("auto")
            .to_owned();
        let output = raw
            .map_get("output")
            .and_then(YamlValue::as_str)
            .filter(|o| matches!(*o, "note" | "document"))
            .unwrap_or("note")
            .to_owned();
        let mut outcomes = Vec::new();
        if let Some(next) = raw.map_get("next") {
            if let Some(s) = next.as_str() {
                if s == "done" || s == "dropped" {
                    outcomes.push(WorkflowOutcome {
                        name: "Done".to_owned(),
                        to: Vec::new(),
                        end: Some(s.to_owned()),
                        limit: None,
                    });
                } else if !s.trim().is_empty() {
                    outcomes.push(WorkflowOutcome {
                        name: "Done".to_owned(),
                        to: vec![s.trim().to_owned()],
                        end: None,
                        limit: None,
                    });
                }
            } else if let Some(arr) = next.as_seq() {
                let targets: Vec<String> = arr
                    .iter()
                    .filter_map(YamlValue::as_str)
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .collect();
                if !targets.is_empty() {
                    outcomes.push(WorkflowOutcome {
                        name: "Done".to_owned(),
                        to: targets,
                        end: None,
                        limit: None,
                    });
                }
            }
        } else if let Some(branches) = raw.map_get("branches").and_then(YamlValue::as_seq) {
            for b in branches.iter().take(MAX_OUTCOMES) {
                if let Some(label) = b.map_get("label").and_then(YamlValue::as_str) {
                    let to = extract_string_or_list(b.map_get("to"));
                    let end = b
                        .map_get("end")
                        .and_then(YamlValue::as_str)
                        .filter(|e| *e == "done" || *e == "dropped")
                        .map(ToOwned::to_owned);
                    let lim = b.map_get("limit").and_then(YamlValue::as_i64);
                    outcomes.push(WorkflowOutcome {
                        name: label.trim().to_owned(),
                        to,
                        end,
                        limit: lim,
                    });
                }
            }
        }
        let opts = raw.map_get("options");
        let hint = opts
            .and_then(|o| o.map_get("model_hint"))
            .and_then(YamlValue::as_str)
            .map(|s| s.trim().to_owned())
            .unwrap_or_default();
        let review_of = extract_string_or_list(opts.and_then(|o| o.map_get("review_of")));
        let tools = extract_tools_loose(opts.and_then(|o| o.map_get("tools")));
        let role = opts
            .and_then(|o| o.map_get("role"))
            .and_then(YamlValue::as_str)
            .map(|s| s.trim().to_owned())
            .unwrap_or_default();
        let host = opts
            .and_then(|o| o.map_get("host"))
            .and_then(YamlValue::as_str)
            .map(|s| s.trim().to_owned())
            .unwrap_or_default();
        let project = opts
            .and_then(|o| o.map_get("project"))
            .and_then(YamlValue::as_str)
            .map(|s| s.trim().to_owned())
            .unwrap_or_default();
        let by = if mode == "input" { "you" } else { "agent" }.to_owned();
        let you_review = mode == "review";
        let interactive = mode == "collab";
        let hand_in = if output == "document" {
            "document"
        } else if outcomes.len() >= 2 {
            "outcome"
        } else {
            "note"
        }
        .to_owned();
        (
            mode,
            output,
            by,
            hand_in,
            you_review,
            interactive,
            hint,
            review_of,
            tools,
            role,
            host,
            project,
            outcomes,
        )
    } else {
        let by = raw
            .map_get("by")
            .and_then(YamlValue::as_str)
            .filter(|b| *b == "agent" || *b == "you")
            .unwrap_or("agent")
            .to_owned();
        let you_review = raw.map_get("you_review").and_then(YamlValue::as_bool) == Some(true);
        let interactive = raw.map_get("interactive").and_then(YamlValue::as_bool) == Some(true);
        let hand_in = raw
            .map_get("hand_in")
            .and_then(YamlValue::as_str)
            .filter(|h| matches!(*h, "document" | "outcome" | "note"))
            .unwrap_or(if by == "you" { "outcome" } else { "note" })
            .to_owned();
        let mode = if by == "you" {
            "input"
        } else if you_review {
            "review"
        } else if interactive {
            "collab"
        } else {
            "auto"
        }
        .to_owned();
        let output = if hand_in == "document" {
            "document"
        } else {
            "note"
        }
        .to_owned();
        let mut outcomes = Vec::new();
        if let Some(arr) = raw.map_get("outcomes").and_then(YamlValue::as_seq) {
            for o in arr.iter().take(MAX_OUTCOMES) {
                if let Some(oname) = o.map_get("name").and_then(YamlValue::as_str) {
                    let to = extract_string_or_list(o.map_get("to"));
                    let end = o
                        .map_get("end")
                        .and_then(YamlValue::as_str)
                        .filter(|e| *e == "done" || *e == "dropped")
                        .map(ToOwned::to_owned);
                    let lim = o.map_get("limit").and_then(YamlValue::as_i64);
                    outcomes.push(WorkflowOutcome {
                        name: oname.trim().to_owned(),
                        to,
                        end,
                        limit: lim,
                    });
                }
            }
        }
        let hint = raw
            .map_get("hint")
            .and_then(YamlValue::as_str)
            .map(|s| s.trim().to_owned())
            .unwrap_or_default();
        let review_of = extract_string_or_list(raw.map_get("review_of"));
        let tools = extract_tools_loose(raw.map_get("tools"));
        let role = raw
            .map_get("role")
            .and_then(YamlValue::as_str)
            .map(|s| s.trim().to_owned())
            .unwrap_or_default();
        let host = raw
            .map_get("host")
            .and_then(YamlValue::as_str)
            .map(|s| s.trim().to_owned())
            .unwrap_or_default();
        let project = raw
            .map_get("project")
            .and_then(YamlValue::as_str)
            .map(|s| s.trim().to_owned())
            .unwrap_or_default();
        (
            mode,
            output,
            by,
            hand_in,
            you_review,
            interactive,
            hint,
            review_of,
            tools,
            role,
            host,
            project,
            outcomes,
        )
    };

    let ast_step = WorkflowAstStep {
        id: id.clone(),
        name: name.clone(),
        mode: mode.clone(),
        output: output.clone(),
        prompt: prompt.clone(),
        role: role.clone(),
        host: host.clone(),
        project: project.clone(),
        hint: hint.clone(),
        you_review,
        tools: tools.clone(),
        outcomes: outcomes.clone(),
    };
    let wf_step = WorkflowStep {
        id,
        name,
        prefix: None,
        mode,
        output,
        prompt,
        input: None,
        by,
        hand_in,
        outcomes,
        you_review,
        interactive,
        hint: (!hint.is_empty()).then_some(hint),
        review_of,
        tools,
        role: (!role.is_empty()).then_some(role),
        host: (!host.is_empty()).then_some(host),
        project: (!project.is_empty()).then_some(project),
        permission: None,
        allowed_paths: Vec::new(),
    };
    Some((ast_step, wf_step))
}

fn extract_string_or_list(val: Option<&YamlValue>) -> Vec<String> {
    match val {
        Some(YamlValue::String(s)) if !s.trim().is_empty() => vec![s.trim().to_owned()],
        Some(YamlValue::Seq(items)) => items
            .iter()
            .filter_map(YamlValue::as_str)
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect(),
        _ => Vec::new(),
    }
}

fn extract_tools_loose(val: Option<&YamlValue>) -> StepTools {
    let mut out = StepTools::default();
    let Some(v) = val else { return out };
    if let Some(arr) = v.map_get("mcp").and_then(YamlValue::as_seq) {
        out.mcp = arr
            .iter()
            .filter_map(YamlValue::as_str)
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .take(MAX_TOOLS)
            .collect();
    }
    if let Some(arr) = v.map_get("skills").and_then(YamlValue::as_seq) {
        out.skills = arr
            .iter()
            .filter_map(YamlValue::as_str)
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .take(MAX_TOOLS)
            .collect();
    }
    out
}

pub(super) fn tool_problems(
    workflow: &Workflow,
    known: &KnownTools,
    pins: Option<&BTreeMap<String, StepPick>>,
) -> Vec<WorkflowProblem> {
    let mut problems = Vec::new();
    for (index, step) in workflow.steps.iter().enumerate() {
        let pin_host = pins
            .and_then(|p| p.get(&step.id))
            .and_then(|pick| pick.host.as_ref())
            .and_then(|opt| opt.as_deref());
        let target_host = pin_host.or(step.host.as_deref());
        if !is_local_host_alias(target_host) {
            continue;
        }
        for (i, name) in step.tools.mcp.iter().enumerate() {
            if !known.mcp.contains(name) && !market_tool_ref("mcp", name) {
                problems.push(WorkflowProblem {
                    at: format!("steps[{index}].tools.mcp[{i}]"),
                    message: format!("no MCP server \"{name}\" is installed in Oinas"),
                });
            }
        }
        for (i, name) in step.tools.skills.iter().enumerate() {
            if !known.skills.contains(name) && !market_tool_ref("skill", name) {
                problems.push(WorkflowProblem {
                    at: format!("steps[{index}].tools.skills[{i}]"),
                    message: format!("no Skill \"{name}\" is installed in Oinas"),
                });
            }
        }
    }
    problems
}

// ---------------------------------------------------------------------------
// Strict format.ts validator
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Problems {
    list: Vec<WorkflowProblem>,
}

impl Problems {
    fn add(&mut self, at: impl Into<String>, message: impl Into<String>) {
        if self.list.len() < MAX_PROBLEMS_RECORDED {
            self.list.push(WorkflowProblem {
                at: at.into(),
                message: message.into(),
            });
        }
    }
}

fn join_key(path: &str, key: &str) -> String {
    if path.is_empty() {
        key.to_owned()
    } else {
        format!("{path}.{key}")
    }
}

fn join_idx(path: &str, index: usize) -> String {
    format!("{path}[{index}]")
}

fn known_keys(map: &[(String, YamlValue)], path: &str, allowed: &[&str], p: &mut Problems) {
    for (key, _) in map {
        if !allowed.contains(&key.as_str()) {
            p.add(join_key(path, key), "unknown field");
        }
    }
}

fn map_own<'a>(map: &'a [(String, YamlValue)], key: &str) -> Option<&'a YamlValue> {
    map.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

fn has_line_break(s: &str) -> bool {
    s.chars()
        .any(|c| matches!(c, '\r' | '\n' | '\u{2028}' | '\u{2029}'))
}

fn read_text(
    map: &[(String, YamlValue)],
    key: &str,
    path: &str,
    max: usize,
    p: &mut Problems,
    optional: bool,
) -> Option<String> {
    let val = map_own(map, key);
    if val.is_none() || val.is_some_and(YamlValue::is_null) {
        if !optional {
            p.add(join_key(path, key), "is required");
        }
        return None;
    }
    let Some(s) = val.and_then(YamlValue::as_str) else {
        p.add(join_key(path, key), "must be text");
        return None;
    };
    let trimmed = s.trim();
    if trimmed.is_empty() {
        if !optional {
            p.add(join_key(path, key), "must not be empty");
        }
        return None;
    }
    if utf16_len(trimmed) > max {
        p.add(
            join_key(path, key),
            format!("is longer than {max} characters"),
        );
        return None;
    }
    Some(trimmed.to_owned())
}

fn read_single_line_text(
    map: &[(String, YamlValue)],
    key: &str,
    path: &str,
    max: usize,
    p: &mut Problems,
    optional: bool,
) -> Option<String> {
    let val = read_text(map, key, path, max, p, optional)?;
    if has_line_break(&val) {
        p.add(join_key(path, key), "must be one line");
        return None;
    }
    Some(val)
}

fn read_names(val: Option<&YamlValue>, path: &str, p: &mut Problems) -> Vec<String> {
    let Some(val) = val else {
        return Vec::new();
    };
    if val.is_null() {
        return Vec::new();
    }
    let single;
    let list: &[YamlValue] = match val {
        YamlValue::String(_) => {
            single = [val.clone()];
            &single
        }
        YamlValue::Seq(items) => items,
        _ => {
            p.add(path, "must be a step id or a list of them");
            return Vec::new();
        }
    };
    let mut out = Vec::new();
    for (index, item) in list.iter().enumerate() {
        let Some(s) = item.as_str() else {
            p.add(join_idx(path, index), "must be a step id");
            continue;
        };
        if !is_valid_step_id(s) {
            p.add(join_idx(path, index), "must be a step id");
            continue;
        }
        if out.iter().any(|existing| existing == s) {
            p.add(join_idx(path, index), format!("names \"{s}\" twice"));
        } else {
            out.push(s.to_owned());
        }
    }
    out
}

fn read_limit(val: Option<&YamlValue>, path: &str, p: &mut Problems, max: i64) -> Option<i64> {
    let val = val?;
    if val.is_null() {
        return None;
    }
    let Some(n) = val.as_i64() else {
        p.add(path, format!("must be a whole number from 1 to {max}"));
        return None;
    };
    if n < 1 || n > max {
        p.add(path, format!("must be a whole number from 1 to {max}"));
        return None;
    }
    Some(n)
}

fn read_outcome(val: &YamlValue, path: &str, p: &mut Problems) -> Option<WorkflowOutcome> {
    let Some(map) = val.as_map() else {
        p.add(path, "must be a mapping with a name and where it goes");
        return None;
    };
    known_keys(map, path, &["name", "to", "end", "limit"], p);
    let name = read_text(map, "name", path, OUTCOME_CHARS, p, false);
    let to = read_names(map_own(map, "to"), &join_key(path, "to"), p);
    let end_val = map_own(map, "end");
    let mut end = None;
    if let Some(ev) = end_val
        && !ev.is_null()
    {
        if let Some(s) = ev.as_str()
            && (s == "done" || s == "dropped")
        {
            end = Some(s.to_owned());
        } else {
            p.add(join_key(path, "end"), "must be done or dropped");
        }
    }
    if to.is_empty()
        && end.is_none()
        && (end_val.is_none() || end_val.is_some_and(YamlValue::is_null))
    {
        p.add(
            path,
            "needs to (the steps it starts) or end (done or dropped)",
        );
    }
    if !to.is_empty() && end.is_some() {
        p.add(path, "has both to and end; give one");
    }
    let own_limit = read_limit(
        map_own(map, "limit"),
        &join_key(path, "limit"),
        p,
        MAX_SEND_BACK_LIMIT,
    );
    let name = name?;
    Some(WorkflowOutcome {
        name,
        to,
        end,
        limit: own_limit,
    })
}

fn read_branch(val: &YamlValue, path: &str, p: &mut Problems) -> Option<WorkflowOutcome> {
    let Some(map) = val.as_map() else {
        p.add(path, "must be a mapping with a label and where it goes");
        return None;
    };
    known_keys(map, path, &["label", "to", "end", "limit"], p);
    let label = read_text(map, "label", path, OUTCOME_CHARS, p, false);
    let to = read_names(map_own(map, "to"), &join_key(path, "to"), p);
    let end_val = map_own(map, "end");
    let mut end = None;
    if let Some(ev) = end_val
        && !ev.is_null()
    {
        if let Some(s) = ev.as_str()
            && (s == "done" || s == "dropped")
        {
            end = Some(s.to_owned());
        } else {
            p.add(join_key(path, "end"), "must be done or dropped");
        }
    }
    if to.is_empty()
        && end.is_none()
        && (end_val.is_none() || end_val.is_some_and(YamlValue::is_null))
    {
        p.add(
            path,
            "needs to (the steps it starts) or end (done or dropped)",
        );
    }
    if !to.is_empty() && end.is_some() {
        p.add(path, "has both to and end; give one");
    }
    let own_limit = read_limit(
        map_own(map, "limit"),
        &join_key(path, "limit"),
        p,
        MAX_SEND_BACK_LIMIT,
    );
    let label = label?;
    Some(WorkflowOutcome {
        name: label,
        to,
        end,
        limit: own_limit,
    })
}

fn read_tools(val: Option<&YamlValue>, path: &str, p: &mut Problems) -> StepTools {
    let mut tools = StepTools::default();
    let Some(val) = val else {
        return tools;
    };
    if val.is_null() {
        return tools;
    }
    let Some(map) = val.as_map() else {
        p.add(path, "must be a mapping with mcp and skills lists");
        return tools;
    };
    known_keys(map, path, &["mcp", "skills"], p);
    for kind in ["mcp", "skills"] {
        let Some(raw) = map_own(map, kind) else {
            continue;
        };
        if raw.is_null() {
            continue;
        }
        let at = join_key(path, kind);
        let Some(arr) = raw.as_seq() else {
            p.add(&at, "must be a list of names");
            continue;
        };
        if arr.len() > MAX_TOOLS {
            p.add(&at, format!("lists more than {MAX_TOOLS} names"));
        }
        let target = if kind == "mcp" {
            &mut tools.mcp
        } else {
            &mut tools.skills
        };
        for (index, item) in arr.iter().take(MAX_TOOLS).enumerate() {
            let Some(s) = item.as_str() else {
                p.add(join_idx(&at, index), "must be a name");
                continue;
            };
            if !is_valid_tool_name(s) {
                p.add(join_idx(&at, index), "must be a name");
                continue;
            }
            if !target.iter().any(|existing| existing == s) {
                target.push(s.to_owned());
            }
        }
    }
    tools
}

fn read_role(val: Option<&YamlValue>, path: &str, p: &mut Problems) -> Option<String> {
    let val = val?;
    if val.is_null() {
        return None;
    }
    let Some(s) = val.as_str() else {
        p.add(path, "must be a name");
        return None;
    };
    if !is_valid_tool_name(s) {
        p.add(path, "must be a name");
        return None;
    }
    Some(s.to_owned())
}

fn read_step_permission(val: Option<&YamlValue>, path: &str, p: &mut Problems) -> Option<String> {
    let val = val?;
    if val.is_null() {
        return None;
    }
    let Some(s) = val.as_str() else {
        p.add(
            path,
            "must be read-only, ask, accept-edits or auto (workflows cannot grant full-access)",
        );
        return None;
    };
    if !matches!(s, "read-only" | "ask" | "accept-edits" | "auto") {
        p.add(
            path,
            "must be read-only, ask, accept-edits or auto (workflows cannot grant full-access)",
        );
        return None;
    }
    Some(s.to_owned())
}

fn normalize_step_allowed_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || utf16_len(trimmed) > STEP_ALLOWED_PATH_CHARS
        || trimmed.contains('\0')
        || has_line_break(trimmed)
        || trimmed.starts_with('/')
        || trimmed.starts_with('\\')
        || trimmed.starts_with('~')
        || (trimmed.len() >= 2
            && trimmed.as_bytes()[0].is_ascii_alphabetic()
            && trimmed.as_bytes()[1] == b':')
    {
        return None;
    }
    let mut normalized = trimmed.replace('\\', "/");
    while let Some(rest) = normalized.strip_prefix("./") {
        normalized = rest.to_owned();
    }
    let trailing_slash = normalized.ends_with('/');
    let segments: Vec<&str> = normalized
        .split('/')
        .filter(|seg| !seg.is_empty() && *seg != ".")
        .collect();
    if segments.is_empty() || segments.iter().any(|&seg| seg == "..") {
        return None;
    }
    let joined = segments.join("/");
    Some(if trailing_slash {
        format!("{joined}/")
    } else {
        joined
    })
}

fn has_unsupported_path_pattern(entry: &str) -> bool {
    if entry.starts_with('!') {
        return true;
    }
    // Check `{a,b}` brace expansion without `{`/`}`/`/` inside.
    let bytes = entry.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'{' {
            let mut j = i + 1;
            let mut has_comma = false;
            let mut ok = true;
            while j < bytes.len() && bytes[j] != b'}' {
                if bytes[j] == b'{' || bytes[j] == b'/' {
                    ok = false;
                    break;
                }
                if bytes[j] == b',' {
                    has_comma = true;
                }
                j += 1;
            }
            if ok && has_comma && j < bytes.len() && bytes[j] == b'}' {
                return true;
            }
        }
        i += 1;
    }
    false
}

fn read_allowed_paths(val: Option<&YamlValue>, path: &str, p: &mut Problems) -> Vec<String> {
    let Some(val) = val else {
        return Vec::new();
    };
    if val.is_null() {
        return Vec::new();
    }
    let Some(arr) = val.as_seq() else {
        p.add(path, "must be a list of relative file or directory paths");
        return Vec::new();
    };
    if arr.len() > MAX_STEP_ALLOWED_PATHS {
        p.add(
            path,
            format!("lists more than {MAX_STEP_ALLOWED_PATHS} allowed paths"),
        );
    }
    let mut out = Vec::new();
    for (index, item) in arr.iter().take(MAX_STEP_ALLOWED_PATHS).enumerate() {
        let at = join_idx(path, index);
        let Some(clean) = item.as_str().and_then(normalize_step_allowed_path) else {
            p.add(
                at,
                format!(
                    "must be a relative path without .. or absolute roots, up to {STEP_ALLOWED_PATH_CHARS} characters"
                ),
            );
            continue;
        };
        if has_unsupported_path_pattern(&clean) {
            p.add(
                at,
                "uses a pattern that isn’t supported: only the wildcards *, ** and ? work, not a leading ! or a {a,b} list",
            );
            continue;
        }
        if !out.iter().any(|existing| existing == &clean) {
            out.push(clean);
        }
    }
    out
}

fn read_step_input(
    val: Option<&YamlValue>,
    path: &str,
    p: &mut Problems,
) -> Option<StepInputConfig> {
    let val = val?;
    if val.is_null() {
        return None;
    }
    let Some(map) = val.as_map() else {
        p.add(
            path,
            "must be a mapping with placeholder, allow_attachments, required or choices",
        );
        return None;
    };
    known_keys(
        map,
        path,
        &["placeholder", "allow_attachments", "required", "choices"],
        p,
    );
    let placeholder = read_single_line_text(
        map,
        "placeholder",
        path,
        STEP_INPUT_PLACEHOLDER_CHARS,
        p,
        true,
    );
    let allow_attachments = match map_own(map, "allow_attachments") {
        None => None,
        Some(v) => match v.as_bool() {
            Some(b) => Some(b),
            None => {
                p.add(join_key(path, "allow_attachments"), "must be true or false");
                None
            }
        },
    };
    let required = match map_own(map, "required") {
        None => None,
        Some(v) => match v.as_bool() {
            Some(b) => Some(b),
            None => {
                p.add(join_key(path, "required"), "must be true or false");
                None
            }
        },
    };
    let mut choices_out = None;
    if let Some(raw_choices) = map_own(map, "choices")
        && !raw_choices.is_null()
    {
        let at = join_key(path, "choices");
        let Some(arr) = raw_choices.as_seq() else {
            p.add(&at, "must be a list of choice labels");
            return if placeholder.is_some() || allow_attachments.is_some() || required.is_some() {
                Some(StepInputConfig {
                    placeholder,
                    allow_attachments,
                    required,
                    choices: None,
                })
            } else {
                None
            };
        };
        if arr.len() > MAX_STEP_INPUT_CHOICES {
            p.add(
                &at,
                format!("lists more than {MAX_STEP_INPUT_CHOICES} choices"),
            );
        }
        let mut choices: Vec<String> = Vec::new();
        for (index, item) in arr.iter().take(MAX_STEP_INPUT_CHOICES).enumerate() {
            let Some(s) = item.as_str() else {
                p.add(
                    join_idx(&at, index),
                    format!(
                        "must be a non-empty choice label up to {STEP_INPUT_CHOICE_CHARS} characters"
                    ),
                );
                continue;
            };
            let trimmed = s.trim();
            if trimmed.is_empty()
                || utf16_len(trimmed) > STEP_INPUT_CHOICE_CHARS
                || has_line_break(trimmed)
            {
                p.add(
                    join_idx(&at, index),
                    format!(
                        "must be a non-empty choice label up to {STEP_INPUT_CHOICE_CHARS} characters"
                    ),
                );
                continue;
            }
            if !choices.iter().any(|c| c.eq_ignore_ascii_case(trimmed)) {
                choices.push(trimmed.to_owned());
            }
        }
        if !choices.is_empty() {
            choices_out = Some(choices);
        }
    }
    if placeholder.is_some()
        || allow_attachments.is_some()
        || required.is_some()
        || choices_out.is_some()
    {
        Some(StepInputConfig {
            placeholder,
            allow_attachments,
            required,
            choices: choices_out,
        })
    } else {
        None
    }
}

fn read_next_routing(val: &YamlValue, path: &str, p: &mut Problems) -> Option<WorkflowOutcome> {
    if let Some(s) = val.as_str() {
        if s == "done" || s == "dropped" {
            return Some(WorkflowOutcome {
                name: "Done".to_owned(),
                to: Vec::new(),
                end: Some(s.to_owned()),
                limit: None,
            });
        }
        if !is_valid_step_id(s) {
            p.add(
                path,
                "must be done, dropped, a step id, or a list of step ids",
            );
            return None;
        }
        return Some(WorkflowOutcome {
            name: "Done".to_owned(),
            to: vec![s.to_owned()],
            end: None,
            limit: None,
        });
    }
    if let Some(arr) = val.as_seq() {
        if arr.is_empty() {
            p.add(
                path,
                "must be done, dropped, a step id, or a list of step ids",
            );
            return None;
        }
        let targets = read_names(Some(val), path, p);
        if targets.is_empty() {
            return None;
        }
        return Some(WorkflowOutcome {
            name: "Done".to_owned(),
            to: targets,
            end: None,
            limit: None,
        });
    }
    p.add(
        path,
        "must be done, dropped, a step id, or a list of step ids",
    );
    None
}

fn read_step_v2(val: &YamlValue, index: usize, p: &mut Problems) -> Option<WorkflowStep> {
    let path = join_idx("steps", index);
    let Some(map) = val.as_map() else {
        p.add(&path, "must be a mapping");
        return None;
    };
    known_keys(
        map,
        &path,
        &[
            "id", "name", "prefix", "mode", "output", "prompt", "input", "next", "branches",
            "options",
        ],
        p,
    );
    let id = match map_own(map, "id").and_then(YamlValue::as_str) {
        Some(s) if is_valid_step_id(s) => Some(s.to_owned()),
        _ => {
            p.add(
                join_key(&path, "id"),
                format!("must be kebab-case, up to {STEP_ID_MAX} characters"),
            );
            None
        }
    };
    let name = read_text(map, "name", &path, WORKFLOW_NAME_CHARS, p, false);
    let prefix = read_single_line_text(map, "prefix", &path, STEP_PREFIX_CHARS, p, true);
    let prompt = read_text(map, "prompt", &path, STEP_PROMPT_CHARS, p, false);

    let mode = match map_own(map, "mode") {
        None => "auto".to_owned(),
        Some(v) => match v.as_str() {
            Some(m @ ("auto" | "input" | "collab" | "review")) => m.to_owned(),
            _ => {
                p.add(
                    join_key(&path, "mode"),
                    "must be auto, input, collab or review",
                );
                "auto".to_owned()
            }
        },
    };
    let output = match map_own(map, "output") {
        None => "note".to_owned(),
        Some(v) => match v.as_str() {
            Some(o @ ("note" | "document")) => o.to_owned(),
            _ => {
                p.add(join_key(&path, "output"), "must be note or document");
                "note".to_owned()
            }
        },
    };

    let mut input = None;
    if let Some(raw_input) = map_own(map, "input")
        && !raw_input.is_null()
    {
        if mode != "input" {
            p.add(
                join_key(&path, "input"),
                "input is only allowed when mode is input",
            );
        } else {
            input = read_step_input(Some(raw_input), &join_key(&path, "input"), p);
        }
    }

    let raw_next = map_own(map, "next").filter(|v| !v.is_null());
    let raw_branches = map_own(map, "branches").filter(|v| !v.is_null());
    let mut outcomes: Vec<WorkflowOutcome> = Vec::new();
    match (raw_next, raw_branches) {
        (None, None) => p.add(&path, "needs next or branches"),
        (Some(_), Some(_)) => p.add(&path, "has both next and branches; give one"),
        (Some(next_val), None) => {
            if let Some(single) = read_next_routing(next_val, &join_key(&path, "next"), p) {
                outcomes.push(single);
            }
        }
        (None, Some(branches_val)) => {
            let branches_path = join_key(&path, "branches");
            let Some(arr) = branches_val.as_seq() else {
                p.add(&branches_path, "must list at least one branch");
                return None;
            };
            if arr.is_empty() {
                p.add(&branches_path, "must list at least one branch");
            } else {
                if arr.len() > MAX_OUTCOMES {
                    p.add(
                        &branches_path,
                        format!("lists more than {MAX_OUTCOMES} branches"),
                    );
                }
                for (i, item) in arr.iter().take(MAX_OUTCOMES).enumerate() {
                    let Some(branch) = read_branch(item, &join_idx(&branches_path, i), p) else {
                        continue;
                    };
                    if outcomes
                        .iter()
                        .any(|o| o.name.eq_ignore_ascii_case(&branch.name))
                    {
                        p.add(
                            join_idx(&branches_path, i),
                            format!("another branch is labeled \"{}\"", branch.name),
                        );
                        continue;
                    }
                    outcomes.push(branch);
                }
            }
        }
    }

    let mut hint = None;
    let mut review_of = Vec::new();
    let mut tools = StepTools::default();
    let mut role = None;
    let mut host = None;
    let mut project = None;
    let mut permission = None;
    let mut allowed_paths = Vec::new();

    if let Some(raw_opts) = map_own(map, "options")
        && !raw_opts.is_null()
    {
        let opt_path = join_key(&path, "options");
        let Some(opt_map) = raw_opts.as_map() else {
            p.add(
                &opt_path,
                "must be a mapping with review_of, tools, host, project, role, model_hint, permission or allowed_paths",
            );
            return None;
        };
        if mode == "input" && !opt_map.is_empty() {
            p.add(&opt_path, "an input step cannot set agent options");
        } else {
            known_keys(
                opt_map,
                &opt_path,
                &[
                    "review_of",
                    "tools",
                    "host",
                    "project",
                    "role",
                    "model_hint",
                    "permission",
                    "allowed_paths",
                ],
                p,
            );
            review_of = read_names(
                map_own(opt_map, "review_of"),
                &join_key(&opt_path, "review_of"),
                p,
            );
            tools = read_tools(map_own(opt_map, "tools"), &join_key(&opt_path, "tools"), p);
            role = read_role(map_own(opt_map, "role"), &join_key(&opt_path, "role"), p);
            hint = read_text(opt_map, "model_hint", &opt_path, STEP_HINT_CHARS, p, true);
            host = read_single_line_text(opt_map, "host", &opt_path, STEP_HOST_CHARS, p, true);
            project =
                read_single_line_text(opt_map, "project", &opt_path, STEP_PROJECT_CHARS, p, true);
            permission = read_step_permission(
                map_own(opt_map, "permission"),
                &join_key(&opt_path, "permission"),
                p,
            );
            allowed_paths = read_allowed_paths(
                map_own(opt_map, "allowed_paths"),
                &join_key(&opt_path, "allowed_paths"),
                p,
            );
            if project.is_some() && is_local_host_alias(host.as_deref()) {
                p.add(
                    join_key(&opt_path, "project"),
                    "project requires host on the same step",
                );
            }
        }
    }

    if mode == "input" && output == "document" {
        p.add(
            join_key(&path, "output"),
            "an input step cannot hand in a document",
        );
    }

    let (id, name, prompt) = (id?, name?, prompt?);
    let by = if mode == "input" { "you" } else { "agent" }.to_owned();
    let you_review = mode == "review";
    let interactive = mode == "collab";
    let hand_in = if output == "document" {
        "document"
    } else if outcomes.len() >= 2 {
        "outcome"
    } else {
        "note"
    }
    .to_owned();

    Some(WorkflowStep {
        id,
        name,
        prefix,
        mode,
        output,
        prompt,
        input,
        by,
        hand_in,
        outcomes,
        you_review,
        interactive,
        hint,
        review_of,
        tools,
        role,
        host,
        project,
        permission,
        allowed_paths,
    })
}

fn read_step_v1(val: &YamlValue, index: usize, p: &mut Problems) -> Option<WorkflowStep> {
    let path = join_idx("steps", index);
    let Some(map) = val.as_map() else {
        p.add(&path, "must be a mapping");
        return None;
    };
    known_keys(
        map,
        &path,
        &[
            "id",
            "name",
            "prompt",
            "by",
            "hand_in",
            "outcomes",
            "you_review",
            "interactive",
            "hint",
            "review_of",
            "tools",
            "role",
            "host",
            "project",
        ],
        p,
    );
    let id = match map_own(map, "id").and_then(YamlValue::as_str) {
        Some(s) if is_valid_step_id(s) => Some(s.to_owned()),
        _ => {
            p.add(
                join_key(&path, "id"),
                format!("must be kebab-case, up to {STEP_ID_MAX} characters"),
            );
            None
        }
    };
    let name = read_text(map, "name", &path, WORKFLOW_NAME_CHARS, p, false);
    let prompt = read_text(map, "prompt", &path, STEP_PROMPT_CHARS, p, false);
    let by = match map_own(map, "by") {
        None => "agent".to_owned(),
        Some(v) => match v.as_str() {
            Some(b @ ("agent" | "you")) => b.to_owned(),
            _ => {
                p.add(join_key(&path, "by"), "must be agent or you");
                "agent".to_owned()
            }
        },
    };
    let hand_in = match map_own(map, "hand_in") {
        None => if by == "you" { "outcome" } else { "note" }.to_owned(),
        Some(v) => match v.as_str() {
            Some(h @ ("document" | "outcome" | "note")) => h.to_owned(),
            _ => {
                p.add(
                    join_key(&path, "hand_in"),
                    "must be document, outcome or note",
                );
                "note".to_owned()
            }
        },
    };
    let you_review = match map_own(map, "you_review") {
        None => false,
        Some(v) => match v.as_bool() {
            Some(b) => b,
            None => {
                p.add(join_key(&path, "you_review"), "must be true or false");
                false
            }
        },
    };
    let interactive = match map_own(map, "interactive") {
        None => false,
        Some(v) => match v.as_bool() {
            Some(b) => b,
            None => {
                p.add(join_key(&path, "interactive"), "must be true or false");
                false
            }
        },
    };
    let hint = read_text(map, "hint", &path, STEP_HINT_CHARS, p, true);
    let review_of = read_names(map_own(map, "review_of"), &join_key(&path, "review_of"), p);
    let tools = read_tools(map_own(map, "tools"), &join_key(&path, "tools"), p);
    let role = read_role(map_own(map, "role"), &join_key(&path, "role"), p);
    let host = read_single_line_text(map, "host", &path, STEP_HOST_CHARS, p, true);
    let project = read_single_line_text(map, "project", &path, STEP_PROJECT_CHARS, p, true);

    let outcomes_path = join_key(&path, "outcomes");
    let mut outcomes: Vec<WorkflowOutcome> = Vec::new();
    match map_own(map, "outcomes").and_then(YamlValue::as_seq) {
        Some(arr) if !arr.is_empty() => {
            if arr.len() > MAX_OUTCOMES {
                p.add(
                    &outcomes_path,
                    format!("lists more than {MAX_OUTCOMES} outcomes"),
                );
            }
            for (i, item) in arr.iter().take(MAX_OUTCOMES).enumerate() {
                let Some(outcome) = read_outcome(item, &join_idx(&outcomes_path, i), p) else {
                    continue;
                };
                if outcomes
                    .iter()
                    .any(|o| o.name.eq_ignore_ascii_case(&outcome.name))
                {
                    p.add(
                        join_idx(&outcomes_path, i),
                        format!("another outcome is named \"{}\"", outcome.name),
                    );
                    continue;
                }
                outcomes.push(outcome);
            }
        }
        _ => p.add(&outcomes_path, "must list at least one outcome"),
    }

    if by == "you" {
        if hand_in != "outcome" {
            p.add(
                join_key(&path, "hand_in"),
                "a person's step hands in an outcome",
            );
        }
        if you_review {
            p.add(
                join_key(&path, "you_review"),
                "a person's step is not reviewed",
            );
        }
        if interactive {
            p.add(
                join_key(&path, "interactive"),
                "a person's step cannot be interactive",
            );
        }
        if hint.is_some() {
            p.add(
                join_key(&path, "hint"),
                "a person's step has no agent to pick",
            );
        }
        if !review_of.is_empty() {
            p.add(
                join_key(&path, "review_of"),
                "a person's step reviews nothing",
            );
        }
        if !tools.mcp.is_empty() || !tools.skills.is_empty() {
            p.add(
                join_key(&path, "tools"),
                "a person's step has no session to hand tools to",
            );
        }
        if role.is_some() {
            p.add(
                join_key(&path, "role"),
                "a person's step has no agent to give a role to",
            );
        }
        if host.is_some() {
            p.add(
                join_key(&path, "host"),
                "a person's step cannot run on another host",
            );
        }
        if project.is_some() {
            p.add(
                join_key(&path, "project"),
                "a person's step cannot run on another host",
            );
        }
    } else if project.is_some() && is_local_host_alias(host.as_deref()) {
        p.add(
            join_key(&path, "project"),
            "project requires host on the same step",
        );
    }
    if hand_in == "outcome" && outcomes.len() < 2 {
        p.add(
            &outcomes_path,
            "a step that hands in an outcome needs at least two outcomes",
        );
    }

    let (id, name, prompt) = (id?, name?, prompt?);
    let mode = if by == "you" {
        "input"
    } else if you_review {
        "review"
    } else if interactive {
        "collab"
    } else {
        "auto"
    }
    .to_owned();
    let output = if hand_in == "document" {
        "document"
    } else {
        "note"
    }
    .to_owned();

    Some(WorkflowStep {
        id,
        name,
        prefix: None,
        mode,
        output,
        prompt,
        input: None,
        by,
        hand_in,
        outcomes,
        you_review,
        interactive,
        hint,
        review_of,
        tools,
        role,
        host,
        project,
        permission: None,
        allowed_paths: Vec::new(),
    })
}

fn is_valid_category(s: &str) -> bool {
    let bytes = s.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 32
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes[1..]
            .iter()
            .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn is_valid_locale_code(code: &str) -> bool {
    // LOCALE = /^[a-z]{2,3}(-[A-Za-z0-9]{2,8})?$/ or BCP-47 tag up to 35 chars.
    let norm = code.trim().replace('_', "-");
    if norm.is_empty() || norm.len() > 35 {
        return false;
    }
    let mut parts = norm.split('-');
    let Some(lang) = parts.next() else {
        return false;
    };
    if !(2..=3).contains(&lang.len()) || !lang.bytes().all(|b| b.is_ascii_alphabetic()) {
        return false;
    }
    for sub in parts {
        if !(1..=8).contains(&sub.len()) || !sub.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return false;
        }
    }
    true
}

struct ParsedLocale {
    steps: Vec<String>,
    prefixes: Vec<String>,
    outcomes: Vec<(String, Vec<String>)>,
}

fn read_outcome_names(
    val: Option<&YamlValue>,
    path: &str,
    p: &mut Problems,
) -> Option<BTreeMap<String, Vec<String>>> {
    let val = val?;
    if val.is_null() {
        return None;
    }
    let Some(map) = val.as_map() else {
        p.add(path, "must map step ids to their outcomes");
        return None;
    };
    let mut by_step = BTreeMap::new();
    for (step_id, raw) in map {
        let at = join_key(path, step_id);
        let Some(omap) = raw.as_map() else {
            p.add(&at, "must map outcome names to names");
            continue;
        };
        let mut names = Vec::new();
        for (k, _) in omap {
            if read_text(omap, k, &at, OUTCOME_CHARS, p, false).is_some() {
                names.push(k.clone());
            }
        }
        by_step.insert(step_id.clone(), names);
    }
    Some(by_step)
}

fn read_locales(val: Option<&YamlValue>, p: &mut Problems) -> Vec<(String, ParsedLocale)> {
    let Some(val) = val else {
        return Vec::new();
    };
    if val.is_null() {
        return Vec::new();
    }
    let Some(map) = val.as_map() else {
        p.add("locales", "must be a mapping of language codes");
        return Vec::new();
    };
    if map.len() > MAX_LOCALES {
        p.add("locales", format!("has more than {MAX_LOCALES} languages"));
    }
    let mut out = Vec::new();
    for (code, raw) in map.iter().take(MAX_LOCALES) {
        let path = join_key("locales", code);
        if !is_valid_locale_code(code) {
            p.add(&path, "must be a language code such as zh-CN");
            continue;
        }
        let Some(lmap) = raw.as_map() else {
            p.add(
                &path,
                "must be a mapping with name, description, when, steps or outcomes",
            );
            continue;
        };
        known_keys(
            lmap,
            &path,
            &[
                "name",
                "short_name",
                "description",
                "when",
                "steps",
                "prefixes",
                "outcomes",
                "branches",
            ],
            p,
        );
        let _ = read_text(lmap, "name", &path, WORKFLOW_NAME_CHARS, p, true);
        let _ = read_single_line_text(
            lmap,
            "short_name",
            &path,
            WORKFLOW_SHORT_NAME_CHARS,
            p,
            true,
        );
        let _ = read_text(
            lmap,
            "description",
            &path,
            WORKFLOW_DESCRIPTION_CHARS,
            p,
            true,
        );
        let _ = read_single_line_text(lmap, "when", &path, WORKFLOW_DESCRIPTION_CHARS, p, true);

        let mut steps = Vec::new();
        if let Some(sval) = map_own(lmap, "steps")
            && !sval.is_null()
        {
            let spath = join_key(&path, "steps");
            if let Some(smap) = sval.as_map() {
                for (k, _) in smap {
                    if read_text(smap, k, &spath, WORKFLOW_NAME_CHARS, p, false).is_some() {
                        steps.push(k.clone());
                    }
                }
            } else {
                p.add(&spath, "must map step ids to names");
            }
        }
        let mut prefixes = Vec::new();
        if let Some(pval) = map_own(lmap, "prefixes")
            && !pval.is_null()
        {
            let ppath = join_key(&path, "prefixes");
            if let Some(pmap) = pval.as_map() {
                for (k, _) in pmap {
                    if read_single_line_text(pmap, k, &ppath, STEP_PREFIX_CHARS, p, false).is_some()
                    {
                        prefixes.push(k.clone());
                    }
                }
            } else {
                p.add(&ppath, "must map step ids to prefixes");
            }
        }
        let o1 = read_outcome_names(map_own(lmap, "outcomes"), &join_key(&path, "outcomes"), p);
        let o2 = read_outcome_names(map_own(lmap, "branches"), &join_key(&path, "branches"), p);
        let mut merged: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for src in [o1, o2].into_iter().flatten() {
            for (step_id, labels) in src {
                let entry = merged.entry(step_id).or_default();
                for label in labels {
                    if !entry.contains(&label) {
                        entry.push(label);
                    }
                }
            }
        }
        out.push((
            code.clone(),
            ParsedLocale {
                steps,
                prefixes,
                outcomes: merged.into_iter().collect(),
            },
        ));
    }
    out
}

fn reachable(workflow: &Workflow, from: &str) -> HashSet<String> {
    let by_id: HashMap<&str, &WorkflowStep> =
        workflow.steps.iter().map(|s| (s.id.as_str(), s)).collect();
    let mut seen = HashSet::new();
    let mut queue = VecDeque::new();
    seen.insert(from.to_owned());
    queue.push_back(from.to_owned());
    while let Some(cur) = queue.pop_front() {
        if let Some(step) = by_id.get(cur.as_str()) {
            for outcome in &step.outcomes {
                for to in &outcome.to {
                    if by_id.contains_key(to.as_str()) && seen.insert(to.clone()) {
                        queue.push_back(to.clone());
                    }
                }
            }
        }
    }
    seen
}

fn check_graph(workflow: &Workflow, p: &mut Problems) {
    let mut ids: HashMap<&str, usize> = HashMap::new();
    for (index, step) in workflow.steps.iter().enumerate() {
        if ids.contains_key(step.id.as_str()) {
            p.add(
                join_key(&join_idx("steps", index), "id"),
                format!("another step is \"{}\"", step.id),
            );
        } else {
            ids.insert(step.id.as_str(), index);
        }
    }

    for (index, step) in workflow.steps.iter().enumerate() {
        let path = join_idx("steps", index);
        for (i, outcome) in step.outcomes.iter().enumerate() {
            let at = join_idx(&join_key(&path, "outcomes"), i);
            for to in &outcome.to {
                if !ids.contains_key(to.as_str()) {
                    p.add(join_key(&at, "to"), format!("no step \"{to}\""));
                }
            }
            let back = outcome
                .to
                .iter()
                .any(|to| ids.get(to.as_str()).is_some_and(|&idx| idx <= index));
            if outcome.limit.is_some() && !back {
                p.add(
                    join_key(&at, "limit"),
                    "only an arrow back to this or an earlier step has a limit",
                );
            }
            if back && outcome.to.len() > 1 {
                p.add(join_key(&at, "to"), "an arrow back goes to one step");
            }
        }
        for target in &step.review_of {
            if !ids.contains_key(target.as_str()) {
                p.add(
                    join_key(&path, "review_of"),
                    format!("no step \"{target}\""),
                );
            } else if target == &step.id {
                p.add(join_key(&path, "review_of"), "a step cannot review itself");
            } else if workflow
                .steps
                .iter()
                .find(|s| &s.id == target)
                .is_some_and(|s| s.by == "you")
            {
                p.add(
                    join_key(&path, "review_of"),
                    format!("\"{target}\" is a person's step"),
                );
            }
        }
    }

    if !p.list.is_empty() {
        return;
    }

    let start = &workflow.steps[0].id;
    let from_start = reachable(workflow, start);
    for (index, step) in workflow.steps.iter().enumerate() {
        if !from_start.contains(&step.id) {
            p.add(
                join_idx("steps", index),
                format!("\"{}\" is never reached from the first step", step.id),
            );
        }
    }
    let ends: HashSet<&str> = workflow
        .steps
        .iter()
        .filter(|s| s.outcomes.iter().any(|o| o.end.is_some()))
        .map(|s| s.id.as_str())
        .collect();
    if ends.is_empty() {
        p.add(
            "steps",
            "no outcome ends the task; give one end: done or end: dropped",
        );
        return;
    }
    for (index, step) in workflow.steps.iter().enumerate() {
        let reach = reachable(workflow, &step.id);
        if !reach.iter().any(|id| ends.contains(id.as_str())) {
            p.add(
                join_idx("steps", index),
                format!("no path from \"{}\" ever ends the task", step.id),
            );
        }
    }
}

fn read_workflow(value: &YamlValue, p: &mut Problems) -> Option<Workflow> {
    let Some(map) = value.as_map() else {
        p.add("", "the file must be a mapping");
        return None;
    };
    let raw_format = map_own(map, "format").and_then(YamlValue::as_i64);
    let is_v2 = raw_format == Some(WORKFLOW_FORMAT_V2);
    let format = if is_v2 {
        WORKFLOW_FORMAT_V2
    } else {
        WORKFLOW_FORMAT_V1
    };
    if raw_format != Some(WORKFLOW_FORMAT_V1) && raw_format != Some(WORKFLOW_FORMAT_V2) {
        p.add("format", "must be 1 or 2");
    }

    let mut send_back_limit = DEFAULT_SEND_BACK_LIMIT;
    let mut parallel = None;
    let mut max_rounds = None;
    let mut max_duration_minutes = None;
    let mut short_name = None;

    if is_v2 {
        known_keys(
            map,
            "",
            &[
                "format",
                "name",
                "short_name",
                "description",
                "when",
                "category",
                "tags",
                "limits",
                "steps",
                "locales",
            ],
            p,
        );
        short_name =
            read_single_line_text(map, "short_name", "", WORKFLOW_SHORT_NAME_CHARS, p, true);
        if let Some(raw_limits) = map_own(map, "limits")
            && !raw_limits.is_null()
        {
            if let Some(lmap) = raw_limits.as_map() {
                // Unknown keys inside `limits` are intentionally ignored for forward-compat.
                send_back_limit = read_limit(
                    map_own(lmap, "send_back"),
                    "limits.send_back",
                    p,
                    MAX_SEND_BACK_LIMIT,
                )
                .unwrap_or(DEFAULT_SEND_BACK_LIMIT);
                parallel = read_limit(
                    map_own(lmap, "parallel"),
                    "limits.parallel",
                    p,
                    MAX_WORKFLOW_PARALLEL,
                );
                max_rounds = read_limit(
                    map_own(lmap, "max_rounds"),
                    "limits.max_rounds",
                    p,
                    MAX_WORKFLOW_ROUNDS,
                );
                max_duration_minutes = read_limit(
                    map_own(lmap, "max_minutes"),
                    "limits.max_minutes",
                    p,
                    MAX_WORKFLOW_DURATION_MINUTES,
                );
            } else {
                p.add(
                    "limits",
                    "must be a mapping with send_back, max_rounds or max_minutes",
                );
            }
        }
    } else {
        known_keys(
            map,
            "",
            &[
                "format",
                "name",
                "description",
                "when",
                "category",
                "tags",
                "locales",
                "send_back_limit",
                "max_rounds",
                "max_duration_minutes",
                "steps",
            ],
            p,
        );
        send_back_limit = read_limit(
            map_own(map, "send_back_limit"),
            "send_back_limit",
            p,
            MAX_SEND_BACK_LIMIT,
        )
        .unwrap_or(DEFAULT_SEND_BACK_LIMIT);
        max_rounds = read_limit(
            map_own(map, "max_rounds"),
            "max_rounds",
            p,
            MAX_WORKFLOW_ROUNDS,
        );
        max_duration_minutes = read_limit(
            map_own(map, "max_duration_minutes"),
            "max_duration_minutes",
            p,
            MAX_WORKFLOW_DURATION_MINUTES,
        );
    }

    let name = read_text(map, "name", "", WORKFLOW_NAME_CHARS, p, false);
    let description =
        read_text(map, "description", "", WORKFLOW_DESCRIPTION_CHARS, p, true).unwrap_or_default();
    let when = read_single_line_text(map, "when", "", WORKFLOW_DESCRIPTION_CHARS, p, true);

    if let Some(cat_val) = map_own(map, "category")
        && !cat_val.is_null()
    {
        match cat_val.as_str().map(str::trim) {
            Some(c) if is_valid_category(c) => {}
            _ => p.add("category", "must be a category id such as dev"),
        }
    }
    if let Some(tags_val) = map_own(map, "tags")
        && !tags_val.is_null()
    {
        let valid = tags_val.as_seq().is_some_and(|arr| {
            arr.len() <= MAX_TAGS
                && arr.iter().all(|item| {
                    item.as_str()
                        .map(str::trim)
                        .is_some_and(|s| !s.is_empty() && utf16_len(s) <= TAG_CHARS)
                })
        });
        if !valid {
            p.add(
                "tags",
                format!(
                    "must be a list of at most {MAX_TAGS} words of at most {TAG_CHARS} characters"
                ),
            );
        }
    }

    let locales = read_locales(map_own(map, "locales"), p);
    let Some(steps_arr) = map_own(map, "steps").and_then(YamlValue::as_seq) else {
        p.add("steps", "must list at least one step");
        return None;
    };
    if steps_arr.is_empty() {
        p.add("steps", "must list at least one step");
        return None;
    }
    if steps_arr.len() > MAX_WORKFLOW_STEPS {
        p.add(
            "steps",
            format!("lists more than {MAX_WORKFLOW_STEPS} steps"),
        );
    }
    let parsed_steps: Vec<Option<WorkflowStep>> = steps_arr
        .iter()
        .take(MAX_WORKFLOW_STEPS)
        .enumerate()
        .map(|(i, item)| {
            if is_v2 {
                read_step_v2(item, i, p)
            } else {
                read_step_v1(item, i, p)
            }
        })
        .collect();
    let name = name?;
    if parsed_steps.iter().any(Option::is_none) {
        return None;
    }
    let steps: Vec<WorkflowStep> = parsed_steps.into_iter().flatten().collect();

    let workflow = Workflow {
        format,
        name,
        short_name,
        description,
        when,
        send_back_limit,
        parallel,
        max_rounds,
        max_duration_minutes,
        steps,
    };

    for (code, loc) in &locales {
        for step_id in &loc.steps {
            if !workflow.steps.iter().any(|s| &s.id == step_id) {
                p.add(
                    format!("locales.{code}.steps.{step_id}"),
                    format!("no step \"{step_id}\""),
                );
            }
        }
        for step_id in &loc.prefixes {
            if !workflow.steps.iter().any(|s| &s.id == step_id) {
                p.add(
                    format!("locales.{code}.prefixes.{step_id}"),
                    format!("no step \"{step_id}\""),
                );
            }
        }
        for (step_id, labels) in &loc.outcomes {
            let at = format!("locales.{code}.outcomes.{step_id}");
            let Some(step) = workflow.steps.iter().find(|s| &s.id == step_id) else {
                p.add(at, format!("no step \"{step_id}\""));
                continue;
            };
            for label in labels {
                if !step.outcomes.iter().any(|o| &o.name == label) {
                    p.add(
                        format!("{at}.{label}"),
                        format!("\"{step_id}\" has no outcome \"{label}\""),
                    );
                }
            }
        }
    }

    check_graph(&workflow, p);
    Some(workflow)
}
