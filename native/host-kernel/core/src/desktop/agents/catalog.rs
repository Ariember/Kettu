//! Vetted built-in harness catalog metadata derived from `src/shared/agents.ts`,
//! `src/agent-host/catalog.ts`, `src/agent-host/agents/*.ts`, `src/shared/auto-compact.ts`,
//! and `src/shared/agent-providers.ts`.

use std::cmp::Ordering;

pub(crate) const MAX_PINNED_MODELS: usize = 8;
pub(crate) const AGENT_NAME_CHARS: usize = 40;
pub(crate) const START_MODE_CHARS: usize = 64;

pub(crate) const AGENT_COLORS: &[&str] = &["teal", "violet", "amber", "rose", "green", "slate"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LaunchKind {
    Binary {
        command: &'static str,
    },
    Package {
        package: &'static str,
        command: Option<&'static str>,
        sdk: bool,
    },
    Uvx {
        package: &'static str,
    },
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct HarnessSpec {
    pub(crate) id: &'static str,
    pub(crate) name: &'static str,
    pub(crate) launch: LaunchKind,
    pub(crate) cli_command: Option<&'static str>,
    pub(crate) cli_env_var: Option<&'static str>,
    pub(crate) requires_native_win_bin: bool,
    pub(crate) multi_agent: bool,
    pub(crate) shares_sign_in: bool,
    pub(crate) takes_key: bool,
    pub(crate) takes_start_mode: bool,
    pub(crate) takes_optional_permission_modes: bool,
    pub(crate) takes_auto_compact: bool,
    pub(crate) supports_model_providers: bool,
    pub(crate) limits_reason: Option<&'static str>,
    pub(crate) win_x64_only: bool,
}

impl HarnessSpec {
    pub(crate) fn program_command(&self) -> Option<&'static str> {
        if let Some(cmd) = self.cli_command {
            return Some(cmd);
        }
        match self.launch {
            LaunchKind::Binary { command } => Some(command),
            LaunchKind::Package {
                command: Some(cmd), ..
            } => Some(cmd),
            LaunchKind::Package { package, .. } => Some(package),
            LaunchKind::Uvx { package } => Some(package),
        }
    }

    pub(crate) fn program_on_path(&self) -> bool {
        if self.cli_command.is_some() {
            return true;
        }
        match self.launch {
            LaunchKind::Binary { .. } => true,
            LaunchKind::Package { command, .. } => command.is_some(),
            LaunchKind::Uvx { .. } => false,
        }
    }

    pub(crate) fn package_name(&self) -> Option<&'static str> {
        match self.launch {
            LaunchKind::Package { package, .. } => Some(package),
            _ => None,
        }
    }

    pub(crate) fn is_sdk(&self) -> bool {
        matches!(self.launch, LaunchKind::Package { sdk: true, .. })
    }

    pub(crate) fn supported_on_platform(&self, is_windows: bool, arch: &str) -> bool {
        if !self.win_x64_only {
            return true;
        }
        match self.id {
            // DevEco Code: darwin arm64/x64, win32 x64.
            "deveco" => {
                if is_windows {
                    arch == "x86_64" || arch == "x64"
                } else {
                    cfg!(target_os = "macos")
                        && matches!(arch, "aarch64" | "arm64" | "x86_64" | "x64")
                }
            }
            // Doubao CLI: darwin arm64, linux arm64/x64, win32 x64.
            "doubao" => {
                if is_windows {
                    arch == "x86_64" || arch == "x64"
                } else if cfg!(target_os = "macos") {
                    matches!(arch, "aarch64" | "arm64")
                } else {
                    matches!(arch, "aarch64" | "arm64" | "x86_64" | "x64")
                }
            }
            _ => true,
        }
    }
}

/// Canonical `HARNESS_IDS` order from `src/shared/agents.ts` used by `sortAgentIds`.
pub(crate) const HARNESS_ORDER: &[&str] = &[
    "claude-code",
    "codex",
    "opencode",
    "pi",
    "auggie",
    "codebuddy",
    "deepagents",
    "dimcode",
    "dirac",
    "glm",
    "nova",
    "qoder",
    "qoder-cn",
    "sigit",
    "agoragentic",
    "autohand",
    "antigravity",
    "gemini",
    "copilot",
    "qwen",
    "grok",
    "cline",
    "droid",
    "bob",
    "minimax",
    "cursor",
    "kimi",
    "amp",
    "goose",
    "kilo",
    "omp",
    "hermes",
    "muse",
    "codewhale",
    "deepseek",
    "harn",
    "kimchi",
    "devin",
    "cortex-code",
    "corust-agent",
    "crow-cli",
    "junie",
    "mistral-vibe",
    "poolside",
    "stakpak",
    "vtcode",
    "fast-agent",
    "minion",
    "zcode",
    "kiro",
    "trae",
    "deveco",
    "doubao",
    "gitlab-duo",
    "plugin",
    "external",
    "fake-agent",
];

pub(crate) const RETIRED_HARNESSES: &[&str] = &["agoragentic", "harn"];

