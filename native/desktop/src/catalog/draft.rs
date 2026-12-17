//! An unsaved workflow belongs to the editor. The host alone can approve,
//! publish or execute it. Keep the draft readable by the shared v2 reader.
use super::data::{
    OutcomeEnd, RunStepStatus, StepMode, StepOutcome, StepOutput, WorkflowDoc, WorkflowStep,
};
use super::{EditorViewMode, WorkflowEntryOrigin};
use crate::{Page, Workbench, ui::Theme};
use gpui::{Context, Window};
use serde::Deserialize;
use std::{collections::HashSet, time::Duration};

const MAX_SOURCE: usize = 256 * 1024;
const MAX_PROMPT: usize = 20_000;
const DEFAULT_LIMIT: u32 = 3;
pub(super) const MAX_STEPS: usize = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Issue {
    Reading,
    Size,
    Syntax,
    Step,
    Route,
}

impl Issue {
    pub(super) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Reading => t.tr("Checking YAML…", "正在检查 YAML…"),
            Self::Size => t.tr("YAML exceeds 256 KB.", "YAML 超过 256 KB。"),
            Self::Syntax => t.tr(
                "Check the YAML syntax and supported v2 fields.",
                "请检查 YAML 语法及支持的 v2 字段。",
            ),
            Self::Step => t.tr(
                "Check names, step IDs, prompts and limits.",
                "请检查名称、步骤 ID、提示词和上限。",
            ),
            Self::Route => t.tr(
                "Check branch labels, destinations and reachable steps.",
                "请检查分支名称、目标和步骤是否可达。",
            ),
        }
    }
}

