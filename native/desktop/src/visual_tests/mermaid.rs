//! Isolated Mermaid rendering scenes for visual inspection and native window captures.
use super::{controls, frame, input};
use crate::{Message, Session, Workbench, ui::Theme};
use gpui::{AsyncWindowContext, Entity, Result};
use std::path::Path;

struct Sample {
    name: &'static str,
    title: &'static str,
    question: &'static str,
    reply: &'static str,
}

fn samples(t: Theme) -> [Sample; 4] {
    [
        Sample {
            name: "flowchart",
            title: t.tr("Architecture flowchart", "系统架构流程图"),
            question: t.tr(
                "Draw the request lifecycle of Kettu's native desktop and host services.",
                "画一下 Kettu 桌面端与后台服务的请求流转架构图。",
            ),
            reply: t.tr(
                concat!(
                    "Here is the end-to-end request flow between GPUI and the local host:\n\n",
                    "```mermaid\n",
                    "flowchart LR\n",
                    "  subgraph desktop [GPUI Desktop]\n",
                    "    UI([Composer / Thread]) --> Router{Local or Remote?}\n",
                    "  end\n",
                    "  Router -->|Local| Host[Node Agent Host]\n",
                    "  Router -.->|Encrypted| Relay[Remote Host / SSH]\n",
                    "  Host --> Kernel[(Rust Host Kernel)]\n",
                    "  Host --> Agent((Coding Agent CLI))\n",
                    "```\n\n",
                    "Hover the top-right corner to open fullscreen vector zoom, switch to source, or copy.",
                ),
                concat!(
                    "这是 GPUI 桌面端与本机服务之间的完整请求链路：\n\n",
                    "```mermaid\n",
                    "flowchart LR\n",
                    "  subgraph desktop [GPUI 桌面端]\n",
                    "    UI([输入框 / 会话流]) --> Router{本机还是远端?}\n",
                    "  end\n",
                    "  Router -->|本机| Host[Node Agent 宿主]\n",
                    "  Router -.->|加密通道| Relay[远端主机 / SSH]\n",
                    "  Host --> Kernel[(Rust 原生内核)]\n",
                    "  Host --> Agent((终端智能体 CLI))\n",
                    "```\n\n",
                    "悬停图表右上角可全屏矢量缩放、切换源码或复制 Mermaid 定义。",
                ),
            ),
        },
        Sample {
            name: "sequence",
            title: t.tr("Sequence diagram", "交互时序图"),
            question: t.tr(
                "Show the streaming reply and diagram rendering sequence.",
                "展示流式回复和 Mermaid 图表渲染的交互时序。",
            ),
            reply: t.tr(
                concat!(
                    "```mermaid\n",
                    "sequenceDiagram\n",
                    "  autonumber\n",
                    "  actor U as User\n",
                    "  participant UI as GPUI Thread\n",
                    "  participant Engine as kettu-markdown\n",
                    "  U->>UI: Send prompt\n",
                    "  UI->>+Engine: Stream fenced mermaid block\n",
                    "  alt Fence closed & valid\n",
                    "    Engine-->>UI: Cached GPU MermaidCanvas\n",
                    "  else Syntax error\n",
                    "    Engine-->>-UI: Honest error bar + source toggle\n",
                    "  end\n",
                    "  Note right of UI: Zero WebView, native text shaping\n",
                    "```\n",
                ),
                concat!(
                    "```mermaid\n",
                    "sequenceDiagram\n",
                    "  autonumber\n",
                    "  actor U as 用户\n",
                    "  participant UI as GPUI 对话流\n",
                    "  participant Engine as kettu-markdown\n",
                    "  U->>UI: 发送消息\n",
                    "  UI->>+Engine: 流式解析 Mermaid 围栏\n",
                    "  alt 围栏闭合且语法有效\n",
                    "    Engine-->>UI: 返回缓存矢量 MermaidCanvas\n",
                    "  else 语法解析失败\n",
                    "    Engine-->>-UI: 诚实错误提示 + 一键查看源码\n",
                    "  end\n",
                    "  Note right of UI: 零 WebView，原生矢量与文字排版\n",
                    "```\n",
                ),
            ),
        },
        Sample {
            name: "er_and_pie",
            title: t.tr("ER & Pie diagrams", "ER 图与饼图"),
            question: t.tr(
                "Show a data model ER diagram and a Pie chart.",
                "画一张会话数据 ER 图和一张任务耗时饼图。",
            ),
            reply: t.tr(
                concat!(
                    "```mermaid\n",
                    "erDiagram\n",
                    "  PROJECT ||--o{ SESSION : owns\n",
                    "  SESSION ||--|{ MESSAGE : contains\n",
                    "  SESSION {\n",
                    "    string id PK\n",
                    "    string agent\n",
                    "  }\n",
                    "```\n\n",
                    "```mermaid\n",
                    "pie showData\n",
                    "  title Frame Budget\n",
                    "  \"Layout\" : 28\n",
                    "  \"Text Shaping\" : 42\n",
                    "  \"GPU Paint\" : 30\n",
                    "```\n",
                ),
                concat!(
                    "```mermaid\n",
                    "erDiagram\n",
                    "  PROJECT ||--o{ SESSION : 包含\n",
                    "  SESSION ||--|{ MESSAGE : 记录\n",
                    "  SESSION {\n",
                    "    string id PK\n",
                    "    string agent\n",
                    "  }\n",
                    "```\n\n",
                    "```mermaid\n",
                    "pie showData\n",
                    "  title 渲染耗时占比\n",
                    "  \"布局计算\" : 28\n",
                    "  \"文字排版\" : 42\n",
                    "  \"GPU 绘制\" : 30\n",
                    "```\n",
                ),
            ),
        },
        Sample {
            name: "error",
            title: t.tr("Syntax error fallback", "语法错误回退"),
            question: t.tr(
                "What happens if a Mermaid block has invalid syntax?",
                "如果 Mermaid 语法有误会怎么显示？",
            ),
            reply: concat!(
                "```mermaid\n",
                "not_a_diagram\n",
                "  A --> B\n",
                "```\n",
            ),
        },
    ]
}

pub(crate) fn sessions(t: Theme) -> Vec<Session> {
    samples(t)
        .into_iter()
        .map(|sample| {
            Session::new(
                t.tr("Mermaid demo", "Mermaid 渲染示例").into(),
                sample.title,
                "CodexMark",
                vec![
                    Message::User(sample.question.into()),
                    Message::Assistant(sample.reply.into()),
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
        cx.update(|window, cx| {
            view.update(cx, |app, cx| {
                app.open_session(i, window, cx);
                if let Some(session) = app.sessions.get_mut(i) {
                    session.list.scroll_to_reveal_item(0);
                }
            })
        })?;
        frame(dir, sample.name, cx).await?;
        match sample.name {
            "flowchart" => {
                controls::bounds("mermaid-diagram")?;
                controls::hit("mermaid-expand", cx).await?;
                frame(dir, "flowchart-lightbox", cx).await?;
                controls::bounds("lightbox-image")?;
                input::key("escape", cx).await?;
                super::wait_for_frame("flowchart-closed", cx).await?;
                controls::hit("mermaid-source", cx).await?;
                frame(dir, "flowchart-source", cx).await?;
            }
            "error" => {
                controls::bounds("mermaid-error")?;
                controls::hit("mermaid-source-toggle", cx).await?;
                frame(dir, "error-source", cx).await?;
            }
            _ => {
                controls::bounds("mermaid-diagram")?;
            }
        }
    }
    Ok(())
}