pub(crate) const MULTI_AGENT_HARNESSES: &[&str] = &[
    "claude-code",
    "codex",
    "deepseek",
    "codebuddy",
    "antigravity",
    "zcode",
    "kiro",
    "trae",
];

/// Active built-in harnesses matching `buildCatalog(null)` in `src/agent-host/catalog.ts`.
pub(crate) const CATALOG: &[HarnessSpec] = &[
    HarnessSpec {
        id: "claude-code",
        name: "Claude Code",
        launch: LaunchKind::Package {
            package: "@anthropic-ai/claude-agent-sdk",
            command: None,
            sdk: true,
        },
        cli_command: Some("claude"),
        cli_env_var: Some("CLAUDE_CODE_EXECUTABLE"),
        requires_native_win_bin: true,
        multi_agent: true,
        shares_sign_in: false,
        takes_key: false,
        takes_start_mode: true,
        takes_optional_permission_modes: false,
        takes_auto_compact: true,
        supports_model_providers: true,
        limits_reason: None,
        win_x64_only: false,
    },
    HarnessSpec {
        id: "codex",
        name: "Codex",
        launch: LaunchKind::Binary { command: "codex" },
        cli_command: Some("codex"),
        cli_env_var: Some("CODEX_PATH"),
        requires_native_win_bin: true,
        multi_agent: true,
        shares_sign_in: false,
        takes_key: false,
        takes_start_mode: true,
        takes_optional_permission_modes: false,
        takes_auto_compact: true,
        supports_model_providers: true,
        limits_reason: None,
        win_x64_only: false,
    },
    HarnessSpec {
        id: "opencode",
        name: "OpenCode",
        launch: LaunchKind::Binary {
            command: "opencode",
        },
        cli_command: Some("opencode"),
        cli_env_var: None,
        requires_native_win_bin: false,
        multi_agent: false,
        shares_sign_in: false,
        takes_key: false,
        takes_start_mode: false,
        takes_optional_permission_modes: false,
        takes_auto_compact: true,
        supports_model_providers: true,
        limits_reason: None,
        win_x64_only: false,
    },
    HarnessSpec {
        id: "pi",
        name: "Pi",
        launch: LaunchKind::Binary { command: "pi" },
        cli_command: Some("pi"),
        cli_env_var: None,
        requires_native_win_bin: false,
        multi_agent: false,
        shares_sign_in: false,
        takes_key: false,
        takes_start_mode: true,
        takes_optional_permission_modes: true,
        takes_auto_compact: true,
        supports_model_providers: true,
        limits_reason: Some("model-provider-managed"),
        win_x64_only: false,
    },
    HarnessSpec {
        id: "deepseek",
        name: "DeepSeek Harness",
        launch: LaunchKind::Package {
            package: "@deepseek-ai/dsh",
            command: Some("dsh"),
            sdk: false,
        },
        cli_command: None,
        cli_env_var: None,
        requires_native_win_bin: false,
        multi_agent: true,
        shares_sign_in: false,
        takes_key: true,
        takes_start_mode: true,
        takes_optional_permission_modes: false,
        takes_auto_compact: true,
        supports_model_providers: true,
        limits_reason: None,
        win_x64_only: false,
    },
    HarnessSpec {
        id: "auggie",
        name: "Auggie CLI",
        launch: LaunchKind::Package {
            package: "@augmentcode/auggie",
            command: Some("auggie"),
            sdk: false,
        },
        cli_command: None,
        cli_env_var: None,
        requires_native_win_bin: false,
        multi_agent: false,
        shares_sign_in: false,
        takes_key: false,
        takes_start_mode: false,
        takes_optional_permission_modes: false,
        takes_auto_compact: false,
        supports_model_providers: false,
        limits_reason: None,
        win_x64_only: false,
    },
    HarnessSpec {
        id: "codebuddy",
        name: "Codebuddy Code",
        launch: LaunchKind::Package {
            package: "@tencent-ai/codebuddy-code",
            command: Some("codebuddy"),
            sdk: false,
        },
        cli_command: None,
        cli_env_var: None,
        requires_native_win_bin: false,
        multi_agent: true,
        shares_sign_in: false,
        takes_key: true,
        takes_start_mode: false,
        takes_optional_permission_modes: false,
        takes_auto_compact: true,
        supports_model_providers: true,
        limits_reason: None,
        win_x64_only: false,
    },
    HarnessSpec {
        id: "deepagents",
        name: "DeepAgents",
        launch: LaunchKind::Package {
            package: "deepagents-acp",
            command: None,
            sdk: false,
        },
        cli_command: None,
        cli_env_var: None,
        requires_native_win_bin: false,
        multi_agent: false,
        shares_sign_in: false,
        takes_key: false,
        takes_start_mode: false,
        takes_optional_permission_modes: false,
        takes_auto_compact: false,
        supports_model_providers: true,
        limits_reason: Some("model-provider-managed"),
        win_x64_only: false,
    },
    HarnessSpec {
        id: "dimcode",
        name: "DimCode",
        launch: LaunchKind::Package {
            package: "dimcode",
            command: Some("dimcode"),
            sdk: false,
        },
        cli_command: None,
        cli_env_var: None,
        requires_native_win_bin: false,
        multi_agent: false,
        shares_sign_in: false,
        takes_key: false,
        takes_start_mode: false,
        takes_optional_permission_modes: false,
        takes_auto_compact: false,
        supports_model_providers: true,
        limits_reason: Some("not-yet-supported"),
        win_x64_only: false,
    },
    HarnessSpec {
        id: "dirac",
        name: "Dirac",
        launch: LaunchKind::Package {
            package: "dirac-cli",
            command: Some("dirac"),
            sdk: false,
        },
        cli_command: None,
        cli_env_var: None,
        requires_native_win_bin: false,
        multi_agent: false,
        shares_sign_in: false,
        takes_key: false,
        takes_start_mode: false,
        takes_optional_permission_modes: false,
        takes_auto_compact: false,
        supports_model_providers: true,
        limits_reason: Some("model-provider-managed"),
        win_x64_only: false,
    },
    HarnessSpec {
        id: "glm",
        name: "GLM Agent",
        launch: LaunchKind::Package {
            package: "glm-acp-agent",
            command: None,
            sdk: false,
        },
        cli_command: None,
        cli_env_var: None,
        requires_native_win_bin: false,
        multi_agent: false,
        shares_sign_in: false,
        takes_key: true,
        takes_start_mode: false,
        takes_optional_permission_modes: false,
        takes_auto_compact: false,
        supports_model_providers: true,
        limits_reason: Some("not-yet-supported"),
        win_x64_only: false,
    },
    HarnessSpec {
        id: "nova",
        name: "Nova",
        launch: LaunchKind::Package {
            package: "@compass-ai/nova",
            command: Some("nova"),
            sdk: false,
        },
        cli_command: None,
        cli_env_var: None,
        requires_native_win_bin: false,
        multi_agent: false,
        shares_sign_in: false,
        takes_key: false,
        takes_start_mode: false,
        takes_optional_permission_modes: false,
        takes_auto_compact: false,
        supports_model_providers: false,
        limits_reason: Some("not-yet-supported"),
        win_x64_only: false,
    },
    HarnessSpec {
        id: "qoder",
        name: "Qoder CLI",
        launch: LaunchKind::Package {
            package: "@qoder-ai/qodercli",
            command: Some("qodercli"),
            sdk: false,
        },
        cli_command: None,
        cli_env_var: None,
        requires_native_win_bin: false,
        multi_agent: false,
        shares_sign_in: false,
        takes_key: false,
        takes_start_mode: false,
        takes_optional_permission_modes: false,
        takes_auto_compact: false,
        supports_model_providers: true,
        limits_reason: None,
        win_x64_only: false,
    },
    HarnessSpec {
        id: "qoder-cn",
        name: "Qoder CN",
        launch: LaunchKind::Package {
            package: "@qodercn-ai/qoderclicn",
            command: Some("qoderclicn"),
            sdk: false,
        },
        cli_command: None,
        cli_env_var: None,
        requires_native_win_bin: false,
        multi_agent: false,
        shares_sign_in: false,
        takes_key: false,
        takes_start_mode: false,
        takes_optional_permission_modes: false,
        takes_auto_compact: false,
        supports_model_providers: true,
        limits_reason: None,
        win_x64_only: false,
    },
    HarnessSpec {
        id: "sigit",
        name: "siGit Code",
        launch: LaunchKind::Package {
            package: "@smbcloud/sigit",
            command: None,
            sdk: false,
        },
        cli_command: None,
        cli_env_var: None,
        requires_native_win_bin: false,
        multi_agent: false,
        shares_sign_in: false,
        takes_key: false,
        takes_start_mode: false,
        takes_optional_permission_modes: false,
        takes_auto_compact: false,
        supports_model_providers: true,
        limits_reason: Some("model-provider-managed"),
        win_x64_only: false,
    },
    HarnessSpec {
        id: "autohand",
        name: "Autohand Code",
        launch: LaunchKind::Binary {
            command: "autohand",
        },
        cli_command: None,
        cli_env_var: None,
        requires_native_win_bin: false,
        multi_agent: false,
        shares_sign_in: false,
        takes_key: false,
        takes_start_mode: false,
        takes_optional_permission_modes: false,
        takes_auto_compact: false,
        supports_model_providers: false,
        limits_reason: Some("not-yet-supported"),
        win_x64_only: false,
    },
    HarnessSpec {
        id: "antigravity",
        name: "Google Antigravity",
        launch: LaunchKind::Binary { command: "agy" },
        cli_command: Some("agy"),
        cli_env_var: None,
        requires_native_win_bin: true,
        multi_agent: true,
        shares_sign_in: true,
        takes_key: false,
        takes_start_mode: true,
        takes_optional_permission_modes: false,
        takes_auto_compact: false,
        supports_model_providers: true,
        limits_reason: None,
        win_x64_only: false,
    },
    HarnessSpec {
        id: "gemini",
        name: "Gemini CLI",
        launch: LaunchKind::Package {
            package: "@google/gemini-cli",
            command: Some("gemini"),
            sdk: false,
        },
        cli_command: None,
        cli_env_var: None,
        requires_native_win_bin: false,
        multi_agent: false,
        shares_sign_in: false,
        takes_key: false,
        takes_start_mode: false,
        takes_optional_permission_modes: false,
        takes_auto_compact: true,
        supports_model_providers: true,
        limits_reason: Some("vendor-disallows"),
        win_x64_only: false,
    },
    HarnessSpec {
        id: "copilot",
        name: "GitHub Copilot",
        launch: LaunchKind::Package {
            package: "@github/copilot",
            command: Some("copilot"),
            sdk: false,
        },
        cli_command: None,
        cli_env_var: None,
        requires_native_win_bin: false,
        multi_agent: false,
        shares_sign_in: false,
        takes_key: false,
        takes_start_mode: false,
        takes_optional_permission_modes: false,
        takes_auto_compact: false,
        supports_model_providers: true,
        limits_reason: None,
        win_x64_only: false,
    },
    HarnessSpec {
        id: "qwen",
        name: "Qwen Code",
        launch: LaunchKind::Package {
            package: "@qwen-code/qwen-code",
            command: Some("qwen"),
            sdk: false,
        },
        cli_command: None,
        cli_env_var: None,
        requires_native_win_bin: false,
        multi_agent: false,
        shares_sign_in: false,
        takes_key: false,
        takes_start_mode: false,
        takes_optional_permission_modes: false,
        takes_auto_compact: true,
        supports_model_providers: true,
        limits_reason: Some("harness-does-not-offer"),
        win_x64_only: false,
    },
    HarnessSpec {
        id: "grok",
        name: "Grok",
        launch: LaunchKind::Package {
            package: "@xai-official/grok",
            command: Some("grok"),
            sdk: false,
        },
        cli_command: None,
        cli_env_var: None,
        requires_native_win_bin: false,
        multi_agent: false,
        shares_sign_in: false,
        takes_key: false,
        takes_start_mode: true,
        takes_optional_permission_modes: false,
        takes_auto_compact: true,
        supports_model_providers: true,
        limits_reason: None,
        win_x64_only: false,
    },
    HarnessSpec {
        id: "cline",
        name: "Cline",
        launch: LaunchKind::Package {
            package: "cline",
            command: Some("cline"),
            sdk: false,
        },
        cli_command: None,
        cli_env_var: None,
        requires_native_win_bin: false,
        multi_agent: false,
        shares_sign_in: false,
        takes_key: false,
        takes_start_mode: false,
        takes_optional_permission_modes: false,
        takes_auto_compact: false,
        supports_model_providers: true,
        limits_reason: None,
        win_x64_only: false,
    },
    HarnessSpec {
        id: "droid",
        name: "Factory Droid",
        launch: LaunchKind::Package {
            package: "droid",
            command: Some("droid"),
            sdk: false,
        },
        cli_command: None,
        cli_env_var: None,
        requires_native_win_bin: false,
        multi_agent: false,
        shares_sign_in: false,
        takes_key: false,
        takes_start_mode: false,
        takes_optional_permission_modes: false,
        takes_auto_compact: true,
        supports_model_providers: true,
        limits_reason: None,
        win_x64_only: false,
    },
    HarnessSpec {
        id: "bob",
        name: "Bob",
        launch: LaunchKind::Package {
            package: "@ibm/bob",
            command: Some("bob"),
            sdk: false,
        },
        cli_command: None,
        cli_env_var: None,
        requires_native_win_bin: false,
        multi_agent: false,
        shares_sign_in: false,
        takes_key: false,
        takes_start_mode: false,
        takes_optional_permission_modes: false,
        takes_auto_compact: false,
        supports_model_providers: false,
        limits_reason: Some("not-yet-supported"),
        win_x64_only: false,
    },
    HarnessSpec {
        id: "minimax",
        name: "MiniMax Code",
        launch: LaunchKind::Package {
            package: "@minimax-ai/code-acp",
            command: Some("mcode"),
            sdk: false,
        },
        cli_command: None,
        cli_env_var: None,
        requires_native_win_bin: false,
        multi_agent: false,
        shares_sign_in: false,
        takes_key: false,
        takes_start_mode: false,
        takes_optional_permission_modes: false,
        takes_auto_compact: false,
        supports_model_providers: true,
        limits_reason: None,
        win_x64_only: false,
    },
    HarnessSpec {
        id: "cursor",
        name: "Cursor",
        launch: LaunchKind::Binary {
            command: "cursor-agent",
        },
        cli_command: None,
        cli_env_var: None,
        requires_native_win_bin: false,
        multi_agent: false,
        shares_sign_in: false,
        takes_key: false,
        takes_start_mode: false,
        takes_optional_permission_modes: false,
        takes_auto_compact: false,
        supports_model_providers: false,
        limits_reason: None,
        win_x64_only: false,
    },
    HarnessSpec {
        id: "kimi",
        name: "Kimi Code",
        launch: LaunchKind::Package {
            package: "@moonshot-ai/kimi-code",
            command: Some("kimi"),
            sdk: false,
        },
        cli_command: None,
        cli_env_var: None,
        requires_native_win_bin: false,
        multi_agent: false,
        shares_sign_in: false,
        takes_key: false,
        takes_start_mode: false,
        takes_optional_permission_modes: false,
        takes_auto_compact: true,
        supports_model_providers: true,
        limits_reason: None,
        win_x64_only: false,
    },
    HarnessSpec {
        id: "amp",
        name: "Amp",
        launch: LaunchKind::Binary { command: "amp-acp" },
        cli_command: None,
        cli_env_var: None,
        requires_native_win_bin: false,
        multi_agent: false,
        shares_sign_in: false,
        takes_key: false,
        takes_start_mode: false,
        takes_optional_permission_modes: false,
        takes_auto_compact: false,
        supports_model_providers: false,
        limits_reason: Some("not-yet-supported"),
        win_x64_only: false,
    },
    HarnessSpec {
        id: "goose",
        name: "goose",
        launch: LaunchKind::Binary { command: "goose" },
        cli_command: None,
        cli_env_var: None,
        requires_native_win_bin: false,
        multi_agent: false,
        shares_sign_in: false,
        takes_key: false,
        takes_start_mode: false,
        takes_optional_permission_modes: false,
        takes_auto_compact: true,
        supports_model_providers: true,
        limits_reason: Some("model-provider-managed"),
        win_x64_only: false,
    },
    HarnessSpec {
        id: "kilo",
        name: "Kilo Code",
        launch: LaunchKind::Binary { command: "kilo" },
        cli_command: None,
        cli_env_var: None,
        requires_native_win_bin: false,
        multi_agent: false,
        shares_sign_in: false,
        takes_key: false,
        takes_start_mode: false,
        takes_optional_permission_modes: false,
        takes_auto_compact: true,
        supports_model_providers: true,
        limits_reason: None,
        win_x64_only: false,
    },
    HarnessSpec {
        id: "omp",
        name: "OMP",
        launch: LaunchKind::Binary { command: "omp" },
        cli_command: None,
        cli_env_var: None,
        requires_native_win_bin: false,
        multi_agent: false,
        shares_sign_in: false,
        takes_key: false,
        takes_start_mode: true,
        takes_optional_permission_modes: false,
        takes_auto_compact: true,
        supports_model_providers: true,
        limits_reason: Some("not-yet-supported"),
        win_x64_only: false,
    },
    HarnessSpec {
        id: "hermes",
        name: "Hermes Agent",
        launch: LaunchKind::Binary { command: "hermes" },
        cli_command: None,
        cli_env_var: None,
        requires_native_win_bin: false,
        multi_agent: false,
        shares_sign_in: false,
        takes_key: false,
        takes_start_mode: false,
        takes_optional_permission_modes: false,
        takes_auto_compact: true,
        supports_model_providers: true,
        limits_reason: Some("not-yet-supported"),
        win_x64_only: false,
    },
    HarnessSpec {
        id: "muse",
        name: "Muse Code",
        launch: LaunchKind::Binary { command: "muse" },
        cli_command: None,
        cli_env_var: None,
        requires_native_win_bin: false,
        multi_agent: false,
        shares_sign_in: false,
        takes_key: false,
        takes_start_mode: false,
        takes_optional_permission_modes: false,
        takes_auto_compact: false,
        supports_model_providers: true,
        limits_reason: Some("harness-does-not-offer"),
        win_x64_only: false,
    },
    HarnessSpec {
        id: "codewhale",
        name: "CodeWhale",
        launch: LaunchKind::Binary {
            command: "codewhale",
        },
        cli_command: None,
        cli_env_var: None,
        requires_native_win_bin: false,
        multi_agent: false,
        shares_sign_in: false,
        takes_key: false,
        takes_start_mode: false,
        takes_optional_permission_modes: false,
        takes_auto_compact: true,
        supports_model_providers: true,
        limits_reason: Some("model-provider-managed"),
        win_x64_only: false,
    },
    HarnessSpec {
        id: "kimchi",
        name: "Kimchi",
        launch: LaunchKind::Binary { command: "kimchi" },
        cli_command: None,
        cli_env_var: None,
        requires_native_win_bin: false,
        multi_agent: false,
        shares_sign_in: false,
        takes_key: false,
        takes_start_mode: false,
        takes_optional_permission_modes: false,
        takes_auto_compact: false,
        supports_model_providers: true,
        limits_reason: Some("not-yet-supported"),
        win_x64_only: false,
    },
    HarnessSpec {
        id: "devin",
        name: "Devin",
        launch: LaunchKind::Binary { command: "devin" },
        cli_command: None,
        cli_env_var: None,
        requires_native_win_bin: false,
        multi_agent: false,
        shares_sign_in: false,
        takes_key: false,
        takes_start_mode: false,
        takes_optional_permission_modes: false,
        takes_auto_compact: true,
        supports_model_providers: false,
        limits_reason: None,
        win_x64_only: false,
    },
    HarnessSpec {
        id: "cortex-code",
        name: "Cortex Code",
        launch: LaunchKind::Binary { command: "cortex" },
        cli_command: None,
        cli_env_var: None,
        requires_native_win_bin: false,
        multi_agent: false,
        shares_sign_in: false,
        takes_key: false,
        takes_start_mode: false,
        takes_optional_permission_modes: false,
        takes_auto_compact: false,
        supports_model_providers: false,
        limits_reason: Some("administrator-managed"),
        win_x64_only: false,
    },
    HarnessSpec {
        id: "corust-agent",
        name: "Corust Agent",
        launch: LaunchKind::Binary {
            command: "corust-agent-acp",
        },
        cli_command: None,
        cli_env_var: None,
        requires_native_win_bin: false,
        multi_agent: false,
        shares_sign_in: false,
        takes_key: false,
        takes_start_mode: false,
        takes_optional_permission_modes: false,
        takes_auto_compact: false,
        supports_model_providers: false,
        limits_reason: Some("not-yet-supported"),
        win_x64_only: false,
    },
    HarnessSpec {
        id: "crow-cli",
        name: "crow-cli",
        launch: LaunchKind::Binary {
            command: "crow-cli",
        },
        cli_command: None,
        cli_env_var: None,
        requires_native_win_bin: false,
        multi_agent: false,
        shares_sign_in: false,
        takes_key: false,
        takes_start_mode: false,
        takes_optional_permission_modes: false,
        takes_auto_compact: true,
        supports_model_providers: true,
        limits_reason: Some("model-provider-managed"),
        win_x64_only: false,
    },
    HarnessSpec {
        id: "junie",
        name: "Junie",
        launch: LaunchKind::Binary { command: "junie" },
        cli_command: None,
        cli_env_var: None,
        requires_native_win_bin: false,
        multi_agent: false,
        shares_sign_in: false,
        takes_key: false,
        takes_start_mode: false,
        takes_optional_permission_modes: false,
        takes_auto_compact: false,
        supports_model_providers: true,
        limits_reason: None,
        win_x64_only: false,
    },
    HarnessSpec {
        id: "mistral-vibe",
        name: "Mistral Vibe",
        launch: LaunchKind::Binary {
            command: "vibe-acp",
        },
        cli_command: None,
        cli_env_var: None,
        requires_native_win_bin: false,
        multi_agent: false,
        shares_sign_in: false,
        takes_key: false,
        takes_start_mode: false,
        takes_optional_permission_modes: false,
        takes_auto_compact: true,
        supports_model_providers: true,
        limits_reason: None,
        win_x64_only: false,
    },
    HarnessSpec {
        id: "poolside",
        name: "Poolside",
        launch: LaunchKind::Binary { command: "pool" },
        cli_command: None,
        cli_env_var: None,
        requires_native_win_bin: false,
        multi_agent: false,
        shares_sign_in: false,
        takes_key: false,
        takes_start_mode: false,
        takes_optional_permission_modes: false,
        takes_auto_compact: false,
        supports_model_providers: true,
        limits_reason: Some("harness-does-not-offer"),
        win_x64_only: false,
    },
    HarnessSpec {
        id: "stakpak",
        name: "Stakpak",
        launch: LaunchKind::Binary { command: "stakpak" },
        cli_command: None,
        cli_env_var: None,
        requires_native_win_bin: false,
        multi_agent: false,
        shares_sign_in: false,
        takes_key: false,
        takes_start_mode: false,
        takes_optional_permission_modes: false,
        takes_auto_compact: false,
        supports_model_providers: true,
        limits_reason: Some("not-yet-supported"),
        win_x64_only: false,
    },
    HarnessSpec {
        id: "vtcode",
        name: "VT Code",
        launch: LaunchKind::Binary { command: "vtcode" },
        cli_command: None,
        cli_env_var: None,
        requires_native_win_bin: false,
        multi_agent: false,
        shares_sign_in: false,
        takes_key: false,
        takes_start_mode: false,
        takes_optional_permission_modes: false,
        takes_auto_compact: true,
        supports_model_providers: true,
        limits_reason: None,
        win_x64_only: false,
    },
    HarnessSpec {
        id: "fast-agent",
        name: "fast-agent",
        launch: LaunchKind::Uvx {
            package: "fast-agent-acp",
        },
        cli_command: None,
        cli_env_var: None,
        requires_native_win_bin: false,
        multi_agent: false,
        shares_sign_in: false,
        takes_key: false,
        takes_start_mode: false,
        takes_optional_permission_modes: false,
        takes_auto_compact: false,
        supports_model_providers: true,
        limits_reason: Some("model-provider-managed"),
        win_x64_only: false,
    },
    HarnessSpec {
        id: "minion",
        name: "Minion Code",
        launch: LaunchKind::Uvx {
            package: "minion-code",
        },
        cli_command: None,
        cli_env_var: None,
        requires_native_win_bin: false,
        multi_agent: false,
        shares_sign_in: false,
        takes_key: false,
        takes_start_mode: false,
        takes_optional_permission_modes: false,
        takes_auto_compact: false,
        supports_model_providers: true,
        limits_reason: Some("model-provider-managed"),
        win_x64_only: false,
    },
    HarnessSpec {
        id: "zcode",
        name: "ZCode",
        launch: LaunchKind::Binary { command: "zcode" },
        cli_command: Some("zcode"),
        cli_env_var: Some("ZCODE_EXECUTABLE"),
        requires_native_win_bin: false,
        multi_agent: true,
        shares_sign_in: true,
        takes_key: false,
        takes_start_mode: false,
        takes_optional_permission_modes: false,
        takes_auto_compact: false,
        supports_model_providers: true,
        limits_reason: Some("not-yet-supported"),
        win_x64_only: false,
    },
    HarnessSpec {
        id: "kiro",
        name: "Kiro CLI",
        launch: LaunchKind::Binary {
            command: "kiro-cli",
        },
        cli_command: None,
        cli_env_var: None,
        requires_native_win_bin: false,
        multi_agent: true,
        shares_sign_in: false,
        takes_key: false,
        takes_start_mode: false,
        takes_optional_permission_modes: false,
        takes_auto_compact: false,
        supports_model_providers: false,
        limits_reason: None,
        win_x64_only: false,
    },
    HarnessSpec {
        id: "trae",
        name: "TRAE CLI",
        launch: LaunchKind::Binary { command: "traecli" },
        cli_command: None,
        cli_env_var: None,
        requires_native_win_bin: false,
        multi_agent: true,
        shares_sign_in: false,
        takes_key: false,
        takes_start_mode: false,
        takes_optional_permission_modes: false,
        takes_auto_compact: false,
        supports_model_providers: true,
        limits_reason: None,
        win_x64_only: false,
    },
    HarnessSpec {
        id: "deveco",
        name: "DevEco Code",
        launch: LaunchKind::Binary { command: "deveco" },
        cli_command: None,
        cli_env_var: None,
        requires_native_win_bin: false,
        multi_agent: false,
        shares_sign_in: false,
        takes_key: false,
        takes_start_mode: false,
        takes_optional_permission_modes: false,
        takes_auto_compact: false,
        supports_model_providers: false,
        limits_reason: Some("not-yet-supported"),
        win_x64_only: true,
    },
    HarnessSpec {
        id: "doubao",
        name: "Doubao CLI",
        launch: LaunchKind::Binary { command: "doubao" },
        cli_command: None,
        cli_env_var: None,
        requires_native_win_bin: false,
        multi_agent: false,
        shares_sign_in: false,
        takes_key: false,
        takes_start_mode: false,
        takes_optional_permission_modes: false,
        takes_auto_compact: false,
        supports_model_providers: false,
        limits_reason: Some("not-yet-supported"),
        win_x64_only: true,
    },
    HarnessSpec {
        id: "gitlab-duo",
        name: "GitLab Duo",
        launch: LaunchKind::Binary { command: "duo" },
        cli_command: None,
        cli_env_var: None,
        requires_native_win_bin: false,
        multi_agent: false,
        shares_sign_in: false,
        takes_key: false,
        takes_start_mode: false,
        takes_optional_permission_modes: false,
        takes_auto_compact: false,
        supports_model_providers: false,
        limits_reason: Some("not-yet-supported"),
        win_x64_only: false,
    },
];

