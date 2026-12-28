//! Isolated conversations for manual inspection and native window captures.
use super::{controls, frame};
use crate::{Message, Session, Workbench, ui::Theme};
use gpui::{AsyncWindowContext, Context, Entity, Result};
use std::path::Path;

struct Sample {
    kind: &'static str,
    frame_name: &'static str,
    title: &'static str,
    question: &'static str,
    body: &'static str,
}

fn samples(t: Theme) -> [Sample; 20] {
    [
        Sample {
            kind: "chart",
            frame_name: "chart",
            title: t.tr("Search latency", "搜索性能"),
            question: t.tr("Which pages load faster now?", "优化后，哪些页面加载得更快了？"),
            body: t.tr(
                r#"title: Search improved the most, saving 320 ms
kind: bar
unit: ms
base: Before
|Page|Before|After|
|Home|320|180|
|Search|480|160|
|Details|240|150|
|Saved|290|120|"#,
                r#"title: 搜索页提速最大，加载时间缩短了 320 毫秒
kind: bar
unit: ms
base: 优化前
|页面|优化前|优化后|
|首页|320|180|
|搜索|480|160|
|详情|240|150|
|收藏|290|120|"#,
            ),
        },
        Sample {
            kind: "stats",
            frame_name: "stats",
            title: t.tr("Key metrics", "关键指标"),
            question: t.tr("How is search performing today?", "今天的搜索服务表现怎么样？"),
            body: t.tr(
                r#"title: Latency and errors are down
|Metric|Value|Change|Trend|
|Requests|128,450|+12.4%|70,86,75,93,104,106,128|
|P95 latency|160 ms|−32%|390,340,360,240,250,190,160|
|Error rate|0.08%|−0.04 pp|23,18,22,12,14,9,8|"#,
                r#"title: 延迟和错误率都在下降
|指标|数值|变化|趋势|
|请求量|128,450|+12.4%|70,86,75,93,104,106,128|
|P95 延迟|160 ms|−32%|390,340,360,240,250,190,160|
|错误率|0.08%|−0.04 pp|23,18,22,12,14,9,8|"#,
            ),
        },
        Sample {
            kind: "choice",
            frame_name: "choice",
            title: t.tr("Test scenario", "选择回归场景"),
            question: t.tr("Which test should we run first?", "下一轮回归建议优先测什么？"),
            body: t.tr(
                r#"title: Choose a regression test
best: Slow network
|Scenario|Goal|Time|
|Slow network|Check the first page on a slow connection|10 min|
|Large dataset|Scroll and filter a long list|20 min|
|Cold start|Check the effect of a cold cache|15 min|"#,
                r#"title: 选择下一轮回归场景
best: 弱网访问
|场景|验证目标|耗时|
|弱网访问|确认慢速连接下的首屏体验|10 分钟|
|大数据量|验证长列表的滚动与筛选|20 分钟|
|冷启动|排查本地缓存对首屏的影响|15 分钟|"#,
            ),
        },
        Sample {
            kind: "form",
            frame_name: "form",
            title: t.tr("Test budget", "估算测试成本"),
            question: t.tr("Let me adjust test duration and concurrency.", "把压测时长和并发数做成可调参数。"),
            body: t.tr(
                r#"title: Estimate the total request volume
out: Requests = clients * mins * 60
note: Each client sends one request per second.
|Name|Key|Control|Value|
|Clients|clients|1..40/1|12|
|Duration|mins|5..60/5 min|15|
|Request logging|logs|switch|on|"#,
                r#"title: 调整压测参数，估算请求总量
out: 预计请求数 = clients * mins * 60
note: 每个客户端每秒发送一次请求。
|参数|标识|控件|值|
|并发客户端|clients|1..40/1|12|
|运行时长|mins|5..60/5 分钟|15|
|记录请求日志|logs|switch|on|"#,
            ),
        },
        Sample {
            kind: "checks",
            frame_name: "checks",
            title: t.tr("Release checks", "发布检查"),
            question: t.tr("Can we ship? Show me what needs attention.", "能发布了吗？列出需要关注的测试。"),
            body: t.tr(
                r#"title: One slow-network test still fails
time: 2 min 18 s
|Check|State|Detail|
|Unit tests|42 passed|Search and indexing|
|API tests|8 passed|All endpoints|
|First paint|failed|Expected: < 200 ms\nReceived: 240 ms|
|Browser support|running|Checking dark mode|"#,
                r#"title: 还有一项弱网测试未通过
time: 2 min 18 s
|检查|状态|详情|
|单元测试|42 passed|覆盖查询与索引|
|接口测试|8 passed|全部接口|
|首屏耗时|failed|Expected: < 200 ms\nReceived: 240 ms|
|浏览器兼容性|running|正在验证深色模式|"#,
            ),
        },
        Sample {
            kind: "compare",
            frame_name: "compare",
            title: t.tr("Compare options", "方案对比"),
            question: t.tr("Compare three caching options.", "对比三种缓存方案。"),
            body: t.tr(
                r#"title: In-memory caching is a quick win
best: Memory
|Metric|None|Memory|Disk|
|Latency|480 ms|160 ms|210 ms|
|Offline reads|No|No|Yes|
|Survives restart|No|No|Yes|
|Effort|0 days|1 day|3 days|"#,
                r#"title: 推荐内存缓存，读取快且改动小
best: 内存缓存
|指标|无缓存|内存缓存|磁盘缓存|
|读取延迟|480 ms|160 ms|210 ms|
|离线读取|不支持|不支持|支持|
|重启后保留|不支持|不支持|支持|
|开发时间|0 天|1 天|3 天|"#,
            ),
        },
        Sample {
            kind: "usage",
            frame_name: "usage",
            title: t.tr("Resource usage", "资源用量"),
            question: t.tr("How much capacity is left on staging?", "检查预发布环境还有多少可用资源。"),
            body: t.tr(
                r#"title: Disk is at 92%, remove old builds
|Resource|Used|Limit|Note|
|Disk|92 GB|100 GB|Remove old builds|
|Memory|6 GB|8 GB|Monitor peaks|
|Bandwidth|280 GB|1 TB|Plenty of capacity|"#,
                r#"title: 磁盘使用率已达 92%，建议清理旧构建
|资源|已用|上限|备注|
|磁盘|92 GB|100 GB|清理构建产物|
|内存|6 GB|8 GB|关注峰值|
|带宽|280 GB|1 TB|余量充足|"#,
            ),
        },
        Sample {
            kind: "timeline",
            frame_name: "timeline",
            title: t.tr("Release schedule", "上线日程"),
            question: t.tr("Show the morning release schedule.", "把上午的发布安排整理成时间轴。"),
            body: t.tr(
                r#"title: Canary rollout starts at 10
now: 10:15
|Time|Event|Detail|State|
|09:00-09:30|Preflight|Verify rollback build|done|
|09:30-10:00|Warm cache|Load popular queries|done|
|10:00-10:45|Canary|Shift 10% of traffic|running|
|11:00-11:30|Full rollout|Check error rate|waiting|"#,
                r#"title: 10 点开始灰度发布
now: 10:15
|时间|事项|说明|状态|
|09:00-09:30|上线检查|确认回滚版本|done|
|09:30-10:00|缓存预热|导入热门查询|done|
|10:00-10:45|灰度发布|开放 10% 流量|running|
|11:00-11:30|全量上线|复核错误率|waiting|"#,
            ),
        },
        Sample {
            kind: "steps",
            frame_name: "steps",
            title: t.tr("Release progress", "发布进度"),
            question: t.tr("How far along is the release?", "现在进展到哪一步了？"),
            body: t.tr(
                r#"title: Checking canary traffic
|Step|State|Detail|
|Build|done|v2.4.0|
|Deploy to staging|done|Build verified|
|Observe canary|running|Compare P95 latency|
|Full rollout|waiting|Await results|"#,
                r#"title: 正在验证灰度流量
|步骤|状态|详情|
|构建发布包|done|v2.4.0|
|部署至预发布环境|done|构建已通过校验|
|观察灰度流量|running|对比 P95 延迟|
|全量上线|waiting|等待检查结果|"#,
            ),
        },
        Sample {
            kind: "ask",
            frame_name: "ask",
            title: t.tr("Release choices", "确认发布选项"),
            question: t.tr("What do you need me to confirm before release?", "发布前还有什么需要我确认的？"),
            body: t.tr(
                r#"title: Confirm traffic and observation window
|Question|Options|Suggested|
|Initial traffic|5%,10%,20%|10%|
|Observation window|15 min,30 min,60 min|30 min|"#,
                r#"title: 确认灰度范围和监控时长
|问题|选项|建议|
|首批流量|5%,10%,20%|10%|
|观察时长|15 分钟,30 分钟,60 分钟|30 分钟|"#,
            ),
        },
        Sample {
            kind: "table",
            frame_name: "table",
            title: t.tr("API timing", "接口耗时"),
            question: t.tr("List API timing and status in a sortable table.", "按接口列出耗时和状态，方便排序。"),
            body: t.tr(
                r#"title: Search has the highest tail latency
bar: P95 (ms)
|Route|Requests|P95 (ms)|Status|
|/search|64200|160|passed|
|/items|40510|150|passed|
|/tags|5610|82|passed|
|/saved|18130|120|passed|"#,
                r#"title: 搜索接口的尾延迟最高
bar: P95 (ms)
|接口|请求数|P95 (ms)|状态|
|/search|64200|160|passed|
|/items|40510|150|passed|
|/tags|5610|82|passed|
|/saved|18130|120|passed|"#,
            ),
        },
        Sample {
            kind: "code",
            frame_name: "code",
            title: t.tr("Code notes", "代码标注"),
            question: t.tr("How does this avoid duplicate requests?", "解释一下这里怎么避免重复请求。"),
            body: t.tr(
                r#"title: Look up the key before querying
lang: ts
file: search.ts
---
const hit = cache.get(key) // (1)
if (hit) return hit
const rows = await search(key)
cache.set(key, rows) // (2)
return rows
|Mark|Note|
|1|Reuse matching results immediately.|
|2|Cache only successful queries.|"#,
                r#"title: 先查缓存，未命中才查询
lang: ts
file: search.ts
---
const hit = cache.get(key) // (1)
if (hit) return hit
const rows = await search(key)
cache.set(key, rows) // (2)
return rows
|标记|说明|
|1|相同关键词直接复用结果。|
|2|查询成功后才写入缓存。|"#,
            ),
        },
        Sample {
            kind: "gallery",
            frame_name: "gallery",
            title: t.tr("Icon gallery", "图标预览"),
            question: t.tr("Show the three icon variants together.", "把三款图标排在一起看看。"),
            body: t.tr(
                r#"title: Three origami icon colors
|File|Caption|
|orange.png|Orange|
|indigo.png|Indigo|
|sage.png|Sage|"#,
                r#"title: 折纸图标的三种配色
|文件|说明|
|orange.png|暖橙|
|indigo.png|靛蓝|
|sage.png|鼠尾草绿|"#,
            ),
        },
        Sample {
            kind: "gallery",
            frame_name: "gallery-shots",
            title: t.tr("Screenshot gallery", "界面截图预览"),
            question: t.tr("Show the five desktop UI screenshots together.", "把五张桌面端界面截图排在一起看看。"),
            body: t.tr(
                r#"title: Desktop UI screenshots
|File|Caption|
|out/ui-review/workbench-light.webp|Workbench (Light)|
|out/ui-review/marketplace-light.webp|Marketplace|
|out/ui-review/workbench-dark.webp|Workbench (Dark)|
|out/ui-review/workflows-light.webp|Workflows (Light)|
|out/ui-review/workflows-dark.webp|Workflows (Dark)|"#,
                r#"title: 原生界面实测截图
|文件|说明|
|out/ui-review/workbench-light.webp|工作台浅色界面|
|out/ui-review/marketplace-light.webp|扩展市场|
|out/ui-review/workbench-dark.webp|工作台深色界面|
|out/ui-review/workflows-light.webp|工作流浅色|
|out/ui-review/workflows-dark.webp|工作流深色|"#,
            ),
        },
        Sample {
            kind: "files",
            frame_name: "files",
            title: t.tr("Changed files", "文件改动"),
            question: t.tr("Which files changed?", "这次改动涉及哪些文件？"),
            body: t.tr(
                r#"title: Changes focus on search and its tests
|Path|Changes|Note|
|src/search.ts|+46 −18|Use the cache|
|src/cache.ts|+35 −2|Bound entry count|
|tests/search.test.ts|+72 −5|Cover expiry and retries|"#,
                r#"title: 改动集中在查询逻辑和测试
|路径|增删|说明|
|src/search.ts|+46 −18|接入缓存|
|src/cache.ts|+35 −2|限制条目数量|
|tests/search.test.ts|+72 −5|补充过期和重试用例|"#,
            ),
        },
        Sample {
            kind: "points",
            frame_name: "points",
            title: t.tr("Performance notes", "性能分析"),
            question: t.tr("What made the search page faster?", "为什么这次能快这么多？"),
            body: t.tr(
                r#"title: Cache hits account for most of the gain
|Point|Why|Saved|
|Reuse results|Popular queries skip disk reads|210 ms|
|Batch requests|Fetch filters and rows together|75 ms|
|Lazy thumbnails|Load visible items only|35 ms|"#,
                r#"title: 缓存命中贡献了大部分提速
|原因|说明|节省时间|
|复用查询结果|热门查询跳过数据库读取|210 ms|
|合并网络请求|一次取回筛选项和列表|75 ms|
|延迟加载缩略图|只加载可见内容|35 ms|"#,
            ),
        },
        Sample {
            kind: "facts",
            frame_name: "facts",
            title: t.tr("Environment details", "环境信息"),
            question: t.tr("Which environment did we test?", "确认一下这次的测试环境。"),
            body: t.tr(
                r#"title: Staging environment
|Name|Value|
|Version|v2.4.0|
|Region|Asia Pacific · Singapore|
|System|Linux x64|
|Runtime|Node.js 24|
|Cache size|256 MB|
|Clients|12|"#,
                r#"title: 预发布环境
|名称|值|
|版本|v2.4.0|
|区域|亚太 · 新加坡|
|系统|Linux x64|
|运行时|Node.js 24|
|缓存容量|256 MB|
|并发客户端|12|"#,
            ),
        },
        Sample {
            kind: "links",
            frame_name: "links",
            title: t.tr("References", "参考资料"),
            question: t.tr("Which cache references did you use?", "用到了哪些缓存相关文档？"),
            body: t.tr(
                r#"title: Caching references
|Name|URL|State|Note|
|HTTP caching|https://developer.mozilla.org/en-US/docs/Web/HTTP/Guides/Caching|Guide|Expiration|
|Cache API|https://developer.mozilla.org/en-US/docs/Web/API/Cache|Guide|Reads and writes|
|HTTP Caching|https://www.rfc-editor.org/rfc/rfc9111|Standard|RFC 9111|"#,
                r#"title: 缓存策略与实现参考
|名称|URL|状态|备注|
|HTTP 缓存|https://developer.mozilla.org/zh-CN/docs/Web/HTTP/Guides/Caching|参考|缓存有效期|
|Cache API|https://developer.mozilla.org/zh-CN/docs/Web/API/Cache|参考|键值读写|
|HTTP Caching|https://www.rfc-editor.org/rfc/rfc9111|规范|RFC 9111|"#,
            ),
        },
        Sample {
            kind: "todo",
            frame_name: "todo",
            title: t.tr("Preflight tasks", "上线前待办"),
            question: t.tr("What do I need to do before release?", "整理一下我还需要做的事。"),
            body: t.tr(
                r#"title: Confirm these three steps
|Task|How|
|Verify version|Check the branch and target version|
|Run regression tests|$ pnpm test search|
|Confirm rollback|Keep the previous stable build|"#,
                r#"title: 上线前请确认这三项
|事项|操作|
|核对版本|确认当前分支和目标版本|
|运行回归测试|$ pnpm test search|
|确认回滚方案|保留上一个稳定版本|"#,
            ),
        },
        Sample {
            kind: "draft",
            frame_name: "draft",
            title: t.tr("Release draft", "通知草稿"),
            question: t.tr("Draft a message for the test team for my review.", "帮我写一条给测试组的通知，先给我过目。"),
            body: t.tr(
                r#"title: Release announcement
to: QA team
subject: Search canary
---
Hi team,

We will move 10% of search traffic to the new build at 10 AM. Please check first paint on slow networks and verify that all results appear.

Include steps and timestamps with any issues. Thanks!"#,
                r#"title: 发布通知草稿
to: 测试组
subject: 搜索服务灰度验证
---
大家好，

搜索服务将在上午 10 点开放 10% 的流量。请重点检查弱网下的首屏速度和搜索结果是否完整。

如有异常，请附上复现步骤和时间。谢谢！"#,
            ),
        },
    ]
}