// Refuse fields the canvas cannot preserve. Do not turn an unsupported edit
// into a different graph by silently dropping input, tools, roles or limits.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Source {
    format: u8,
    name: String,
    #[serde(default)]
    short_name: String,
    #[serde(default)]
    description: String,
    limits: Option<Limits>,
    steps: Vec<Step>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Limits {
    send_back: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Step {
    id: String,
    name: String,
    mode: Option<StepMode>,
    output: Option<StepOutput>,
    prompt: String,
    branches: Option<Vec<Branch>>,
    next: Option<Target>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Target {
    Single(String),
    Many(Vec<String>),
}

impl Target {
    fn ids(self) -> Vec<String> {
        match self {
            Self::Single(id) => vec![id],
            Self::Many(ids) => ids,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Branch {
    label: String,
    end: Option<OutcomeEnd>,
    to: Option<Target>,
    limit: Option<u32>,
}

impl Branch {
    fn next(target: Target) -> Self {
        let (end, to) = match target {
            Target::Single(s) if s == "done" => (Some(OutcomeEnd::Done), None),
            Target::Single(s) if s == "dropped" => (Some(OutcomeEnd::Dropped), None),
            target => (None, Some(target)),
        };
        Self {
            label: "Done".into(),
            end,
            to,
            limit: None,
        }
    }
}

fn bounded(s: &str, limit: usize) -> bool {
    !s.trim().is_empty() && s.encode_utf16().count() <= limit
}

pub(super) fn valid_id(s: &str) -> bool {
    s.len() <= 40
        && s.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && s.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        })
}

fn parse(raw: &str) -> Result<Source, Issue> {
    if raw.len() > MAX_SOURCE {
        return Err(Issue::Size);
    }
    let mut data: Source = serde_saphyr::from_str(raw).map_err(|_| Issue::Syntax)?;
    if data.format != 2 {
        return Err(Issue::Syntax);
    }
    if !bounded(&data.name, 80)
        || data.short_name.encode_utf16().count() > 32
        || data
            .short_name
            .contains(['\n', '\r', '\u{2028}', '\u{2029}'])
        || data.description.encode_utf16().count() > 2000
        || data
            .limits
            .as_ref()
            .is_some_and(|l| !(1..=20).contains(&l.send_back))
        || !(1..=MAX_STEPS).contains(&data.steps.len())
    {
        return Err(Issue::Step);
    }
    let mut ids = Vec::new();
    for step in &data.steps {
        if !valid_id(&step.id)
            || ids.contains(&step.id)
            || !bounded(&step.name, 80)
            || !bounded(&step.prompt, MAX_PROMPT)
        {
            return Err(Issue::Step);
        }
        ids.push(step.id.clone());
    }
    let n = ids.len();
    let mut edges = vec![Vec::new(); n];
    let mut terminates = vec![false; n];
    for (index, step) in data.steps.iter_mut().enumerate() {
        if let Some(next) = step.next.take() {
            if step.branches.is_some() {
                return Err(Issue::Route);
            }
            step.branches = Some(vec![Branch::next(next)]);
        }
        let branches = step.branches.as_deref().ok_or(Issue::Route)?;
        if !(1..=8).contains(&branches.len()) {
            return Err(Issue::Route);
        }
        let mut labels = HashSet::new();
        for branch in branches {
            if !bounded(&branch.label, 60)
                || !labels.insert(branch.label.to_lowercase())
                || branch.end.is_some() == branch.to.is_some()
            {
                return Err(Issue::Route);
            }
            terminates[index] |= branch.end.is_some();
            let targets: &[String] = match &branch.to {
                Some(Target::Single(id)) => std::slice::from_ref(id),
                Some(Target::Many(list)) if !list.is_empty() => list,
                Some(_) => return Err(Issue::Route),
                None => &[],
            };
            let mut back = false;
            for id in targets {
                let dest = ids.iter().position(|x| x == id).ok_or(Issue::Route)?;
                edges[index].push(dest);
                back |= dest <= index;
            }
            if back && targets.len() > 1
                || branch
                    .limit
                    .is_some_and(|l| !back || !(1..=20).contains(&l))
            {
                return Err(Issue::Route);
            }
        }
    }
    // A legal backward edge can still trap every route from an earlier step.
    let mut reached = vec![false; n];
    reached[0] = true;
    for _ in 0..n {
        for (i, targets) in edges.iter().enumerate() {
            for &dest in targets {
                reached[dest] |= reached[i];
                terminates[i] |= terminates[dest];
            }
        }
    }
    if reached.contains(&false) || terminates.contains(&false) {
        return Err(Issue::Route);
    }
    Ok(data)
}

impl WorkflowStep {
    pub(super) fn fresh(id: String, number: usize, mode: StepMode) -> Self {
        let input = mode == StepMode::Input;
        Self {
            id,
            name_en: if input {
                "Human input".into()
            } else {
                format!("Step {number}")
            },
            name_zh: if input {
                "人工输入".into()
            } else {
                format!("步骤 {number}")
            },
            mode,
            output: StepOutput::Note,
            agent_mark: "ClaudeMark",
            agent_en: "Picked when it starts",
            agent_zh: "开始时再选",
            you_see_it: false,
            prompt_en: "Describe what this step does.".into(),
            prompt_zh: "填写这一步的执行要求。".into(),
            outcomes: vec![StepOutcome {
                label_en: "Done".into(),
                label_zh: "完成".into(),
                to: vec![],
                end: Some(OutcomeEnd::Done),
                limit: None,
            }],
            run_status: RunStepStatus::NotStarted,
            run_duration: "",
        }
    }
}

impl WorkflowDoc {
    fn draft(id: String, brief: &str) -> Self {
        let mut step = WorkflowStep::fresh("step-1".into(), 1, StepMode::Auto);
        let (name_en, name_zh) = if brief.is_empty() {
            ("New workflow".into(), "新建工作流".into())
        } else {
            let title: String = brief
                .lines()
                .next()
                .unwrap_or_default()
                .chars()
                .take(32)
                .collect();
            step.prompt_en = brief.to_owned();
            step.prompt_zh.clear();
            (title, String::new())
        };
        let mut result = Self {
            id,
            name_en,
            name_zh,
            short_name: String::new(),
            desc_en: String::new(),
            desc_zh: String::new(),
            send_back_limit: DEFAULT_LIMIT,
            steps: vec![step],
            yaml_draft: String::new(),
            yaml_issue: None,
            dirty: true,
            run_title_en: "",
            run_title_zh: "",
            run_progress: "",
            run_branch: "",
            run_started_at: "",
        };
        result.sync_yaml_from_steps();
        result
    }

    // Only infer routing for a linear chain. A custom branch may carry a
    // decision or retry limit that cannot be inferred from the card order.
    pub(super) fn reorder(&mut self, from: usize, to: usize) -> bool {
        if !self.steps.iter().enumerate().all(|(i, s)| {
            s.outcomes.len() == 1
                && match self.steps.get(i + 1) {
                    Some(next) => s.outcomes[0].to.as_slice() == std::slice::from_ref(&next.id),
                    None => s.outcomes[0].end.is_some(),
                }
        }) {
            return false;
        }
        let final_status = self.steps.last().and_then(|s| s.outcomes[0].end);
        self.steps.swap(from, to);
        let mut next = None;
        for step in self.steps.iter_mut().rev() {
            let outcome = &mut step.outcomes[0];
            outcome.end = if next.is_none() { final_status } else { None };
            outcome.to = next.into_iter().collect();
            next = Some(step.id.clone());
        }
        self.dirty = true;
        self.sync_yaml_from_steps();
        true
    }

    pub(super) fn remove_step(&mut self, id: &str) -> bool {
        let Some(index) = self.steps.iter().position(|s| s.id == id) else {
            return false;
        };
        let [out] = self.steps[index].outcomes.as_slice() else {
            return false;
        };
        if self.steps.len() <= 1
            || out.to.len() > 1
            || out.limit.is_some()
            || out.to.iter().any(|x| x == id)
        {
            return false;
        }
        let replacement = out.clone();
        let mut remaining = self.steps.clone();
        remaining.remove(index);
        for step in &mut remaining {
            for branch in &mut step.outcomes {
                if branch.to.iter().any(|x| x == id) {
                    if branch.to.len() != 1
                        || branch.limit.is_some()
                        || replacement.to.contains(&step.id)
                    {
                        return false;
                    }
                    branch.to.clone_from(&replacement.to);
                    branch.end = replacement.end;
                }
            }
        }
        if index == 0 && !replacement.to.contains(&remaining[0].id) {
            return false;
        }
        self.steps = remaining;
        true
    }

    fn apply(&mut self, data: Source) {
        if self.name_en != data.name {
            self.name_zh.clear();
        }
        if self.desc_en != data.description {
            self.desc_zh.clear();
        }
        self.name_en = data.name;
        self.short_name = data.short_name;
        self.desc_en = data.description;
        self.send_back_limit = data.limits.map_or(DEFAULT_LIMIT, |limits| limits.send_back);
        let before = std::mem::take(&mut self.steps);
        for (i, s) in data.steps.into_iter().enumerate() {
            let mut step = before
                .iter()
                .find(|st| st.id == s.id)
                .cloned()
                .unwrap_or_else(|| WorkflowStep::fresh(s.id, i + 1, StepMode::Auto));
            if step.name_en != s.name {
                step.name_zh.clear();
            }
            if step.prompt_en != s.prompt {
                step.prompt_zh.clear();
            }
            step.name_en = s.name;
            step.prompt_en = s.prompt;
            step.mode = s.mode.unwrap_or(StepMode::Auto);
            step.output = s.output.unwrap_or(StepOutput::Note);
            step.outcomes = s
                .branches
                .unwrap_or_default()
                .into_iter()
                .map(|branch| StepOutcome {
                    label_zh: step
                        .outcomes
                        .iter()
                        .find(|o| o.label_en == branch.label)
                        .map(|o| o.label_zh.clone())
                        .unwrap_or_default(),
                    label_en: branch.label,
                    to: branch.to.map(Target::ids).unwrap_or_default(),
                    end: branch.end,
                    limit: branch.limit,
                })
                .collect();
            self.steps.push(step);
        }
    }
}

impl Workbench {
    pub(crate) fn new_workflow_draft(
        &mut self,
        brief: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let brief = brief.trim();
        if brief.encode_utf16().count() > MAX_PROMPT {
            self.notice(
                self.theme.tr(
                    "The step prompt exceeds 20,000 characters.",
                    "步骤提示词超过 20,000 个字符。",
                ),
                cx,
            );
            return false;
        }
        let id = format!("draft-{}", self.catalog.next_seq());
        self.catalog
            .workflows
            .push(WorkflowDoc::draft(id.clone(), brief));
        self.catalog.smart_add_open = None;
        self.navigate(Page::Marketplace, window, cx);
        self.ensure_inputs(window, cx);
        self.catalog.wf_editor_mode = EditorViewMode::Visual;
        self.catalog.wf_inspector_open = true;
        self.open_workflow_studio(&id, WorkflowEntryOrigin::MarketplaceDirectory, window, cx);
        self.notice(
            self.theme.tr(
                "Local draft. Closing the app will discard it.",
                "本地草稿，退出应用后将丢弃。",
            ),
            cx,
        );
        true
    }

    pub(super) fn read_yaml_draft(
        &mut self,
        raw: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(wf) = self
            .catalog
            .workflows
            .iter_mut()
            .find(|wf| wf.id == self.catalog.active_wf_id)
        else {
            return;
        };
        if wf.yaml_draft == raw {
            return;
        }
        wf.yaml_draft = raw;
        wf.dirty = true;
        wf.yaml_issue = Some(Issue::Reading);
        let id = wf.id.clone();
        let revision = self.catalog.next_seq();
        self.catalog.yaml_revisions.insert(id.clone(), revision);
        let worker = cx.background_executor().clone();
        cx.spawn_in(window, async move |this, cx| {
            worker.timer(Duration::from_millis(140)).await;
            let Ok(Some(raw)) = this.read_with(cx, |this, _| {
                if this.catalog.yaml_revisions.get(&id) != Some(&revision) {
                    return None;
                }
                this.catalog
                    .workflows
                    .iter()
                    .find(|w| w.id == id)
                    .map(|w| w.yaml_draft.clone())
            }) else {
                return;
            };
            let source = worker.spawn(async move { parse(&raw) }).await;
            let _ = cx.update(|window, cx| {
                this.update(cx, |this, cx| {
                    if this.catalog.yaml_revisions.get(&id) != Some(&revision) {
                        return;
                    }
                    this.catalog.yaml_revisions.remove(&id);
                    let Some(wf) = this.catalog.workflows.iter_mut().find(|wf| wf.id == id) else {
                        return;
                    };
                    match source {
                        Ok(data) => {
                            wf.apply(data);
                            wf.yaml_issue = None;
                            if id == this.catalog.active_wf_id {
                                if !wf
                                    .steps
                                    .iter()
                                    .any(|s| s.id == this.catalog.selected_step_id)
                                {
                                    this.catalog.selected_step_id = wf.steps[0].id.clone();
                                }
                                this.sync_canvas_inputs(window, cx);
                            }
                        }
                        Err(issue) => wf.yaml_issue = Some(issue),
                    }
                    cx.notify();
                })
            });
        })
        .detach();
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::data::initial_workflows;

    #[test]
    fn every_built_in_graph_round_trips_as_format_two() {
        for mut wf in initial_workflows() {
            let original = wf.yaml_draft.clone();
            let parsed = parse(&original).unwrap();
            wf.apply(parsed);
            wf.sync_yaml_from_steps();
            assert_eq!(wf.yaml_draft, original);
        }
    }

    #[test]
    fn draft_keeps_multiline_text_as_a_scalar() {
        let prompt = "回归: \"草稿\" #1\nsteps:\n - id: extra\n\\windows\\path\n";
        let wf = WorkflowDoc::draft("draft-1".into(), prompt);
        let parsed = parse(&wf.yaml_draft).unwrap();
        assert_eq!(parsed.name, "回归: \"草稿\" #1");
        assert_eq!(parsed.steps.len(), 1);
        assert_eq!(parsed.steps[0].prompt, prompt);
        assert_eq!(wf.steps[0].run_status, RunStepStatus::NotStarted);
        assert!(wf.dirty);
        let blank = WorkflowDoc::draft("draft-2".into(), "");
        assert_eq!(parse(&blank.yaml_draft).unwrap().name, "New workflow");
    }

    const ONE: &str = "format: 2\nname: Test\nsteps:\n  - id: plan\n    name: Plan\n    prompt: Plan the release\n    next: done\n";

    #[test]
    fn invalid_yaml_cannot_destroy_an_existing_graph() {
        assert!(parse(ONE).is_ok());
        for bad_id in ["", "-abc", "123", "a--b", "ab-", "abc def", "你好"] {
            assert!(!valid_id(bad_id));
        }
        for raw in [
            ONE.replace("done", "missing"),
            ONE.replace("done", "plan"),
            ONE.replace("next: done", "branches: []"),
            ONE.replace("next: done", "next: done\n    extra: bad"),
            ONE.replace("format: 2", "format: 1"),
            ONE.replace("id: plan", "id: 1bad"),
            "x".repeat(MAX_SOURCE + 1),
        ] {
            assert!(parse(&raw).is_err());
        }
    }

    #[test]
    fn rearranging_steps_preserves_a_path_to_the_end() {
        let mut wf = WorkflowDoc::draft("draft-1".into(), "");
        let src = ONE.replace(
            "next: done",
            "next: build\n  - id: build\n    name: Build\n    prompt: Build it\n    next: done",
        );
        wf.apply(parse(&src).unwrap());
        assert!(wf.reorder(1, 0));
        assert_eq!(wf.steps[0].id, "build");
        assert_eq!(wf.steps[0].outcomes[0].to, ["plan"]);
        assert!(parse(&wf.yaml_draft).is_ok());
        assert!(wf.remove_step("plan"));
        wf.sync_yaml_from_steps();
        assert_eq!(wf.steps[0].outcomes[0].end, Some(OutcomeEnd::Done));
        assert!(parse(&wf.yaml_draft).is_ok());
        assert!(!wf.remove_step("build"));
        let mut complex = initial_workflows().remove(0);
        assert!(!complex.reorder(0, 1));
        assert!(!complex.remove_step("verify"));
    }
}
