//! Lightweight built-in localization for `kettu-markdown` (English and Simplified Chinese).

use std::sync::atomic::{AtomicBool, Ordering};

static CHINESE: AtomicBool = AtomicBool::new(false);

/// Selects Chinese (`true`) or English (`false`) UI labels for rendered Markdown widgets.
pub fn set_language(zh: bool) {
    CHINESE.store(zh, Ordering::Relaxed);
}

/// Returns `true` when Simplified Chinese UI labels are active.
pub fn is_chinese() -> bool {
    CHINESE.load(Ordering::Relaxed)
}

#[inline]
pub(crate) fn pick(en: &'static str, zh: &'static str) -> &'static str {
    if is_chinese() { zh } else { en }
}

macro_rules! tr {
    ("editor.markdown.preview_timeout") => {
        $crate::i18n::pick(
            "Markdown preview timed out. Edit the document or reopen the preview.",
            "Markdown 预览超时，请编辑文档或重新打开预览。",
        )
    };
    ("editor.markdown.copy") => {
        $crate::i18n::pick("Copy", "复制")
    };
    ("editor.markdown.line_count_one") => {
        $crate::i18n::pick("1 line", "1 行")
    };
    ("editor.markdown.line_count_many", count = $count:expr $(,)?) => {
        if $crate::i18n::is_chinese() {
            format!("{} 行", $count)
        } else {
            format!("{} lines", $count)
        }
    };
    ("editor.markdown.edit_table_source") => {
        $crate::i18n::pick("Edit table source", "编辑表格源码")
    };
    ("editor.markdown.callout_abstract") => {
        $crate::i18n::pick("Abstract", "摘要")
    };
    ("editor.markdown.callout_tip") => {
        $crate::i18n::pick("Tip", "提示")
    };
    ("editor.markdown.callout_note") => {
        $crate::i18n::pick("Note", "笔记")
    };
    ("editor.markdown.callout_success") => {
        $crate::i18n::pick("Success", "结论")
    };
    ("editor.markdown.callout_question") => {
        $crate::i18n::pick("Question", "思考")
    };
    ("editor.markdown.callout_warning") => {
        $crate::i18n::pick("Warning", "注意")
    };
    ("editor.markdown.callout_danger") => {
        $crate::i18n::pick("Danger", "警示")
    };
    ("editor.markdown.callout_example") => {
        $crate::i18n::pick("Example", "示例")
    };
    ("editor.markdown.callout_quote") => {
        $crate::i18n::pick("Quote", "引用")
    };
    ("editor.markdown.frontmatter_title") => {
        $crate::i18n::pick("Properties", "属性")
    };
    ("editor.markdown.frontmatter_add_property") => {
        $crate::i18n::pick("+ Add property", "+ 添加属性")
    };
    ("editor.markdown.frontmatter_nested") => {
        $crate::i18n::pick("(nested)", "(嵌套结构)")
    };
    ("editor.markdown.raw_html_isolated") => {
        $crate::i18n::pick(
            "Raw HTML (sandboxed, not executed)",
            "HTML 原文（安全隔离，未执行）",
        )
    };
    ("editor.markdown.remote_image_blocked", label = $label:expr $(,)?) => {
        if $crate::i18n::is_chinese() {
            format!("远程图片未自动加载（隐私保护）：{}", $label)
        } else {
            format!(
                "Remote image not loaded automatically (privacy protection): {}",
                $label
            )
        }
    };
    ("editor.markdown.open_in_browser") => {
        $crate::i18n::pick("Open in browser", "在浏览器打开")
    };
    ("editor.markdown.local_image_label", target = $target:expr $(,)?) => {
        if $crate::i18n::is_chinese() {
            format!("本地图片：{}", $target)
        } else {
            format!("Local image: {}", $target)
        }
    };
    ("editor.markdown.empty_editor_placeholder") => {
        $crate::i18n::pick(
            "Click here to start typing Markdown…",
            "点击此处开始输入 Markdown 内容…",
        )
    };
    ("editor.markdown.footnotes_title") => {
        $crate::i18n::pick("Footnotes", "脚注")
    };
    ("editor.markdown.mermaid_tab_diagram") => {
        $crate::i18n::pick("Diagram", "图表")
    };
    ("editor.markdown.mermaid_tab_source") => {
        $crate::i18n::pick("Source", "源码")
    };
    ("editor.markdown.mermaid_kind_flowchart") => {
        $crate::i18n::pick("Flowchart", "流程图")
    };
    ("editor.markdown.mermaid_kind_sequence") => {
        $crate::i18n::pick("Sequence", "时序图")
    };
    ("editor.markdown.mermaid_kind_state") => {
        $crate::i18n::pick("State", "状态图")
    };
    ("editor.markdown.mermaid_kind_class") => {
        $crate::i18n::pick("Class", "类图")
    };
    ("editor.markdown.mermaid_kind_er") => {
        $crate::i18n::pick("ER Diagram", "ER 图")
    };
    ("editor.markdown.mermaid_kind_pie") => {
        $crate::i18n::pick("Pie Chart", "饼图")
    };
    ("editor.markdown.mermaid_kind_mindmap") => {
        $crate::i18n::pick("Mindmap", "思维导图")
    };
    ("editor.markdown.mermaid_kind_gantt") => {
        $crate::i18n::pick("Gantt", "甘特图")
    };
    ("editor.markdown.mermaid_err_empty") => {
        $crate::i18n::pick("Mermaid code block is empty", "Mermaid 代码块为空")
    };
    ("editor.markdown.mermaid_err_unsupported", diagram_type = $diagram_type:expr $(,)?) => {
        if $crate::i18n::is_chinese() {
            format!(
                "暂不支持 Mermaid 的 `{}` 图表类型，已自动保留源码展示",
                $diagram_type
            )
        } else {
            format!(
                "Mermaid diagram type `{}` is not supported yet; showing source code instead",
                $diagram_type
            )
        }
    };
    ("editor.markdown.mermaid_err_syntax", line = $line:expr, message = $message:expr $(,)?) => {
        if $crate::i18n::is_chinese() {
            format!("Mermaid 语法解析失败（第 {} 行）：{}", $line, $message)
        } else {
            format!("Mermaid syntax error (line {}): {}", $line, $message)
        }
    };
    ("editor.markdown.mermaid_err_too_large", message = $message:expr $(,)?) => {
        if $crate::i18n::is_chinese() {
            format!("Mermaid 图表规模超出安全渲染上限：{}", $message)
        } else {
            format!(
                "Mermaid diagram exceeds safe rendering limits: {}",
                $message
            )
        }
    };
    ("editor.markdown.mermaid_unrecognized_header", header = $header:expr $(,)?) => {
        if $crate::i18n::is_chinese() {
            format!("无法识别的 Mermaid 图表声明 `{}`", $header)
        } else {
            format!("Unrecognized Mermaid diagram header `{}`", $header)
        }
    };
    ("editor.markdown.mermaid_flowchart_too_many_nodes", max = $max:expr $(,)?) => {
        if $crate::i18n::is_chinese() {
            format!("流程图节点数超过上限 {}", $max)
        } else {
            format!("Flowchart node count exceeds limit ({})", $max)
        }
    };
    ("editor.markdown.mermaid_flowchart_too_many_edges", max = $max:expr $(,)?) => {
        if $crate::i18n::is_chinese() {
            format!("流程图连线数超过上限 {}", $max)
        } else {
            format!("Flowchart edge count exceeds limit ({})", $max)
        }
    };
    ("editor.markdown.mermaid_flowchart_empty") => {
        $crate::i18n::pick(
            "No valid nodes or edges found in flowchart",
            "流程图中未解析到有效节点或连线",
        )
    };
    ("editor.markdown.mermaid_flowchart_parse_stmt", stmt = $stmt:expr $(,)?) => {
        if $crate::i18n::is_chinese() {
            format!("无法解析流程图语句：`{}`", $stmt)
        } else {
            format!("Unable to parse flowchart statement: `{}`", $stmt)
        }
    };
    ("editor.markdown.mermaid_flowchart_missing_target") => {
        $crate::i18n::pick("Missing target node after edge", "连线右侧缺少目标节点")
    };
    ("editor.markdown.mermaid_sequence_too_many_participants", max = $max:expr $(,)?) => {
        if $crate::i18n::is_chinese() {
            format!("时序图参与者数量超过上限 {}", $max)
        } else {
            format!(
                "Sequence diagram participant count exceeds limit ({})",
                $max
            )
        }
    };
    ("editor.markdown.mermaid_sequence_too_many_items", max = $max:expr $(,)?) => {
        if $crate::i18n::is_chinese() {
            format!("时序图消息/块数量超过上限 {}", $max)
        } else {
            format!(
                "Sequence diagram message/block count exceeds limit ({})",
                $max
            )
        }
    };
    ("editor.markdown.mermaid_sequence_empty") => {
        $crate::i18n::pick(
            "No valid participants or messages found in sequence diagram",
            "时序图中未解析到有效参与者或消息",
        )
    };
    ("editor.markdown.mermaid_state_too_many_nodes", max = $max:expr $(,)?) => {
        if $crate::i18n::is_chinese() {
            format!("状态图节点数超过上限 {}", $max)
        } else {
            format!("State diagram node count exceeds limit ({})", $max)
        }
    };
    ("editor.markdown.mermaid_state_empty") => {
        $crate::i18n::pick(
            "No valid state nodes found in state diagram",
            "状态图中未解析到有效状态节点",
        )
    };
    ("editor.markdown.mermaid_class_too_many_nodes", max = $max:expr $(,)?) => {
        if $crate::i18n::is_chinese() {
            format!("类图节点数超过上限 {}", $max)
        } else {
            format!("Class diagram node count exceeds limit ({})", $max)
        }
    };
    ("editor.markdown.mermaid_class_empty") => {
        $crate::i18n::pick(
            "No valid class definitions or relationships found in class diagram",
            "类图中未解析到有效类定义或关系",
        )
    };
    ("editor.markdown.mermaid_er_too_many_entities", max = $max:expr $(,)?) => {
        if $crate::i18n::is_chinese() {
            format!("ER 图实体数超过上限 {}", $max)
        } else {
            format!("ER diagram entity count exceeds limit ({})", $max)
        }
    };
    ("editor.markdown.mermaid_er_empty") => {
        $crate::i18n::pick(
            "No valid entities or relationships found in ER diagram",
            "ER 图中未解析到有效实体或关系",
        )
    };
    ("editor.markdown.mermaid_pie_invalid_value", value = $value:expr $(,)?) => {
        if $crate::i18n::is_chinese() {
            format!("饼图数值无效：`{}`", $value)
        } else {
            format!("Invalid pie chart value: `{}`", $value)
        }
    };
    ("editor.markdown.mermaid_pie_non_negative") => {
        $crate::i18n::pick(
            "Pie chart values must be non-negative finite numbers",
            "饼图数值必须为非负有限实数",
        )
    };
    ("editor.markdown.mermaid_pie_too_many_slices", max = $max:expr $(,)?) => {
        if $crate::i18n::is_chinese() {
            format!("饼图分片数超过上限 {}", $max)
        } else {
            format!("Pie chart slice count exceeds limit ({})", $max)
        }
    };
    ("editor.markdown.mermaid_pie_empty") => {
        $crate::i18n::pick(
            "No valid data slices found in pie chart",
            "饼图中未解析到有效数据分片",
        )
    };
    ("editor.markdown.mermaid_mindmap_too_many_nodes", max = $max:expr $(,)?) => {
        if $crate::i18n::is_chinese() {
            format!("思维导图节点数超过上限 {}", $max)
        } else {
            format!("Mindmap node count exceeds limit ({})", $max)
        }
    };
    ("editor.markdown.mermaid_mindmap_no_root") => {
        $crate::i18n::pick("No root node found in mindmap", "思维导图中未解析到根节点")
    };
    ("editor.markdown.gantt_default_section") => {
        $crate::i18n::pick("Default section", "默认阶段")
    };
    ("editor.markdown.mermaid_gantt_too_many_tasks", max = $max:expr $(,)?) => {
        if $crate::i18n::is_chinese() {
            format!("甘特图任务数超过上限 {}", $max)
        } else {
            format!("Gantt chart task count exceeds limit ({})", $max)
        }
    };
    ("editor.markdown.mermaid_gantt_empty") => {
        $crate::i18n::pick(
            "No valid tasks found in Gantt chart",
            "甘特图中未解析到有效任务条目",
        )
    };
}

pub(crate) use tr;
