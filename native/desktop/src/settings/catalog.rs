use crate::ui::Theme;

use super::shortcuts_page::{SHORTCUT_DEFS, ShortcutGroup};

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash)]
pub(crate) enum SectionId {
    #[default]
    General,
    Appearance,
    Conversation,
    Notifications,
    Shortcuts,
    Account,
    Browser,
    Remote,
    Agents,
    Roles,
    Harnesses,
    Providers,
    Memory,
    Workflows,
    Bots,
    Devtools,
    Permissions,
    Artifacts,
    Usage,
    Storage,
    Advanced,
    Updates,
    About,
}

pub(crate) const CLIENT_SECTIONS: &[SectionId] = &[
    SectionId::General,
    SectionId::Appearance,
    SectionId::Conversation,
    SectionId::Notifications,
    SectionId::Shortcuts,
    SectionId::Account,
    SectionId::Browser,
];

pub(crate) const HOST_SECTIONS: &[SectionId] = &[
    SectionId::Remote,
    SectionId::Agents,
    SectionId::Roles,
    SectionId::Harnesses,
    SectionId::Providers,
    SectionId::Memory,
    SectionId::Workflows,
    SectionId::Bots,
    SectionId::Devtools,
    SectionId::Permissions,
    SectionId::Artifacts,
    SectionId::Usage,
    SectionId::Storage,
    SectionId::Advanced,
];

pub(crate) const APP_SECTIONS: &[SectionId] = &[SectionId::Updates, SectionId::About];

pub(crate) const ALL_SECTIONS: &[SectionId] = &[
    SectionId::General,
    SectionId::Appearance,
    SectionId::Conversation,
    SectionId::Notifications,
    SectionId::Shortcuts,
    SectionId::Account,
    SectionId::Browser,
    SectionId::Remote,
    SectionId::Agents,
    SectionId::Roles,
    SectionId::Harnesses,
    SectionId::Providers,
    SectionId::Memory,
    SectionId::Workflows,
    SectionId::Bots,
    SectionId::Devtools,
    SectionId::Permissions,
    SectionId::Artifacts,
    SectionId::Usage,
    SectionId::Storage,
    SectionId::Advanced,
    SectionId::Updates,
    SectionId::About,
];

impl SectionId {
    pub(crate) fn available_in_live(self) -> bool {
        let _ = self;
        true
    }

    pub(crate) const fn index(self) -> usize {
        match self {
            Self::General => 0,
            Self::Appearance => 1,
            Self::Conversation => 2,
            Self::Notifications => 3,
            Self::Shortcuts => 4,
            Self::Account => 5,
            Self::Browser => 6,
            Self::Remote => 7,
            Self::Agents => 8,
            Self::Roles => 9,
            Self::Harnesses => 10,
            Self::Providers => 11,
            Self::Memory => 12,
            Self::Workflows => 13,
            Self::Bots => 14,
            Self::Devtools => 15,
            Self::Permissions => 16,
            Self::Artifacts => 17,
            Self::Usage => 18,
            Self::Storage => 19,
            Self::Advanced => 20,
            Self::Updates => 21,
            Self::About => 22,
        }
    }