pub(crate) fn find_harness(id: &str) -> Option<&'static HarnessSpec> {
    CATALOG.iter().find(|spec| spec.id == id)
}

pub(crate) fn is_harness_id(value: &str) -> bool {
    HARNESS_ORDER.contains(&value)
}

pub(crate) fn is_retired_harness(id: &str) -> bool {
    RETIRED_HARNESSES.contains(&harness_of(id))
}

pub(crate) fn is_default_agent(id: &str) -> bool {
    !id.contains('~')
}

pub(crate) fn harness_of(id: &str) -> &str {
    match id.find('~') {
        Some(idx) => &id[..idx],
        None => id,
    }
}

pub(crate) fn is_plugin_or_external_agent(id: &str) -> bool {
    matches!(harness_of(id), "plugin" | "external")
}

fn is_lower_alnum_dash_slug(slug: &str, max_len: usize) -> bool {
    let bytes = slug.as_bytes();
    if bytes.is_empty() || bytes.len() > max_len {
        return false;
    }
    if !bytes[0].is_ascii_lowercase() && !bytes[0].is_ascii_digit() {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

fn is_hex_lower(s: &str, expected_len: usize) -> bool {
    s.len() == expected_len
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Validates an agent id matching `isAgentId` in `src/shared/agents.ts`.
pub(crate) fn is_agent_id(value: &str) -> bool {
    if is_harness_id(value) {
        return true;
    }
    let Some((prefix, rest)) = value.split_once('~') else {
        return false;
    };
    if prefix == "plugin" {
        // `plugin~p<12 hex>-<slug 1..=24>`
        let Some((pid, name)) = rest.split_once('-') else {
            return false;
        };
        return pid.starts_with('p')
            && is_hex_lower(&pid[1..], 12)
            && is_lower_alnum_dash_slug(name, 24);
    }
    if prefix == "external" {
        // `external~(muse|cue|dots)-<12 hex>`
        let Some((svc, hex)) = rest.split_once('-') else {
            return false;
        };
        return matches!(svc, "muse" | "cue" | "dots") && is_hex_lower(hex, 12);
    }
    MULTI_AGENT_HARNESSES.contains(&prefix) && is_lower_alnum_dash_slug(rest, 40)
}

/// Validates a trackable desktop built-in agent id (excludes fake-agent, retired, plugin, external).
pub(crate) fn is_trackable_builtin_agent(id: &str) -> bool {
    if !is_agent_id(id) {
        return false;
    }
    let h = harness_of(id);
    h != "fake-agent" && !is_retired_harness(h) && find_harness(h).is_some()
}

pub(crate) fn harness_rank(harness: &str) -> usize {
    HARNESS_ORDER
        .iter()
        .position(|&item| item == harness)
        .unwrap_or(HARNESS_ORDER.len())
}

/// Sorts agent ids matching `sortAgentIds` in `src/shared/agents.ts`.
pub(crate) fn sort_agent_ids(ids: &mut Vec<String>, preferred_order: &[String]) {
    ids.sort_by(|a, b| {
        let ra = preferred_order.iter().position(|x| x == a);
        let rb = preferred_order.iter().position(|x| x == b);
        match (ra, rb) {
            (Some(ia), Some(ib)) => ia.cmp(&ib),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => harness_rank(harness_of(a))
                .cmp(&harness_rank(harness_of(b)))
                .then_with(|| (!is_default_agent(a)).cmp(&(!is_default_agent(b))))
                .then_with(|| a.cmp(b)),
        }
    });
}

/// Natural case-insensitive comparison for Settings > Harnesses list sorting.
pub(crate) fn compare_harness_display(
    a_name: &str,
    a_id: &str,
    b_name: &str,
    b_id: &str,
) -> Ordering {
    compare_natural_ci(a_name, b_name)
        .then_with(|| compare_natural_ci(a_id, b_id))
        .then_with(|| a_id.cmp(b_id))
}

fn compare_natural_ci(a: &str, b: &str) -> Ordering {
    let mut ai = a.chars().peekable();
    let mut bi = b.chars().peekable();
    loop {
        match (ai.peek().copied(), bi.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(ac), Some(bc)) if ac.is_ascii_digit() && bc.is_ascii_digit() => {
                let mut an = String::new();
                while let Some(&c) = ai.peek() {
                    if c.is_ascii_digit() {
                        an.push(c);
                        ai.next();
                    } else {
                        break;
                    }
                }
                let mut bn = String::new();
                while let Some(&c) = bi.peek() {
                    if c.is_ascii_digit() {
                        bn.push(c);
                        bi.next();
                    } else {
                        break;
                    }
                }
                let at = an.trim_start_matches('0');
                let bt = bn.trim_start_matches('0');
                let ord = at.len().cmp(&bt.len()).then_with(|| at.cmp(bt));
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            (Some(_), Some(_)) => {
                let ac = ai.next().unwrap().to_ascii_lowercase();
                let bc = bi.next().unwrap().to_ascii_lowercase();
                if ac != bc {
                    return ac.cmp(&bc);
                }
            }
        }
    }
}

pub(crate) fn is_full_access_mode(value: &str, agent_id: &str) -> bool {
    if harness_of(agent_id) == "kimi" {
        if value == "auto" {
            return true;
        }
        if value == "yolo" {
            return false;
        }
    }
    matches!(
        value,
        "bypassPermissions"
            | "fullAccess"
            | "agent-full-access"
            | "danger-full-access"
            | "dangerously-skip-permissions"
            | "yolo"
            | "full-access"
    )
}

pub(crate) fn is_unrestricted_sandbox_mode(value: &str) -> bool {
    value == "danger-full-access-ask"
}

pub(crate) fn mode_look(value: &str, agent_id: &str) -> &'static str {
    if is_full_access_mode(value, agent_id) {
        return "full";
    }
    if value == "yolo" && harness_of(agent_id) == "kimi" {
        return "auto";
    }
    match value {
        "ask" | "default" | "read-only" => "asks",
        "workspace-write" | "acceptEdits" | "accept-edits" => "edits",
        "plan" => "plan",
        "auto" | "agent" => "auto",
        "danger-full-access-ask" | "full-access" => "full",
        _ => "asks",
    }
}

pub(crate) fn is_start_mode(agent_id: &str, value: &str) -> bool {
    let takes = find_harness(harness_of(agent_id))
        .map(|spec| spec.takes_start_mode)
        .unwrap_or(false);
    takes && !value.is_empty() && value.chars().count() <= START_MODE_CHARS
}

pub(crate) fn takes_claude_settings(agent_id: &str) -> bool {
    harness_of(agent_id) == "claude-code"
}

pub(crate) fn takes_codebuddy_settings(agent_id: &str) -> bool {
    harness_of(agent_id) == "codebuddy"
}

pub(crate) fn is_valid_agy_model_id(value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "none" | "null" | "undefined" | "unspecified" | "model_unspecified"
    ) {
        return false;
    }
    if lower.starts_with("model_placeholder_") || lower.starts_with("model_unspecified") {
        return false;
    }
    true
}