pub(crate) fn sessions(t: Theme) -> Vec<Session> {
    samples(t)
        .into_iter()
        .map(|sample| {
            Session::new(
                t.tr("Reply cards demo", "回复卡片示例").into(),
                sample.title,
                "CodexMark",
                vec![
                    Message::User(sample.question.into()),
                    Message::Assistant(format!("```ui {}\n{}\n```", sample.kind, sample.body)),
                ],
            )
        })
        .collect()
}

pub(crate) fn seed_gallery(app: &mut Workbench, cx: &mut Context<Workbench>) {
    let list = samples(app.theme);
    if let Some(index) = list
        .iter()
        .position(|sample| sample.frame_name == "gallery")
    {
        for (name, png) in [
            (
                "orange.png",
                include_bytes!("../../../../resources/app-icons/origami-orange.png").as_slice(),
            ),
            (
                "indigo.png",
                include_bytes!("../../../../resources/app-icons/origami-indigo.png").as_slice(),
            ),
            (
                "sage.png",
                include_bytes!("../../../../resources/app-icons/origami-sage.png").as_slice(),
            ),
        ] {
            app.seed_preview_image(index, name, png, cx);
        }
    }
    if let Some(index) = list
        .iter()
        .position(|sample| sample.frame_name == "gallery-shots")
    {
        for (name, bytes) in [
            (
                "out/ui-review/workbench-light.webp",
                include_bytes!("../../../../assets/workbench-light.webp").as_slice(),
            ),
            (
                "out/ui-review/marketplace-light.webp",
                include_bytes!("../../../../assets/marketplace-light.webp").as_slice(),
            ),
            (
                "out/ui-review/workbench-dark.webp",
                include_bytes!("../../../../assets/workbench-dark.webp").as_slice(),
            ),
            (
                "out/ui-review/workflows-light.webp",
                include_bytes!("../../../../assets/workflows-light.webp").as_slice(),
            ),
            (
                "out/ui-review/workflows-dark.webp",
                include_bytes!("../../../../assets/workflows-dark.webp").as_slice(),
            ),
        ] {
            app.seed_preview_image(index, name, bytes, cx);
        }
    }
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
        let (button, after) = match sample.frame_name {
            "chart" => (t.tr("Table", "表格"), t.tr("Chart", "图表")),
            "choice" => (
                t.tr("○ Large dataset", "○ 大数据量"),
                t.tr("✓ Large dataset", "✓ 大数据量"),
            ),
            "todo" => (
                t.tr("□ Verify version", "□ 核对版本"),
                t.tr("✓ Verify version", "✓ 核对版本"),
            ),
            "form" => (t.tr("On", "开启"), t.tr("Off", "关闭")),
            "gallery-shots" => (t.tr("Enlarge", "放大"), t.tr("Restore size", "恢复大小")),
            _ => continue,
        };
        controls::hit(&format!("reply-card-{button}"), cx).await?;
        frame(dir, &format!("{}-changed", sample.frame_name), cx).await?;
        controls::bounds(&format!("reply-card-{after}"))?;
        super::input::hover_at(10., 10., std::time::Duration::from_millis(80), cx).await?;
    }
    Ok(())
}