    pub(crate) const fn icon(self) -> &'static str {
        match self {
            Self::General => "Settings02Icon",
            Self::Appearance => "PaintBoardIcon",
            Self::Conversation => "BubbleChatIcon",
            Self::Notifications => "Notification01Icon",
            Self::Shortcuts => "KeyboardIcon",
            Self::Account => "UserCircleIcon",
            Self::Browser => "Globe02Icon",
            Self::Remote => "ComputerPhoneSyncIcon",
            Self::Agents => "AiBrain01Icon",
            Self::Roles => "UserStar01Icon",
            Self::Harnesses => "PackageIcon",
            Self::Providers => "PlugSocketIcon",
            Self::Memory => "Notebook01Icon",
            Self::Workflows => "WorkflowSquare03Icon",
            Self::Bots => "BotIcon",
            Self::Devtools => "ComputerTerminal01Icon",
            Self::Permissions => "SquareLock02Icon",
            Self::Artifacts => "StackStarIcon",
            Self::Usage => "PieChartIcon",
            Self::Storage => "HardDriveIcon",
            Self::Advanced => "Setting07Icon",
            Self::Updates => "RefreshIcon",
            Self::About => "InformationCircleIcon",
        }
    }

    pub(crate) fn title(self, t: Theme) -> &'static str {
        match self {
            Self::General => t.tr("General", "通用"),
            Self::Appearance => t.tr("Appearance", "外观"),
            Self::Conversation => t.tr("Conversation", "对话"),
            Self::Notifications => t.tr("Notifications", "通知"),
            Self::Shortcuts => t.tr("Shortcuts", "快捷键"),
            Self::Account => t.tr("Account", "账号"),
            Self::Browser => t.tr("Browser", "浏览器"),
            Self::Remote => t.tr("Remote control", "远程控制"),
            Self::Agents => t.tr("Agents", "智能体"),
            Self::Roles => t.tr("Roles", "角色"),
            Self::Harnesses => t.tr("Harnesses", "Harness"),
            Self::Providers => t.tr("Model providers", "模型 API"),
            Self::Memory => t.tr("Memory", "记忆"),
            Self::Workflows => t.tr("Workflows", "工作流"),
            Self::Bots => "Bots",
            Self::Devtools => t.tr("Developer tools", "开发工具"),
            Self::Permissions => t.tr("Permissions", "权限"),
            Self::Artifacts => t.tr("Artifacts", "产物"),
            Self::Usage => t.tr("Usage", "用量"),
            Self::Storage => t.tr("Storage", "存储"),
            Self::Advanced => t.tr("Advanced", "高级"),
            Self::Updates => t.tr("Updates", "更新"),
            Self::About => t.tr("About", "关于"),
        }
    }

    pub(crate) const fn max_width(self) -> f32 {
        match self {
            Self::Harnesses => 800.,
            _ => 640.,
        }
    }

    const fn search_en(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Appearance => "appearance",
            Self::Conversation => "conversation",
            Self::Notifications => "notifications",
            Self::Shortcuts => "shortcuts",
            Self::Account => "account",
            Self::Browser => "browser",
            Self::Remote => "remote control",
            Self::Agents => "agents",
            Self::Roles => "roles",
            Self::Harnesses => "harnesses",
            Self::Providers => "model providers api",
            Self::Memory => "memory",
            Self::Workflows => "workflows",
            Self::Bots => "bots",
            Self::Devtools => "developer tools git terminal ssh",
            Self::Permissions => "permissions security",
            Self::Artifacts => "artifacts",
            Self::Usage => "usage",
            Self::Storage => "storage archived",
            Self::Advanced => "advanced",
            Self::Updates => "updates",
            Self::About => "about",
        }
    }

    const fn search_zh(self) -> &'static str {
        match self {
            Self::General => "通用",
            Self::Appearance => "外观",
            Self::Conversation => "对话",
            Self::Notifications => "通知",
            Self::Shortcuts => "快捷键",
            Self::Account => "账号 账户",
            Self::Browser => "浏览器",
            Self::Remote => "远程控制 远程访问",
            Self::Agents => "智能体",
            Self::Roles => "角色",
            Self::Harnesses => "harness 驱动器",
            Self::Providers => "模型 api 服务商",
            Self::Memory => "记忆",
            Self::Workflows => "工作流",
            Self::Bots => "bots 机器人",
            Self::Devtools => "开发工具 git 终端",
            Self::Permissions => "权限 安全",
            Self::Artifacts => "产物 作品",
            Self::Usage => "用量",
            Self::Storage => "存储 归档",
            Self::Advanced => "高级",
            Self::Updates => "更新",
            Self::About => "关于",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum SubPage {
    CloudSync,
    HostDetail,
    AgentDetail(String),
    HarnessDetail(usize),
    ArchivedSessions,
    SshServers,
    SshCredentials,
    SshAudit,
}

#[derive(Copy, Clone)]
pub(crate) struct SearchEntry {
    pub row_id: &'static str,
    pub section: SectionId,
    pub en_group: &'static str,
    pub zh_group: &'static str,
    pub en_title: &'static str,
    pub zh_title: &'static str,
    pub en_desc: &'static str,
    pub zh_desc: &'static str,
    pub keywords: &'static str,
}

impl SearchEntry {
    const fn new(
        row_id: &'static str,
        section: SectionId,
        group: (&'static str, &'static str),
        title: (&'static str, &'static str),
        desc: (&'static str, &'static str),
        keywords: &'static str,
    ) -> Self {
        Self {
            row_id,
            section,
            en_group: group.0,
            zh_group: group.1,
            en_title: title.0,
            zh_title: title.1,
            en_desc: desc.0,
            zh_desc: desc.1,
            keywords,
        }
    }
}

pub(crate) const CATALOG: &[SearchEntry] = &[
    // General
    SearchEntry::new(
        "general-language",
        SectionId::General,
        ("Language", "语言"),
        ("Language", "语言"),
        (
            "Menus, settings and Kettu's own messages.",
            "菜单、设置和 Kettu 自身的提示。智能体仍用你写给它的语言回复。",
        ),
        "locale english chinese i18n 中文 英文 语言 翻译",
    ),
    SearchEntry::new(
        "general-launch-login",
        SectionId::General,
        ("Startup and quit", "启动和退出"),
        ("Open at login", "开机自启动"),
        (
            "Available in the installed app.",
            "仅在已安装的应用中可用。",
        ),
        "autostart boot startup login 开机自启动 自启",
    ),
    SearchEntry::new(
        "general-restore-session",
        SectionId::General,
        ("Startup and quit", "启动和退出"),
        ("Restore the last session on launch", "启动时恢复上次的会话"),
        (
            "A split view comes back with its panes.",
            "分屏会连同其中的窗格一起恢复。",
        ),
        "restore launch panes 恢复上次会话 分屏",
    ),
    SearchEntry::new(
        "general-auto-resume",
        SectionId::General,
        ("Startup and quit", "启动和退出"),
        (
            "Auto-resume sessions after update restart",
            "应用更新重启后自动继续会话",
        ),
        (
            "Automatically resumes running sessions interrupted by an update restart.",
            "更新重启后自动续跑被打断的运行中会话。",
        ),
        "update restart resume 自动续跑 自动继续",
    ),
    SearchEntry::new(
        "general-keep-tray",
        SectionId::General,
        ("Startup and quit", "启动和退出"),
        ("Run in the background", "在后台运行"),
        (
            "Keeps sessions and routines running after you close the window.",
            "关闭窗口后，会话和定时任务在通知区域中继续运行。",
        ),
        "menu bar background close tray 托盘 菜单栏 通知区域 后台",
    ),
    SearchEntry::new(
        "general-confirm-quit",
        SectionId::General,
        ("Startup and quit", "启动和退出"),
        ("Ask before quitting", "退出前先询问"),
        (
            "Only while an agent or a terminal command is still running.",
            "仅在智能体或终端命令仍在运行时。",
        ),
        "cmd+q ctrl+q confirm quit exit 退出前询问 确认退出",
    ),
    // Appearance
    SearchEntry::new(
        "appearance-theme",
        SectionId::Appearance,
        ("Theme", "主题"),
        ("Color theme", "配色主题"),
        (
            "Built-in Kettu paper & ink palette; browse community themes in Marketplace.",
            "内置 Kettu 纸墨配色，可前往市场浏览更多主题。",
        ),
        "marketplace palette skin 主题 配色 市场",
    ),
    SearchEntry::new(
        "appearance-color-mode",
        SectionId::Appearance,
        ("Theme", "主题"),
        ("Color mode", "外观模式"),
        (
            "Switch between System, Light, and Dark interface appearance.",
            "在跟随系统、浅色与深色模式之间切换。",
        ),
        "dark light night day system 深色 浅色 暗黑 亮色 模式",
    ),
    SearchEntry::new(
        "appearance-effort-style",
        SectionId::Appearance,
        ("Theme", "主题"),
        ("Thinking effort control style", "思考强度控件样式"),
        (
            "Choose Dial, Spectrum trail, or Harmonic wave in model menus.",
            "选择模型菜单中的表盘、光谱轨迹或谐波样式。",
        ),
        "effort dial spectrum wave glow 思考强度 表盘 光谱 谐波",
    ),
    SearchEntry::new(
        "appearance-app-icon",
        SectionId::Appearance,
        ("Icons", "图标"),
        ("Application & tray icon", "应用与托盘图标"),
        (
            "Pick the desktop tile finish and system bar glyph style.",
            "选择桌面应用图标质感与系统状态栏图标风格。",
        ),
        "dock taskbar menubar fox icon 应用图标 托盘图标",
    ),
    SearchEntry::new(
        "appearance-zoom",
        SectionId::Appearance,
        ("Typography & scale", "排版与缩放"),
        ("Interface zoom", "界面缩放"),
        (
            "Scale the entire workbench UI from 80% to 150%.",
            "在 80% 至 150% 之间整体缩放工作台界面。",
        ),
        "scale dpi magnify 100% 缩放 放大 缩小",
    ),
    SearchEntry::new(
        "appearance-text-size",
        SectionId::Appearance,
        ("Typography & scale", "排版与缩放"),
        ("Text size", "正文字号"),
        (
            "Adjust interface chrome and agent reply prose font sizes.",
            "调整界面控件字号与智能体回复正文阅读字号。",
        ),
        "font size ui prose small default large 字号 字体大小 正文",
    ),
    SearchEntry::new(
        "appearance-code-size",
        SectionId::Appearance,
        ("Typography & scale", "排版与缩放"),
        ("Code font size", "代码字号"),
        (
            "Monospace size for diffs, tool call output, and code blocks.",
            "代码块、差异对比与工具输出的等宽字体大小。",
        ),
        "monospace code block diff 代码字号 等宽",
    ),
    SearchEntry::new(
        "appearance-fonts",
        SectionId::Appearance,
        ("Typography & scale", "排版与缩放"),
        ("Font families", "字体族配置"),
        (
            "Select typefaces for interface labels, reply prose, and code.",
            "分别设置界面、回复正文与代码区域的字体族。",
        ),
        "inter manrope source serif jetbrains mono 字体",
    ),
    SearchEntry::new(
        "appearance-toolbar",
        SectionId::Appearance,
        ("Toolbar", "工具栏"),
        ("Toolbar buttons", "工具栏按钮"),
        (
            "Choose which buttons appear in the top window bar.",
            "选择窗口顶部这一排工具栏显示哪些按钮。",
        ),
        "toolbar title bar buttons 工具栏 顶栏 标题栏 按钮",
    ),
    SearchEntry::new(
        "appearance-sidebar-pins",
        SectionId::Appearance,
        ("Sidebar", "侧边栏"),
        ("Multi-computer pinned position", "多电脑置顶位置"),
        (
            "Group pinned projects and sessions by computer or at the top.",
            "显示全部电脑时，置顶的项目和会话归在各自电脑下或汇总到侧边栏顶部。",
        ),
        "sidebar pinned global host 多电脑 置顶 侧边栏",
    ),
    SearchEntry::new(
        "appearance-window-sidebar",
        SectionId::Appearance,
        ("Window & sidebar", "窗口与侧栏"),
        (
            "Keep window on top & sidebar navigation",
            "窗口置顶与侧栏导航项",
        ),
        (
            "Pin window above other apps, hover-open sidebar, and choose visible pages.",
            "窗口置顶、边缘悬停展开侧栏，并自定义侧栏显示的页面入口。",
        ),
        "always on top pin sidebar pages overview routines bots 置顶 侧边栏",
    ),
    SearchEntry::new(
        "appearance-close-last-tab",
        SectionId::Appearance,
        ("Window & sidebar", "窗口与侧栏"),
        (
            "Close the side panel with its last tab",
            "关闭最后一个标签页时收起侧边栏",
        ),
        (
            "Close the side panel when you close its last tab.",
            "关掉侧边栏最后一个标签页时直接收起侧边栏，不再停留在面板列表。",
        ),
        "side panel sidebar close collapse last tab 面板列表 右侧 收起 标签页",
    ),
    SearchEntry::new(
        "appearance-reduce-motion",
        SectionId::Appearance,
        ("Accessibility", "无障碍与动效"),
        ("Reduce motion", "减少动态效果"),
        (
            "Replace spring transitions and shimmer animations with instant state changes.",
            "关闭弹簧过渡与流光动画，改为即时状态切换。",
        ),
        "animation accessibility spring shimmer 减少动态 动画 无障碍",
    ),
    SearchEntry::new(
        "appearance-reduce-transparency",
        SectionId::Appearance,
        ("Accessibility", "无障碍与动效"),
        ("Reduce transparency", "降低透明度"),
        (
            "Use fully opaque surfaces for sidebars, cards, and popovers.",
            "为侧栏、卡片与弹出层使用完全不透明背景。",
        ),
        "opaque blur glass contrast 透明度 毛玻璃 不透明",
    ),
    // Conversation
    SearchEntry::new(
        "conv-send-key",
        SectionId::Conversation,
        ("Composer", "输入框"),
        ("Send with", "发送快捷键"),
        (
            "Press Shift+Enter for a new line when sending with Enter, or Enter otherwise.",
            "选 Enter 发送时按 Shift+Enter 换行，否则按 Enter 换行。",
        ),
        "enter newline submit 发送 回车 换行",
    ),
    SearchEntry::new(
        "conv-running-behavior",
        SectionId::Conversation,
        ("Composer", "输入框"),
        ("While a turn is running", "运行中发送消息"),
        (
            "Queue follow-up prompts or steer the active turn immediately.",
            "一轮进行中发送时的默认行为：加入队列或立即发送。",
        ),
        "queue steer interrupt 队列 插队 立即发送",
    ),
    SearchEntry::new(
        "conv-restore-cancelled",
        SectionId::Conversation,
        ("Composer", "输入框"),
        ("Restore prompt on cancel", "取消回合时恢复输入内容"),
        (
            "Restore the last sent prompt without replacing an unsent draft.",
            "打断输出后回填上一条提示词到输入框，并保留未发送草稿。",
        ),
        "cancel stop draft 恢复 草稿 中止",
    ),
    SearchEntry::new(
        "conv-restore-attachments",
        SectionId::Conversation,
        ("Composer", "输入框"),
        ("Also restore attachments", "同时回填附件"),
        (
            "Restore attached images and files with the interrupted prompt.",
            "打断回填时一并恢复刚刚发出的图片和文件附件。",
        ),
        "restore attachment cancel 恢复 草稿 附件 中止",
    ),
    SearchEntry::new(
        "conv-thinking-blocks",
        SectionId::Conversation,
        ("Thread & steps", "对话流与步骤"),
        ("Thinking blocks", "思考过程展示"),
        (
            "Expand reasoning while streaming, keep expanded, or collapse by default.",
            "流式输出时展开推理、始终展开或默认折叠。",
        ),
        "reasoning cot thought 思考 推理 折叠 展开",
    ),
    SearchEntry::new(
        "conv-tool-expand",
        SectionId::Conversation,
        ("Thread & steps", "对话流与步骤"),
        (
            "Tool call disclosure & auto-collapse",
            "工具调用展开与回合后收起",
        ),
        (
            "Control nested tool step expansion and compact finished turns.",
            "控制工具调用卡片默认展开层级以及回合结束后的自动收起。",
        ),
        "tool calls steps collapse depth 工具调用 步骤 折叠",
    ),
    SearchEntry::new(
        "conv-board-placement",
        SectionId::Conversation,
        ("Board", "看板"),
        ("Board placement & auto-hide", "看板显示位置与自动隐藏"),
        (
            "Float cards on the right or merge into the right Side panel.",
            "设置看板右侧多卡悬浮或合并到右侧 Side，以及新会话默认展开。",
        ),
        "board floating side panel 看板 悬浮 侧边栏",
    ),
    SearchEntry::new(
        "conv-code-layout",
        SectionId::Conversation,
        ("Layout & code", "版式与代码"),
        (
            "Conversation width & code wrapping",
            "对话阅读宽度与代码换行",
        ),
        (
            "Set reading column width and soft-wrap long code lines.",
            "调整对话正文列宽与代码块长行自动折行。",
        ),
        "width wrap code blocks 列宽 代码换行",
    ),
    // Notifications
    SearchEntry::new(
        "notify-preview",
        SectionId::Notifications,
        ("Preview", "预览"),
        ("Test desktop notification", "发送测试通知"),
        (
            "Preview how Kettu alerts appear and trigger a live workbench notice.",
            "预览桌面通知卡片并触发一次即时通知反馈。",
        ),
        "test alert toast 测试通知 提醒",
    ),
    SearchEntry::new(
        "notify-events",
        SectionId::Notifications,
        ("Triggers", "触发条件"),
        (
            "Turn finished, approval needed, and failures",
            "回合完成、等待审批与异常失败提醒",
        ),
        (
            "Choose which background agent events send a desktop notification.",
            "选择哪些后台会话事件需要发送系统通知。",
        ),
        "background waiting permission error 审批 完成 失败 后台通知",
    ),
    SearchEntry::new(
        "notify-sound",
        SectionId::Notifications,
        ("Sound & badge", "音效与角标"),
        (
            "Notification sound & taskbar badge",
            "提示音效与任务栏未读角标",
        ),
        (
            "Configure audio cues and unread dot on the app icon.",
            "开启提示音、选择音色并控制任务栏或程序坞未读圆点。",
        ),
        "audio chime mute dock badge 声音 音效 角标 静音",
    ),
    // Shortcuts (Global toggle; 15 customizable items are indexed live from SHORTCUT_DEFS)
    SearchEntry::new(
        "shortcut-global-toggle",
        SectionId::Shortcuts,
        ("Global", "全局"),
        ("Show or hide Kettu", "显示或隐藏 Kettu"),
        (
            "System-wide hotkey to summon or hide the Kettu window from anywhere.",
            "在任意应用中唤起或隐藏 Kettu 主窗口的全局热键。",
        ),
        "global hotkey summon 全局快捷键 唤起 隐藏",
    ),
    // Account
    SearchEntry::new(
        "account-cloud",
        SectionId::Account,
        ("Kettu Cloud", "Kettu 云服务"),
        ("Use Kettu cloud & sign-in", "使用 Kettu 云服务与登录"),
        (
            "Toggle cloud relay/sync features or run strictly in self-hosted local mode.",
            "开关 Kettu 云中继与同步功能，或完全以纯本地自托管模式运行。",
        ),
        "login sign in self-hosted cloud 账号 登录 云服务 自托管",
    ),
    SearchEntry::new(
        "account-sync",
        SectionId::Account,
        ("Sync", "云同步"),
        ("Cloud sync preferences", "云同步内容设置"),
        (
            "Choose whether settings, roles, and routines sync when signed in.",
            "管理登录后需要端到端同步的设置、角色与定时任务。",
        ),
        "e2ee backup sync 同步 备份",
    ),
    // Browser
    SearchEntry::new(
        "browser-engine",
        SectionId::Browser,
        ("Engine", "浏览器引擎"),
        (
            "Default session browser & desktop bridge",
            "默认会话浏览器与桌面浏览器连接",
        ),
        (
            "Use built-in preview pane or connect Chrome / Edge via extension.",
            "使用内置预览浏览器，或通过扩展连接外部桌面浏览器。",
        ),
        "chrome edge webview extension 内置浏览器 扩展",
    ),
    SearchEntry::new(
        "browser-privacy",
        SectionId::Browser,
        ("Privacy & links", "隐私与链接"),
        (
            "Isolate project cookies, idle tab unload & link confirmation",
            "项目级 Cookie 隔离、闲置标签释放与外链确认",
        ),
        (
            "Keep storage isolated per workspace and confirm untrusted external URLs.",
            "按项目隔离会话存储，并在打开陌生外部域名时要求确认。",
        ),
        "cookies cache clear links 安全 外链 清理缓存 隔离",
    ),
    // Remote
    SearchEntry::new(
        "remote-access",
        SectionId::Remote,
        ("Remote control", "远程控制"),
        ("Allow paired devices to connect", "允许已配对设备远程连接"),
        (
            "Expose encrypted agent host access over LAN, Tailscale, or Kettu relay.",
            "通过局域网、Tailscale 或中继接受已配对手机与电脑的加密连接。",
        ),
        "qr pairing short code phone ios android tailscale relay 配对 手机 添加设备 局域网 远程控制 远程访问 短码 二维码 扫码",
    ),
    SearchEntry::new(
        "remote-this-computer",
        SectionId::Remote,
        ("Hosts", "电脑"),
        ("This computer & paired devices", "本机名称与已配对设备"),
        (
            "Inspect local host identity and paired remote clients.",
            "查看本机标识并管理已授权的远程客户端设备。",
        ),
        "hostname device revoke 本机 设备名称",
    ),
    SearchEntry::new(
        "remote-prevent-sleep",
        SectionId::Remote,
        ("Remote control", "远程控制"),
        ("Prevent idle sleep", "防止系统空闲休眠"),
        (
            "Keep this computer reachable while idle.",
            "远程访问开启时保持唤醒。",
        ),
        "ac power 电源 睡眠 锁屏",
    ),
    SearchEntry::new(
        "remote-discoverable",
        SectionId::Remote,
        ("Relay failover", "中继组合与故障切换"),
        ("Account discovery", "同账号设备发现"),
        (
            "Connect via Kettu relay pools or a private relay.",
            "通过官方或自建中继连接设备。",
        ),
        "sponsored premium latency 赞助中继 优质中继 自建中继 中继测速 节点",
    ),
    SearchEntry::new(
        "remote-direct",
        SectionId::Remote,
        ("Remote control", "远程控制"),
        ("Direct connection", "直连"),
        (
            "Set the TCP port and check LAN or VPN addresses.",
            "设置直连端口，查看局域网和 VPN 地址。",
        ),
        "tailscale lan 局域网 内网",
    ),
    // Agents
    SearchEntry::new(
        "agents-list",
        SectionId::Agents,
        ("On this computer", "这台电脑上的"),
        ("Installed coding agents", "这台电脑上的智能体"),
        (
            "Inspect accounts, plan limits, sign-in state and per-agent configuration.",
            "查看各智能体的账号、套餐用量、登录状态与独立配置。",
        ),
        "claude codex antigravity opencode anthropic openai 智能体 账号 套餐 用量 添加",
    ),
    SearchEntry::new(
        "agents-defaults",
        SectionId::Agents,
        ("Sessions and runs", "会话与运行"),
        ("Default agent", "默认智能体"),
        (
            "Which agent New session starts with.",
            "新建会话时默认使用的智能体。",
        ),
        "default agent new session 默认智能体 新建会话",
    ),
    SearchEntry::new(
        "agents-auto-title",
        SectionId::Agents,
        ("Sessions and runs", "会话与运行"),
        ("Write titles for new sessions", "为新会话生成标题"),
        (
            "A small model names each session once, on its plan.",
            "由小模型为每个会话命名一次，会用掉少量智能体的套餐额度。",
        ),
        "title naming auto generate session title 标题 命名 自动生成",
    ),
    SearchEntry::new(
        "agents-prompt-suggestions",
        SectionId::Agents,
        ("Sessions and runs", "会话与运行"),
        ("Suggest the next message", "建议下一条消息"),
        (
            "After a turn, the empty message box shows what you might say next; Tab fills it in.",
            "一轮结束后，空着的输入框显示你接下来可能要说的话，按 Tab 填入。",
        ),
        "suggestion predict next message tab autocomplete 建议 预测 下一条 补全",
    ),
    SearchEntry::new(
        "agents-light-model",
        SectionId::Agents,
        ("Sessions and runs", "会话与运行"),
        ("Model for lightweight tasks", "轻量任务的模型"),
        (
            "Writes titles, branch names, commit messages, report drafts and thinking translations.",
            "用来写标题、分支名、提交信息、问题报告草稿和思考翻译，用掉这个智能体的套餐额度。",
        ),
        "lightweight small model title branch commit translation 轻量 小模型 标题 提交 翻译",
    ),
    SearchEntry::new(
        "agents-localize-titles",
        SectionId::Agents,
        ("Sessions and runs", "会话与运行"),
        (
            "Auto-localize upstream English titles",
            "自动本地化上游英文标题",
        ),
        (
            "Localize English session titles pushed by upstream agents without overriding manual renames.",
            "中文界面下，对 Antigravity / Claude Code / OpenCode 等推送的英文会话标题按需本地化。",
        ),
        "localize translate upstream english title 本地化 翻译 英文 标题",
    ),
    SearchEntry::new(
        "agents-title-rules",
        SectionId::Agents,
        ("Sessions and runs", "会话与运行"),
        (
            "Session title naming constraints (optional)",
            "会话标题命名约束（可选）",
        ),
        (
            "Leave empty to keep the default prompt; appended to lightweight title prompts when set.",
            "留空时保持默认提示词不变；填写后附加到轻量模型的标题提示词中。",
        ),
        "title constraint prompt style language 标题 命名 约束 提示词",
    ),
    SearchEntry::new(
        "agents-thinking-model",
        SectionId::Agents,
        ("Sessions and runs", "会话与运行"),
        ("Thinking translation model", "思考翻译模型"),
        (
            "Model used to translate thinking summaries. Follows the lightweight task model by default.",
            "用于翻译思考摘要的模型。默认跟随轻量任务模型。",
        ),
        "thinking translation reasoning summary 思考 翻译 模型 推理",
    ),
    SearchEntry::new(
        "agents-idle-release",
        SectionId::Agents,
        ("Idle sessions", "空闲会话"),
        ("Release idle sessions’ agents", "释放空闲会话的智能体"),
        (
            "End idle session agent processes to free memory and resume them on the next message.",
            "释放会结束空闲会话的智能体进程来省内存，下次发消息时接回。",
        ),
        "idle release memory process cache 空闲 释放 内存 进程",
    ),
    SearchEntry::new(
        "agents-started",
        SectionId::Agents,
        ("Sessions agents start", "智能体开的会话"),
        ("Sub-session limits & archiving", "子会话上限与自动归档权限"),
        (
            "Optional caps on concurrent working sub-sessions, reports, unarchived children and archiving.",
            "配置同时工作的子会话个数、回报次数、未归档数上限及归档权限。",
        ),
        "started sub-session working reports unarchived archive 子会话 上限 归档",
    ),
    SearchEntry::new(
        "agents-backup-limit",
        SectionId::Agents,
        ("Limits", "限额"),
        (
            "Continue after reset & backup account switch",
            "限额重置后自动继续与备用账号切换",
        ),
        (
            "Carry on when a plan window resets or hand off to a same-model backup account.",
            "被套餐限额停下的会话在窗口重置后继续，或遇限额自动切换同模型备用账号。",
        ),
        "plan limit quota reset continue backup account 套餐 限额 重置 继续 备用账号",
    ),
    // Roles
    SearchEntry::new(
        "roles-custom",
        SectionId::Roles,
        ("Roles", "角色库"),
        ("Custom agent roles & templates", "自定义角色与预设模板"),
        (
            "Create reusable reviewer, architect, or auditor personas in memory.",
            "创建或添加代码审查、架构设计等可复用角色提示词。",
        ),
        "persona system prompt reviewer architect 角色 提示词 模板",
    ),
    // Harnesses
    SearchEntry::new(
        "harnesses-bridges",
        SectionId::Harnesses,
        ("Harnesses", "Harness"),
        ("SDK & ACP protocol harnesses", "SDK 与 ACP 协议驱动器"),
        (
            "Inspect Claude Agent SDK, Codex app-server, OpenCode, Pi RPC, and Cline.",
            "查看 Claude Agent SDK、Codex app-server、Pi RPC 与 ACP 驱动状态。",
        ),
        "acp sdk cli rpc cline pi harness 驱动 协议",
    ),
    // Providers
    SearchEntry::new(
        "providers-endpoints",
        SectionId::Providers,
        ("Model providers", "模型 API"),
        (
            "Custom API keys & model gateways",
            "自定义 API 密钥与模型网关",
        ),
        (
            "Route OpenRouter, Ollama, or custom OpenAI/Anthropic endpoints.",
            "配置 OpenRouter、本地 Ollama 或兼容模型 API 端点。",
        ),
        "api key base url openrouter ollama deepseek 密钥 网关 接口 模型api",
    ),
    // Memory
    SearchEntry::new(
        "memory-layers",
        SectionId::Memory,
        ("Memory", "跨会话记忆"),
        ("Project & global agent memory", "项目记忆与全局用户记忆"),
        (
            "Control whether agents read and propose durable cross-session notes.",
            "管理智能体跨会话读写项目事实与个人偏好的能力。",
        ),
        "remember notes markdown index 记忆 长期偏好",
    ),
    // Workflows
    SearchEntry::new(
        "workflows-skills",
        SectionId::Workflows,
        ("Workflows", "工作流"),
        (
            "Enable workflows, step concurrency & Auto model pool",
            "启用工作流、步骤并发与 Auto 候选模型池",
        ),
        (
            "Control whether agents suggest workflows, concurrent steps, and Auto agent picks.",
            "控制智能体能否发起工作流、同时进行的步骤数以及 Auto 可选智能体。",
        ),
        "workflows auto steps default agent model pool 工作流 步骤 自动挑选 模型池",
    ),
    // Bots
    SearchEntry::new(
        "bots-autonomy",
        SectionId::Bots,
        ("Bots", "Bots"),
        (
            "Bot turn concurrency & blocked handoff",
            "Bot 并发回合数与阻塞转交",
        ),
        (
            "Limit simultaneous Bot turns and archive completed autonomous threads.",
            "限制自动化助手同时运行的回合数量，并自动归档已完成任务。",
        ),
        "autonomous coordinator concurrency inbox bots 机器人 并发",
    ),
    // Devtools
    SearchEntry::new(
        "devtools-git",
        SectionId::Devtools,
        ("Git", "Git"),
        (
            "Background git fetch & commit staging",
            "后台 Git 状态刷新与提交暂存",
        ),
        (
            "Periodic remote status checks and commit staging defaults.",
            "定期获取远端分支差异并配置提交暂存默认行为。",
        ),
        "git fetch branch stage diff 开发工具 分支 仓库 提交",
    ),
    SearchEntry::new(
        "devtools-new-workspace",
        SectionId::Devtools,
        ("Worktrees", "工作树"),
        (
            "Default workspace, worktree location & AutoFix limit",
            "新建会话工作区、工作树位置与 AutoFix 熔断次数",
        ),
        (
            "Pick local folder or new worktree by default and set worktree root.",
            "设置新建项目会话默认使用本地文件夹或新工作树，以及工作树存放位置。",
        ),
        "worktree workspace autofix 工作树 工作区 熔断",
    ),
    SearchEntry::new(
        "devtools-ssh-enabled",
        SectionId::Devtools,
        ("SSH servers", "SSH 服务器"),
        (
            "Managed SSH servers, credentials & audit log",
            "托管 SSH 服务器、凭据与审计日志",
        ),
        (
            "Let agents use managed SSH servers with credential isolation and audit logs.",
            "按本机托管远程 SSH 服务器清单、凭据隔离存储并记录审计日志。",
        ),
        "ssh server credentials audit log 服务器 凭据 审计日志",
    ),
    SearchEntry::new(
        "devtools-terminal",
        SectionId::Devtools,
        ("Terminal", "终端"),
        (
            "Terminal shell, font size & Ctrl+C/V",
            "终端默认 Shell、字号与复制粘贴快捷键",
        ),
        (
            "Choose PowerShell/zsh, preview 12–14 px terminal font, and clipboard keys.",
            "选择默认终端 Shell，实时预览 12/13/14 号终端字体与快捷键。",
        ),
        "pwsh powershell bash zsh xterm font size 终端 字号 命令行 shell",
    ),
    // Permissions
    SearchEntry::new(
        "permissions-guardrails",
        SectionId::Permissions,
        ("Permissions", "权限"),
        (
            "Strict permissions & destructive command guard",
            "收紧权限与高危命令拦截",
        ),
        (
            "Require confirmation before shell commands, force pushes, or disk deletes.",
            "在执行终端命令、强制推送或删除文件前要求用户确认。",
        ),
        "sandbox approval rm git push strict 收紧权限 安全 审批 拦截",
    ),
    SearchEntry::new(
        "permissions-computer-use",
        SectionId::Permissions,
        ("Computer use", "Computer use"),
        (
            "Computer use (cua-driver) & credential vault",
            "Computer use (cua-driver) 与凭据保险箱",
        ),
        (
            "Desktop GUI automation driver status and scoped agent secrets.",
            "查看 cua-driver 桌面自动化驱动状态与智能体专用凭据。",
        ),
        "cua-driver screen mouse keyboard keychain 电脑操控 屏幕 密钥",
    ),
    // Artifacts
    SearchEntry::new(
        "artifacts-mcp",
        SectionId::Artifacts,
        ("Artifacts", "产物"),
        (
            "Built-in Kettu MCP & workspace document sync",
            "内置 Kettu MCP 服务与文档同步",
        ),
        (
            "Expose artifact/browser tools to agents and mirror files into projects.",
            "向智能体提供产物与画布工具，并将生成文档同步保存到项目目录。",
        ),
        "mcp canvas html slides share 产物 作品 画布 预览 分享",
    ),
    // Usage
    SearchEntry::new(
        "usage-local-scan",
        SectionId::Usage,
        ("Accounting", "本地统计"),
        ("Usage on this computer", "统计本机智能体用量"),
        (
            "Estimate tokens from local agent sessions in memory.",
            "统计当前会话智能体消息的 Token 消耗。",
        ),
        "tokens cost spend logs sync 用量 费用 统计 同步",
    ),
    SearchEntry::new(
        "usage-sidebar-composer",
        SectionId::Usage,
        ("Meters", "仪表显示"),
        (
            "Sidebar meter, composer usage indicators & token unit",
            "侧栏用量摘要、输入框指标与 Token 单位",
        ),
        (
            "Pick which quota/context gauges appear in the sidebar and composer footer.",
            "选择侧边栏与输入框底部展示的上下文窗口、套餐限额及单位格式。",
        ),
        "context ring plan limit 5h weekly unit 套餐 限额 上下文 单位",
    ),
    SearchEntry::new(
        "usage-clear",
        SectionId::Usage,
        ("Data", "数据管理"),
        ("Clear Kettu's usage record", "清空 Kettu 用量统计记录"),
        (
            "Reset cached token tallies stored in Kettu.",
            "清空 Kettu 缓存的用量汇总。",
        ),
        "reset delete clear tally 清空 重置 统计数据",
    ),
    // Storage
    SearchEntry::new(
        "storage-sessions",
        SectionId::Storage,
        ("Sessions", "会话"),
        ("Archived sessions", "已归档会话"),
        (
            "View and reopen archived sessions from this workbench.",
            "查看并重新打开已归档的真实会话。",
        ),
        "archive reopen restore disk cache 归档 重新打开 恢复 存储",
    ),
    // Advanced
    SearchEntry::new(
        "advanced-proxy",
        SectionId::Advanced,
        ("Network", "网络代理"),
        (
            "HTTP / SOCKS5 proxy configuration",
            "HTTP / SOCKS5 网络代理设置",
        ),
        (
            "Inherit system proxy environment variables, connect direct, or set custom URL.",
            "继承系统环境变量代理、直连，或配置自定义代理地址与绕过列表。",
        ),
        "proxy socks5 http no_proxy bypass 代理 网络 端口",
    ),
    SearchEntry::new(
        "advanced-diagnostics",
        SectionId::Advanced,
        ("Diagnostics", "诊断与调试"),
        (
            "Detailed protocol logs & developer debug mode",
            "详细协议诊断记录与开发者调试模式",
        ),
        (
            "Capture verbose RPC traces in memory and copy environment diagnostics.",
            "记录详细协议通信日志，或复制当前运行环境诊断摘要。",
        ),
        "debug logs trace bug report 调试 日志 诊断",
    ),
    // Updates
    SearchEntry::new(
        "updates-channel",
        SectionId::Updates,
        ("Updates", "应用更新"),
        ("Check for updates & release channel", "检查更新与发布通道"),
        (
            "Switch between Stable and Beta channels and configure background downloads.",
            "在稳定版与测试版通道间切换，并管理自动下载与扩展更新。",
        ),
        "version upgrade beta stable mirror 更新 升级 版本 通道",
    ),
    // About
    SearchEntry::new(
        "about-info",
        SectionId::About,
        ("About", "关于 Kettu"),
        (
            "Version, AGPL-3.0 license & contact",
            "版本、AGPL-3.0 许可与联系方式",
        ),
        (
            "Copy build details or contact hello@kettu.sh.",
            "查看原生 GPUI 构建详情、开源协议并复制联系邮箱。",
        ),
        "version license github email agpl 关于 版本 许可证 邮箱",
    ),
];

#[derive(Copy, Clone)]
pub(crate) struct SearchHit {
    pub row_id: &'static str,
    pub section: SectionId,
    pub en_group: &'static str,
    pub zh_group: &'static str,
    pub en_title: &'static str,
    pub zh_title: &'static str,
    pub en_desc: &'static str,
    pub zh_desc: &'static str,
}

pub(crate) struct SearchResults {
    pub total: usize,
    pub per_section: [usize; 23],
    pub hits: Vec<SearchHit>,
}

pub(crate) fn search_catalog(raw_query: &str, live: bool) -> SearchResults {
    let trimmed = raw_query.trim();
    let mut per_section = [0usize; 23];
    if trimmed.is_empty() {
        return SearchResults {
            total: 0,
            per_section,
            hits: Vec::new(),
        };
    }

    let terms: Vec<String> = trimmed
        .split_whitespace()
        .map(|part| part.to_lowercase())
        .collect();

    let mut hits = Vec::new();
    for entry in CATALOG {
        if !live
            && matches!(
                entry.row_id,
                "remote-prevent-sleep" | "remote-discoverable" | "remote-direct"
            )
        {
            continue;
        }
        if live && matches!(entry.row_id, "shortcut-global-toggle") {
            continue;
        }
        let matched = terms.iter().all(|term| {
            contains_ci(entry.en_title, term)
                || contains_ci(entry.zh_title, term)
                || contains_ci(entry.en_desc, term)
                || contains_ci(entry.zh_desc, term)
                || contains_ci(entry.en_group, term)
                || contains_ci(entry.zh_group, term)
                || contains_ci(entry.keywords, term)
                || contains_ci(entry.section.search_en(), term)
                || contains_ci(entry.section.search_zh(), term)
        });
        if matched {
            per_section[entry.section.index()] += 1;
            hits.push(SearchHit {
                row_id: entry.row_id,
                section: entry.section,
                en_group: entry.en_group,
                zh_group: entry.zh_group,
                en_title: entry.en_title,
                zh_title: entry.zh_title,
                en_desc: entry.en_desc,
                zh_desc: entry.zh_desc,
            });
        }
    }

    for def in &SHORTCUT_DEFS {
        if live && !super::live_shortcut(def.row_id) {
            continue;
        }
        let (en_group, zh_group) = match def.group {
            ShortcutGroup::General => ("General", "通用"),
            ShortcutGroup::Sessions => ("Sessions", "会话"),
            ShortcutGroup::Composer => ("Composer", "输入框"),
            ShortcutGroup::Terminal => ("Terminal", "终端"),
        };
        let matched = terms.iter().all(|term| {
            contains_ci(def.en_title, term)
                || contains_ci(def.zh_title, term)
                || contains_ci(def.en_desc, term)
                || contains_ci(def.zh_desc, term)
                || contains_ci(def.row_id, term)
                || contains_ci(def.default_combo, term)
                || contains_ci(en_group, term)
                || contains_ci(zh_group, term)
                || contains_ci(SectionId::Shortcuts.search_en(), term)
                || contains_ci(SectionId::Shortcuts.search_zh(), term)
        });
        if matched {
            per_section[SectionId::Shortcuts.index()] += 1;
            hits.push(SearchHit {
                row_id: def.row_id,
                section: SectionId::Shortcuts,
                en_group,
                zh_group,
                en_title: def.en_title,
                zh_title: def.zh_title,
                en_desc: def.en_desc,
                zh_desc: def.zh_desc,
            });
        }
    }

    SearchResults {
        total: hits.len(),
        per_section,
        hits,
    }
}

fn contains_ci(haystack: &str, needle_lower: &str) -> bool {
    if haystack.is_ascii() && needle_lower.is_ascii() {
        let bytes = haystack.as_bytes();
        let target = needle_lower.as_bytes();
        if target.is_empty() {
            return true;
        }
        if target.len() > bytes.len() {
            return false;
        }
        bytes
            .windows(target.len())
            .any(|win| win.eq_ignore_ascii_case(target))
    } else {
        haystack.to_lowercase().contains(needle_lower)
    }
}

#[cfg(test)]
mod tests {
    use super::{SectionId, search_catalog};

    #[test]
    fn mobile_pairing_and_relay_searches_point_to_live_controls() {
        for (query, row) in [
            ("扫码", "remote-access"),
            ("short code", "remote-access"),
            ("中继测速", "remote-discoverable"),
            ("Prevent idle sleep", "remote-prevent-sleep"),
            ("直连端口", "remote-direct"),
        ] {
            assert!(
                search_catalog(query, true)
                    .hits
                    .iter()
                    .any(|hit| hit.section == SectionId::Remote && hit.row_id == row),
                "missing {query}"
            );
        }
        for query in ["中继测速", "Prevent idle sleep", "直连端口"] {
            assert!(
                !search_catalog(query, false)
                    .hits
                    .iter()
                    .any(|hit| hit.section == SectionId::Remote)
            );
        }
    }
}
