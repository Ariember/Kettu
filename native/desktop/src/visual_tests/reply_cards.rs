//! Isolated OpenUI conversations for manual inspection and native window captures.
use super::{controls, frame, input};
use crate::{Message, Session, Workbench, ui::Theme};
use gpui::{AsyncWindowContext, Entity, Result};
use std::path::Path;

struct Sample {
    frame_name: &'static str,
    title: &'static str,
    question: &'static str,
    program: &'static str,
}

fn samples(t: Theme) -> [Sample; 6] {
    [
        Sample {
            frame_name: "chart",
            title: t.tr("Search latency", "搜索性能"),
            question: t.tr("Which pages load faster now?", "优化后，哪些页面加载得更快了？"),
            program: t.tr(
                r#"root = Col([Title("Search saved 320 ms"), Chart("bar", pages, "page", ["Before", "After"]), Caption("P95 in milliseconds. Select a series to hide it.")])
pages = [{page:"Home",Before:320,After:180},{page:"Search",Before:480,After:160},{page:"Details",Before:240,After:150},{page:"Saved",Before:290,After:120}]"#,
                r#"root = Col([Title("搜索页加载时间缩短了 320 毫秒"), Chart("bar", pages, "页面", ["优化前", "优化后"]), Caption("P95 耗时，单位为毫秒。点击图例可隐藏对应系列。")])
pages = [{"页面":"首页","优化前":320,"优化后":180},{"页面":"搜索","优化前":480,"优化后":160},{"页面":"详情","优化前":240,"优化后":150},{"页面":"收藏","优化前":290,"优化后":120}]"#,
            ),
        },
        Sample {
            frame_name: "table",
            title: t.tr("Release checks", "发布检查"),
            question: t.tr("Which checks still need attention?", "发布前还有哪些检查需要跟进？"),
            program: t.tr(
                r#"root = Col([Title("One check needs a retry"), Table(["Check", "Duration", "Result"], checks)])
checks = [["Unit tests","12 s",Badge("Passed","success")],["API tests","30 s",Badge("Passed","success")],["Slow network","46 s",Badge("Failed","danger")]]"#,
                r#"root = Col([Title("有一项检查需要重试"), Table(["检查", "耗时", "结果"], checks)])
checks = [["单元测试","12 秒",Badge("通过","success")],["接口测试","30 秒",Badge("通过","success")],["弱网测试","46 秒",Badge("失败","danger")]]"#,
            ),
        },
        Sample {
            frame_name: "calculator",
            title: t.tr("Load test", "压测估算"),
            question: t.tr("Let me adjust duration and concurrency.", "让我调整压测时长和并发数。"),
            program: t.tr(
                r#"root = Col([Slider($clients,1,40,1,"Clients"), Slider($minutes,5,60,5,"Duration"," min"), Card([Caption("One request per second per client"), Title($clients * $minutes * 60 + " requests","xl")],"soft")])
$clients = 12
$minutes = 15"#,
                r#"root = Col([Slider($clients,1,40,1,"并发客户端"), Slider($minutes,5,60,5,"压测时长"," 分钟"), Card([Caption("每个客户端每秒发送一次请求"), Title($clients * $minutes * 60 + " 次请求","xl")],"soft")])
$clients = 12
$minutes = 15"#,
            ),
        },
        Sample {
            frame_name: "rollout",
            title: t.tr("Release settings", "发布设置"),
            question: t.tr("Let me try a staged rollout for 2000 users.", "有 2000 名用户，帮我模拟一下分批发布。"),
            program: t.tr(
                r#"root = Form([Title("Staged rollout"), Caption("Start with a smaller audience and monitor the release."), SegmentedControl($channel, ["Preview", "Stable"], true), Slider($share, 5, 100, 5, "First wave", "%"), Switch($guard, "Pause automatically", "Pause the rollout if the error rate exceeds 1%"), Switch($notify, "Notify me when complete"), Divider(), Row([Badge($channel, "info"), Text(($share * 20) + " of 2000 users in the first wave")]), Button("Preview rollout plan", @ToAssistant("Draft a rollout plan using these settings."), "solid", "primary", "md", "", false, true)])
$channel = "Preview"
$share = 25
$guard = true
$notify = false"#,
                r#"root = Form([Title("分批发布"), Caption("先向部分用户推送新版本，观察运行情况。"), SegmentedControl($channel, ["预览版", "正式版"], true), Slider($share, 5, 100, 5, "首批覆盖", "%"), Switch($guard, "自动暂停", "错误率超过 1% 时暂停后续推送"), Switch($notify, "完成后通知我"), Divider(), Row([Badge($channel, "info"), Text("首批 " + ($share * 20) + " 人，共 2000 人")]), Button("预览发布方案", @ToAssistant("请按这些参数拟一份发布计划。"), "solid", "primary", "md", "", false, true)])
$channel = "预览版"
$share = 25
$guard = true
$notify = false"#,
            ),
        },
        Sample {
            frame_name: "checklist",
            title: t.tr("Preflight tasks", "上线前待办"),
            question: t.tr("What should I verify before release?", "上线前我需要确认哪些事项？"),
            program: t.tr(
                r#"root = Col([Title("Release checklist"), Checkbox($version,"Verify the version",true), Checkbox($tests,"Run regression tests",true), Checkbox($rollback,"Check the rollback build",true), Badge(ready ? "Ready" : "In progress",ready ? "success" : "info")])
ready = $version && $tests && $rollback
$version = true
$tests = false
$rollback = false"#,
                r#"root = Col([Title("上线清单"), Checkbox($version,"核对版本",true), Checkbox($tests,"运行回归测试",true), Checkbox($rollback,"确认回滚版本",true), Badge(ready ? "准备就绪" : "进行中",ready ? "success" : "info")])
ready = $version && $tests && $rollback
$version = true
$tests = false
$rollback = false"#,
            ),
        },
        Sample {
            frame_name: "reply",
            title: t.tr("Next steps", "下一步"),
            question: t.tr("Can I request a test plan?", "我可以请你拟一份测试计划吗？"),
            program: t.tr(
                r#"root = Button("Request a plan", @ToAssistant("Draft a slow-network test plan."), "solid", "primary", "md", "", false, true)"#,
                r#"root = Button("请求测试计划", @ToAssistant("请拟一份弱网测试计划。"), "solid", "primary", "md", "", false, true)"#,
            ),
        },
    ]
}

pub(crate) fn sessions(t: Theme) -> Vec<Session> {
    samples(t)
        .into_iter()
        .map(|sample| {
            Session::new(
                t.tr("OpenUI examples", "OpenUI 示例").into(),
                sample.title,
                "CodexMark",
                vec![
                    Message::User(sample.question.into()),
                    Message::Assistant(format!("```openui\n{}\n```", sample.program)),
                ],
            )
        })
        .collect()
}

pub(super) async fn exercise(
    dir: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    let t = cx.update(|_, cx| view.read(cx).theme)?;
    for (i, sample) in samples(t).iter().enumerate() {
        cx.update(|window, cx| view.update(cx, |app, cx| app.open_session(i, window, cx)))?;
        frame(dir, sample.frame_name, cx).await?;
        controls::bounds(t.tr("reply-card-Copy", "reply-card-复制"))?;
        controls::bounds("reply-card-openui")?;
        if sample.frame_name == "reply" {
            controls::hit(t.tr("reply-card-Source", "reply-card-源码"), cx).await?;
            frame(dir, "reply-source", cx).await?;
            controls::hit(t.tr("reply-card-Preview", "reply-card-预览"), cx).await?;
            super::wait_for_frame("reply", cx).await?;
            controls::hit("reply-card-openui", cx).await?;
            frame(dir, "reply-confirm", cx).await?;
            let reply = t.tr("reply-card-Reply", "reply-card-发送回答");
            controls::bounds(reply)?;
            controls::hit(t.tr("reply-card-Cancel", "reply-card-取消"), cx).await?;
            input::check(
                view,
                cx,
                "cancel dismisses the preview without sending",
                |app, _| app.sessions[i].messages.len() == 2 && controls::bounds(reply).is_err(),
            )?;
        }
    }
    Ok(())
}

#[test]
fn reply_cards_examples_prepare_without_external_queries() {
    for zh in [false, true] {
        let theme = Theme {
            zh,
            dark: false,
            ui: 13.,
            prose: 15.,
            reduce_motion: true,
            reduce_transparency: false,
        };
        for sample in samples(theme) {
            let prepared = gpui_intelligent_ui::Prepared::parse(sample.program)
                .unwrap_or_else(|error| panic!("{}: {error}", sample.frame_name));
            assert!(prepared.document().queries.is_empty());
            assert!(prepared.document().warnings.is_empty());
        }
    }
}
