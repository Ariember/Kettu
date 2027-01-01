//! Pure validation, sanitization, YAML frontmatter parsing, catalog metadata,
//! and display-formatting helpers for the local desktop `market` service.
//!
//! Mirrors `native/desktop/preview/live-market*.ts`, `src/shared/marketplace*.ts`,
//! `src/shared/kettu-builtin.ts`, `src/agent-host/marketplace/frontmatter.ts`,
//! and `src/agent-host/marketplace/skill-catalog.ts`.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use regex::Regex;
use sha2::{Digest, Sha256};

use crate::desktop::agents::catalog::{harness_of, is_agent_id};

pub(crate) const MAX_QUERY_CHARS: usize = 100;
pub(crate) const MAX_SERVERS_QUERY_CHARS: usize = 120;
pub(crate) const MAX_ID_CHARS: usize = 160;
pub(crate) const MAX_SKILL_ID_CHARS: usize = 512;
pub(crate) const MAX_TITLE_CHARS: usize = 160;
pub(crate) const MAX_SKILL_TITLE_CHARS: usize = 240;
pub(crate) const MAX_DESC_CHARS: usize = 400;
pub(crate) const MAX_SKILL_DESC_CHARS: usize = 1_024;
pub(crate) const MAX_SKILL_MD_BYTES: usize = 256 * 1024;
pub(crate) const MAX_ABOUT_CHARS: usize = 20_000;
pub(crate) const MAX_DISPLAY_CHARS: usize = 240;
pub(crate) const MAX_LICENSE_CHARS: usize = 512;
pub(crate) const MAX_VERSION_CHARS: usize = 256;
pub(crate) const MAX_TOOL_CHARS: usize = 200;
pub(crate) const MAX_TOOLS: usize = 64;
pub(crate) const MAX_TOOL_NAME_CHARS: usize = 256;
pub(crate) const MAX_NOTICE_ID_CHARS: usize = 128;
pub(crate) const MAX_MCP_PASTE_CHARS: usize = 131_072;
pub(crate) const MAX_PATH_CHARS: usize = 4_096;
pub(crate) const MAX_URL_CHARS: usize = 2_048;
pub(crate) const MAX_FILE_PATH_CHARS: usize = 512;
pub(crate) const MAX_FILES: usize = 1_000;
pub(crate) const MAX_BATCH_FOLDERS: usize = 256;
pub(crate) const MAX_BATCH_IDS: usize = 1_000;
pub(crate) const MAX_AGENTS: usize = 256;
pub(crate) const DETAIL_INLINE_MD_BYTES: usize = 64 * 1024;
pub(crate) const DETAIL_CHUNK_MD_BYTES: usize = 64 * 1024;
pub(crate) const DETAIL_INLINE_FILES: usize = 200;
pub(crate) const DETAIL_CHUNK_FILES_MAX: usize = 250;

pub(crate) const DYNAMIC_ISLAND_PLUGIN_ID: &str = "sh.kettu.dynamic-island";

/// Built-in Kettu MCP capability groups from `src/shared/kettu-builtin.ts`.
pub(crate) const KETTU_BUILTIN_GROUPS: &[&str] = &[
    "artifacts",
    "genui",
    "sessions",
    "browser",
    "devices",
    "terminal",
    "workflows",
    "memory",
    "plan",
    "bots",
    "routines",
    "mcp",
    "settings",
    "marketplace",
    "computer",
    "ssh",
];

/// Mapping from built-in `kettu-*` skill name to its built-in MCP capability group.
pub(crate) const BUILTIN_SKILL_GROUPS: &[(&str, &str)] = &[
    ("kettu-artifacts", "artifacts"),
    ("kettu-genui", "genui"),
    ("kettu-sessions", "sessions"),
    ("kettu-workflows", "workflows"),
    ("kettu-browser", "browser"),
    ("kettu-devices", "devices"),
    ("kettu-terminals", "terminal"),
    ("kettu-computer-use", "computer"),
    ("kettu-marketplace", "marketplace"),
    ("kettu-settings", "settings"),
    ("kettu-routines", "routines"),
    ("kettu-mcp", "mcp"),
    ("kettu-bots", "bots"),
    ("kettu-ssh", "ssh"),
];

pub(crate) fn is_kettu_builtin_group(value: &str) -> bool {
    KETTU_BUILTIN_GROUPS.contains(&value)
}

pub(crate) fn builtin_skill_group(skill_name: &str) -> Option<&'static str> {
    BUILTIN_SKILL_GROUPS
        .iter()
        .find_map(|(name, group)| (*name == skill_name).then_some(*group))
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct SkillRepoMeta {
    pub(crate) owner: &'static str,
    pub(crate) repo: &'static str,
    pub(crate) publisher: &'static str,
    pub(crate) trust: &'static str,
    pub(crate) category: &'static str,
}

/// Curated skill repositories from `src/agent-host/marketplace/skill-catalog.ts`.
pub(crate) const SKILL_REPOSITORIES: &[SkillRepoMeta] = &[
    SkillRepoMeta {
        owner: "anthropics",
        repo: "skills",
        publisher: "Anthropic",
        trust: "official",
        category: "documents",
    },
    SkillRepoMeta {
        owner: "obra",
        repo: "superpowers",
        publisher: "Jesse Vincent",
        trust: "community",
        category: "development",
    },
    SkillRepoMeta {
        owner: "mattpocock",
        repo: "skills",
        publisher: "Matt Pocock",
        trust: "community",
        category: "development",
    },
    SkillRepoMeta {
        owner: "addyosmani",
        repo: "agent-skills",
        publisher: "Addy Osmani",
        trust: "community",
        category: "frontend",
    },
    SkillRepoMeta {
        owner: "trailofbits",
        repo: "skills",
        publisher: "Trail of Bits",
        trust: "verified",
        category: "security",
    },
    SkillRepoMeta {
        owner: "openai",
        repo: "skills",
        publisher: "OpenAI",
        trust: "official",
        category: "development",
    },
    SkillRepoMeta {
        owner: "vercel-labs",
        repo: "agent-skills",
        publisher: "Vercel Labs",
        trust: "official",
        category: "frontend",
    },
    SkillRepoMeta {
        owner: "emilkowalski",
        repo: "skills",
        publisher: "Emil Kowalski",
        trust: "community",
        category: "design",
    },
    SkillRepoMeta {
        owner: "cloudflare",
        repo: "skills",
        publisher: "Cloudflare",
        trust: "official",
        category: "cloud",
    },
    SkillRepoMeta {
        owner: "supabase",
        repo: "agent-skills",
        publisher: "Supabase",
        trust: "official",
        category: "backend",
    },
    SkillRepoMeta {
        owner: "prisma",
        repo: "skills",
        publisher: "Prisma",
        trust: "official",
        category: "backend",
    },
    SkillRepoMeta {
        owner: "expo",
        repo: "skills",
        publisher: "Expo",
        trust: "official",
        category: "frontend",
    },
    SkillRepoMeta {
        owner: "google-gemini",
        repo: "gemini-skills",
        publisher: "Google Gemini",
        trust: "official",
        category: "development",
    },
    SkillRepoMeta {
        owner: "firebase",
        repo: "agent-skills",
        publisher: "Firebase",
        trust: "official",
        category: "backend",
    },
    SkillRepoMeta {
        owner: "google-labs-code",
        repo: "stitch-skills",
        publisher: "Google Labs",
        trust: "official",
        category: "design",
    },
    SkillRepoMeta {
        owner: "flutter",
        repo: "agent-plugins",
        publisher: "Flutter",
        trust: "official",
        category: "frontend",
    },
    SkillRepoMeta {
        owner: "angular",
        repo: "skills",
        publisher: "Angular",
        trust: "official",
        category: "frontend",
    },
    SkillRepoMeta {
        owner: "sveltejs",
        repo: "ai-tools",
        publisher: "Svelte",
        trust: "official",
        category: "frontend",
    },
    SkillRepoMeta {
        owner: "dotnet",
        repo: "skills",
        publisher: ".NET",
        trust: "official",
        category: "development",
    },
    SkillRepoMeta {
        owner: "microsoft",
        repo: "playwright-cli",
        publisher: "Microsoft",
        trust: "official",
        category: "automation",
    },
    SkillRepoMeta {
        owner: "browserbase",
        repo: "skills",
        publisher: "Browserbase",
        trust: "official",
        category: "automation",
    },
    SkillRepoMeta {
        owner: "browser-use",
        repo: "browser-use",
        publisher: "Browser Use",
        trust: "official",
        category: "automation",
    },
    SkillRepoMeta {
        owner: "huggingface",
        repo: "skills",
        publisher: "Hugging Face",
        trust: "official",
        category: "research",
    },
    SkillRepoMeta {
        owner: "tavily-ai",
        repo: "skills",
        publisher: "Tavily",
        trust: "official",
        category: "research",
    },
    SkillRepoMeta {
        owner: "langchain-ai",
        repo: "langchain-skills",
        publisher: "LangChain",
        trust: "official",
        category: "development",
    },
    SkillRepoMeta {
        owner: "stripe",
        repo: "ai",
        publisher: "Stripe",
        trust: "official",
        category: "backend",
    },
    SkillRepoMeta {
        owner: "clerk",
        repo: "skills",
        publisher: "Clerk",
        trust: "official",
        category: "backend",
    },
    SkillRepoMeta {
        owner: "resend",
        repo: "resend-skills",
        publisher: "Resend",
        trust: "official",
        category: "backend",
    },
    SkillRepoMeta {
        owner: "sanity-io",
        repo: "agent-toolkit",
        publisher: "Sanity",
        trust: "official",
        category: "backend",
    },
    SkillRepoMeta {
        owner: "apollographql",
        repo: "skills",
        publisher: "Apollo GraphQL",
        trust: "official",
        category: "backend",
    },
    SkillRepoMeta {
        owner: "neondatabase",
        repo: "agent-skills",
        publisher: "Neon",
        trust: "official",
        category: "backend",
    },
    SkillRepoMeta {
        owner: "mongodb",
        repo: "agent-skills",
        publisher: "MongoDB",
        trust: "official",
        category: "backend",
    },
    SkillRepoMeta {
        owner: "redis",
        repo: "agent-skills",
        publisher: "Redis",
        trust: "official",
        category: "backend",
    },
    SkillRepoMeta {
        owner: "ClickHouse",
        repo: "agent-skills",
        publisher: "ClickHouse",
        trust: "official",
        category: "backend",
    },
    SkillRepoMeta {
        owner: "WordPress",
        repo: "agent-skills",
        publisher: "WordPress",
        trust: "official",
        category: "development",
    },
    SkillRepoMeta {
        owner: "getsentry",
        repo: "sentry-for-ai",
        publisher: "Sentry",
        trust: "official",
        category: "development",
    },
    SkillRepoMeta {
        owner: "grafana",
        repo: "skills",
        publisher: "Grafana Labs",
        trust: "official",
        category: "cloud",
    },
    SkillRepoMeta {
        owner: "hashicorp",
        repo: "agent-skills",
        publisher: "HashiCorp",
        trust: "official",
        category: "cloud",
    },
    SkillRepoMeta {
        owner: "pulumi",
        repo: "agent-skills",
        publisher: "Pulumi",
        trust: "official",
        category: "cloud",
    },
    SkillRepoMeta {
        owner: "netlify",
        repo: "context-and-tools",
        publisher: "Netlify",
        trust: "official",
        category: "cloud",
    },
    SkillRepoMeta {
        owner: "cloudflare",
        repo: "security-audit-skill",
        publisher: "Cloudflare",
        trust: "official",
        category: "security",
    },
    SkillRepoMeta {
        owner: "obsidianmd",
        repo: "obsidian-skills",
        publisher: "Obsidian",
        trust: "official",
        category: "documents",
    },
    SkillRepoMeta {
        owner: "larksuite",
        repo: "cli",
        publisher: "Lark",
        trust: "official",
        category: "documents",
    },
    SkillRepoMeta {
        owner: "googleworkspace",
        repo: "cli",
        publisher: "Google Workspace",
        trust: "verified",
        category: "documents",
    },
    SkillRepoMeta {
        owner: "antfu",
        repo: "skills",
        publisher: "Anthony Fu",
        trust: "community",
        category: "frontend",
    },
    SkillRepoMeta {
        owner: "jakubkrehel",
        repo: "skills",
        publisher: "Jakub Krehel",
        trust: "community",
        category: "design",
    },
    SkillRepoMeta {
        owner: "blader",
        repo: "humanizer",
        publisher: "Siqi Chen",
        trust: "community",
        category: "documents",
    },
    SkillRepoMeta {
        owner: "coreyhaines31",
        repo: "marketingskills",
        publisher: "Corey Haines",
        trust: "community",
        category: "documents",
    },
    SkillRepoMeta {
        owner: "heygen-com",
        repo: "hyperframes",
        publisher: "HeyGen",
        trust: "official",
        category: "design",
    },
    SkillRepoMeta {
        owner: "upstash",
        repo: "context7",
        publisher: "Upstash",
        trust: "official",
        category: "development",
    },
    SkillRepoMeta {
        owner: "shadcn-ui",
        repo: "ui",
        publisher: "shadcn",
        trust: "official",
        category: "frontend",
    },
    SkillRepoMeta {
        owner: "aws",
        repo: "agent-toolkit-for-aws",
        publisher: "AWS",
        trust: "official",
        category: "cloud",
    },
    SkillRepoMeta {
        owner: "microsoft",
        repo: "azure-skills",
        publisher: "Microsoft",
        trust: "official",
        category: "cloud",
    },
    SkillRepoMeta {
        owner: "alibaba",
        repo: "open-code-review",
        publisher: "Alibaba",
        trust: "official",
        category: "development",
    },
    SkillRepoMeta {
        owner: "vercel-labs",
        repo: "agent-browser",
        publisher: "Vercel Labs",
        trust: "official",
        category: "automation",
    },
    SkillRepoMeta {
        owner: "Leonxlnx",
        repo: "taste-skill",
        publisher: "Leonxlnx",
        trust: "community",
        category: "design",
    },
    SkillRepoMeta {
        owner: "tt-a1i",
        repo: "archify",
        publisher: "tt-a1i",
        trust: "community",
        category: "design",
    },
    SkillRepoMeta {
        owner: "pbakaus",
        repo: "impeccable",
        publisher: "Paul Bakaus",
        trust: "community",
        category: "design",
    },
    SkillRepoMeta {
        owner: "cathrynlavery",
        repo: "diagram-design",
        publisher: "Cathryn Lavery",
        trust: "community",
        category: "design",
    },
    SkillRepoMeta {
        owner: "mvanhorn",
        repo: "last30days-skill",
        publisher: "Matt Van Horn",
        trust: "community",
        category: "research",
    },
    SkillRepoMeta {
        owner: "DietrichGebert",
        repo: "ponytail",
        publisher: "Dietrich Gebert",
        trust: "community",
        category: "development",
    },
    SkillRepoMeta {
        owner: "JuliusBrussee",
        repo: "caveman",
        publisher: "Julius Brussee",
        trust: "community",
        category: "development",
    },
];

pub(crate) fn find_skill_repo(repository: &str) -> Option<&'static SkillRepoMeta> {
    let (owner, repo) = repository.split_once('/')?;
    SKILL_REPOSITORIES
        .iter()
        .find(|spec| spec.owner == owner && spec.repo == repo)
}

pub(crate) fn is_real_agent(id: &str) -> bool {
    is_agent_id(id) && harness_of(id) != "fake-agent"
}

pub(crate) fn has_forbidden_chars(s: &str) -> bool {
    s.chars().any(char::is_control)
}

pub(crate) fn has_unsafe_paste_chars(s: &str) -> bool {
    for ch in s.chars() {
        let code = ch as u32;
        if (code < 0x20 && code != 0x09 && code != 0x0a && code != 0x0d)
            || (0x7f..=0x9f).contains(&code)
            || code == 0x2028
            || code == 0x2029
            || is_format_char(ch)
        {
            return true;
        }
    }
    false
}

fn is_format_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x00ad
            | 0x061c
            | 0x180e
            | 0x200b..=0x200f
            | 0x202a..=0x202e
            | 0x2060..=0x206f
            | 0xfeff
    )
}

pub(crate) fn is_safe_mcp_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    (1..=MAX_ID_CHARS).contains(&bytes.len())
        && bytes.iter().all(|b| {
            b.is_ascii_alphanumeric() || matches!(*b, b'.' | b'_' | b':' | b'/' | b'@' | b'-')
        })
}

pub(crate) fn is_valid_skill_name(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return false;
    }
    if !bytes[0].is_ascii_lowercase() && !bytes[0].is_ascii_digit() {
        return false;
    }
    if bytes.len() > 1 {
        let last = bytes[bytes.len() - 1];
        if !last.is_ascii_lowercase() && !last.is_ascii_digit() {
            return false;
        }
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

pub(crate) fn is_valid_listing_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 10
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || (b'2'..=b'7').contains(b))
}

pub(crate) fn is_valid_handle(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.is_empty() || bytes.len() > 32 {
        return false;
    }
    if !bytes[0].is_ascii_lowercase() && !bytes[0].is_ascii_digit() {
        return false;
    }
    if bytes.len() > 1 {
        let last = bytes[bytes.len() - 1];
        if !last.is_ascii_lowercase() && !last.is_ascii_digit() {
            return false;
        }
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

pub(crate) fn is_valid_directory_cursor(value: &str) -> bool {
    let bytes = value.as_bytes();
    (1..=256).contains(&bytes.len())
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(*b, b'+' | b'/' | b'=' | b'_' | b'-'))
}

pub(crate) fn is_valid_category_param(value: &str) -> bool {
    let bytes = value.as_bytes();
    (1..=64).contains(&bytes.len())
        && bytes[0].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
}

pub(crate) fn is_marketplace_address(value: &str) -> bool {
    if let Some(rest) = value.strip_prefix('@') {
        let Some((handle, slug)) = rest.split_once('/') else {
            return false;
        };
        return !slug.contains('/') && is_valid_handle(handle) && is_valid_handle(slug);
    }
    if let Some(code) = value.strip_prefix("s/") {
        return (10..=32).contains(&code.len()) && code.bytes().all(|b| b.is_ascii_alphanumeric());
    }
    false
}

pub(crate) fn is_desktop_market_kind(value: &str) -> bool {
    matches!(value, "skill" | "mcp-server" | "workflow")
}

pub(crate) fn is_valid_native_plugin_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    if !(3..=128).contains(&bytes.len()) {
        return false;
    }
    if !(bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit()) {
        return false;
    }
    let last = bytes[bytes.len() - 1];
    if !(last.is_ascii_lowercase() || last.is_ascii_digit()) {
        return false;
    }
    if value.contains("..") {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'.' || *b == b'-')
}

pub(crate) fn is_valid_avatar_pack_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.is_empty() || bytes.len() > 48 {
        return false;
    }
    if !(bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit()) {
        return false;
    }
    if bytes.len() > 1 {
        let last = bytes[bytes.len() - 1];
        if !(last.is_ascii_lowercase() || last.is_ascii_digit()) {
            return false;
        }
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

pub(crate) fn is_safe_mcp_notice_id(value: &str) -> bool {
    if value.is_empty() || value.len() > MAX_NOTICE_ID_CHARS || value.trim() != value {
        return false;
    }
    !value.chars().any(|c| c.is_control() || c.is_whitespace())
}

pub(crate) fn is_hex_prefixed_handle(value: &str, prefix: &str) -> bool {
    let Some(hex) = value.strip_prefix(prefix) else {
        return false;
    };
    hex.len() == 32
        && hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(crate) fn is_valid_skill_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_SKILL_ID_CHARS
        && !has_forbidden_chars(value)
        && !value.contains("..")
        && !value.contains('\\')
        && !value.chars().any(char::is_whitespace)
}

pub(crate) fn strict_tool_name(value: &str) -> Option<&str> {
    if value.is_empty()
        || value.len() > MAX_TOOL_NAME_CHARS
        || value.trim() != value
        || has_forbidden_chars(value)
        || value.contains("://")
    {
        return None;
    }
    Some(value)
}

pub(crate) fn is_valid_github_owner(value: &str) -> bool {
    let bytes = value.as_bytes();
    (1..=39).contains(&bytes.len())
        && bytes[0].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'-')
}

pub(crate) fn is_valid_github_repo(value: &str) -> bool {
    let bytes = value.as_bytes();
    (1..=100).contains(&bytes.len())
        && value != "."
        && value != ".."
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(*b, b'.' | b'_' | b'-'))
}

pub(crate) fn skill_repository_id(text: &str) -> Option<(&str, &str)> {
    let (owner, repo) = text.split_once('/')?;
    if repo.contains('/') || !is_valid_github_owner(owner) || !is_valid_github_repo(repo) {
        return None;
    }
    Some((owner, repo))
}

pub(crate) fn catalog_skill_id(id: &str) -> Option<(&str, &str)> {
    let (repo, name) = id.split_once(':')?;
    if skill_repository_id(repo).is_some() && is_valid_skill_name(name) {
        Some((repo, name))
    } else {
        None
    }
}

/// Exact match for `skillFolder(id)` in `src/agent-host/marketplace/skills.ts`.
pub(crate) fn skill_folder(id: &str) -> String {
    let lower = id.to_ascii_lowercase();
    let mut slug = String::new();
    let mut last_dash = false;
    for ch in lower.chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            slug.push(ch);
            last_dash = false;
        } else if !last_dash {
            slug.push('-');
            last_dash = true;
        }
    }
    let trimmed = slug.trim_matches('-');
    let clipped = &trimmed[..trimmed.len().min(48)];
    let digest = Sha256::digest(id.as_bytes());
    let mut hex = String::with_capacity(12);
    for byte in &digest[..6] {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    format!("{clipped}-{hex}")
}

/// Exact match for `keptFolder(skill)` in `src/agent-host/marketplace/skills.ts`.
pub(crate) fn kept_folder(id: &str, copy: Option<&str>) -> String {
    let folder = skill_folder(id);
    match copy {
        Some(suffix) => format!("{folder}-{suffix}"),
        None => folder,
    }
}

pub(crate) fn is_valid_skill_copy(value: &str) -> bool {
    value.len() == 16
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(crate) fn safe_token_label(value: &str, max_len: usize) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > max_len
        || has_forbidden_chars(trimmed)
        || trimmed.contains("://")
    {
        return None;
    }
    Some(trimmed.to_owned())
}

pub(crate) fn safe_token(value: &str, max_len: usize) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.chars().count() > max_len || has_forbidden_chars(trimmed) {
        return None;
    }
    Some(scrub_credentials(trimmed))
}

pub(crate) fn safe_relative_file_name(value: &str) -> Option<String> {
    let trimmed = value.trim().replace('\\', "/");
    if trimmed.is_empty()
        || trimmed.len() > MAX_ID_CHARS
        || has_forbidden_chars(&trimmed)
        || trimmed.starts_with('/')
    {
        return None;
    }
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return None;
    }
    if trimmed
        .split('/')
        .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return None;
    }
    Some(trimmed)
}

pub(crate) fn home_short(path: &str) -> String {
    static HOME_RE: OnceLock<Regex> = OnceLock::new();
    let re = HOME_RE.get_or_init(|| {
        Regex::new(r"^(?:/Users/[^/]+|/home/[^/]+|/root|[A-Za-z]:\\Users\\[^\\]+)(?:[\\/]|$)")
            .expect("valid home regex")
    });
    if let Some(m) = re.find(path) {
        let matched = m.as_str();
        let has_sep = matched.ends_with('/') || matched.ends_with('\\');
        if has_sep {
            let sep = &matched[matched.len() - 1..];
            format!("~{sep}{}", &path[m.end()..])
        } else {
            format!("~{}", &path[m.end()..])
        }
    } else {
        path.to_owned()
    }
}

pub(crate) fn safe_folder_label(folder: &str) -> String {
    let trimmed = folder.trim().trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return String::new();
    }
    let base = trimmed
        .rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(trimmed);
    sanitize_plain_text(base, 80)
}

pub(crate) fn short_version(value: Option<&str>) -> Option<String> {
    let v = value?;
    if v.is_empty() || v.len() > MAX_VERSION_CHARS {
        return None;
    }
    let bytes = v.as_bytes();
    if !bytes[0].is_ascii_alphanumeric() {
        return None;
    }
    if !bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || matches!(*b, b'_' | b'.' | b'+' | b'-'))
    {
        return None;
    }
    if scrub_credentials(v) != v {
        return None;
    }
    if (40..=64).contains(&bytes.len()) && bytes.iter().all(|b| b.is_ascii_hexdigit()) {
        Some(v[..7].to_owned())
    } else {
        Some(v.to_owned())
    }
}

/// Exact match for `displayTitle(name)` in `src/shared/marketplace.ts`.
pub(crate) fn display_title(name: &str) -> String {
    let bytes = name.as_bytes();
    if bytes.is_empty()
        || !(bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        || !bytes.iter().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(*b, b'.' | b'_' | b'-')
        })
    {
        return name.to_owned();
    }
    let normalized = name.replace('_', "-");
    let slug_title = match normalized.as_str() {
        "aspnet-core" => Some("ASP.NET Core"),
        "chatgpt-apps" => Some("ChatGPT Apps"),
        "next-js" => Some("Next.js"),
        "node-js" => Some("Node.js"),
        _ => None,
    };
    if let Some(title) = slug_title {
        return title.to_owned();
    }
    let mut out = Vec::new();
    for (i, word) in name.split(['-', '_']).filter(|w| !w.is_empty()).enumerate() {
        let cased = match word {
            "ai" => Some("AI"),
            "api" => Some("API"),
            "aspnet" => Some("ASP.NET"),
            "aws" => Some("AWS"),
            "cd" => Some("CD"),
            "cf" => Some("CF"),
            "chatgpt" => Some("ChatGPT"),
            "ci" => Some("CI"),
            "claude" => Some("Claude"),
            "cli" => Some("CLI"),
            "codex" => Some("Codex"),
            "css" => Some("CSS"),
            "csv" => Some("CSV"),
            "devops" => Some("DevOps"),
            "docx" => Some("DOCX"),
            "gh" => Some("gh"),
            "github" => Some("GitHub"),
            "gitlab" => Some("GitLab"),
            "graphql" => Some("GraphQL"),
            "html" => Some("HTML"),
            "http" => Some("HTTP"),
            "https" => Some("HTTPS"),
            "ios" => Some("iOS"),
            "js" => Some("JS"),
            "json" => Some("JSON"),
            "k8s" => Some("K8s"),
            "llm" => Some("LLM"),
            "lsp" => Some("LSP"),
            "macos" => Some("macOS"),
            "mcp" => Some("MCP"),
            "md" => Some("MD"),
            "nextjs" => Some("Next.js"),
            "nodejs" => Some("Node.js"),
            "oauth" => Some("OAuth"),
            "openai" => Some("OpenAI"),
            "pdf" => Some("PDF"),
            "postgres" => Some("Postgres"),
            "postgresql" => Some("PostgreSQL"),
            "pptx" => Some("PPTX"),
            "pr" => Some("PR"),
            "react" => Some("React"),
            "rest" => Some("REST"),
            "sdk" => Some("SDK"),
            "seo" => Some("SEO"),
            "sql" => Some("SQL"),
            "ssh" => Some("SSH"),
            "svg" => Some("SVG"),
            "ts" => Some("TS"),
            "typescript" => Some("TypeScript"),
            "ui" => Some("UI"),
            "url" => Some("URL"),
            "ux" => Some("UX"),
            "xlsx" => Some("XLSX"),
            "yaml" => Some("YAML"),
            _ => None,
        };
        if let Some(exact) = cased {
            out.push(exact.to_owned());
        } else if i == 0 {
            let mut chars = word.chars();
            if let Some(first) = chars.next() {
                let mut s = first.to_ascii_uppercase().to_string();
                s.push_str(chars.as_str());
                out.push(s);
            }
        } else {
            out.push(word.to_owned());
        }
    }
    out.join(" ")
}

pub(crate) fn format_catalog_publisher(publisher: &str) -> String {
    let raw = publisher.trim();
    if raw.is_empty() {
        return String::new();
    }
    let key = raw.to_ascii_lowercase();
    if let Some(mapped) = lookup_catalog_publisher(&key) {
        return mapped.to_owned();
    }
    let stripped = key.strip_prefix("www.").unwrap_or(&key);
    if let Some(mapped) = lookup_catalog_publisher(stripped) {
        return mapped.to_owned();
    }
    let parts: Vec<&str> = stripped.split('.').collect();
    if parts.len() >= 2 {
        let root = format!("{}.{}", parts[parts.len() - 2], parts[parts.len() - 1]);
        if let Some(mapped) = lookup_catalog_publisher(&root) {
            return mapped.to_owned();
        }
    }
    raw.to_owned()
}

fn lookup_catalog_publisher(key: &str) -> Option<&'static str> {
    match key {
        "github" => Some("GitHub"),
        "getsentry" | "sentry" => Some("Sentry"),
        "microsoft" | "microsoftdocs" => Some("Microsoft"),
        "chromedevtools" | "google" => Some("Google"),
        "upstash" => Some("Upstash"),
        "notion" | "notion.so" | "notion.com" => Some("Notion"),
        "linear" | "linear.app" => Some("Linear"),
        "stripe" | "stripe.com" => Some("Stripe"),
        "supabase" | "supabase.com" => Some("Supabase"),
        "cloudflare" | "cloudflare.com" => Some("Cloudflare"),
        "atlassian" | "atlassian.com" => Some("Atlassian"),
        "figma" | "figma.com" => Some("Figma"),
        "vercel" | "vercel.com" => Some("Vercel"),
        "gitlab" | "gitlab.com" => Some("GitLab"),
        "timescale" => Some("Timescale"),
        "neon" | "neon.tech" => Some("Neon"),
        "prisma" | "prisma.io" => Some("Prisma"),
        "clickhouse" => Some("ClickHouse"),
        "posthog" => Some("PostHog"),
        "airtable" | "airtable.com" => Some("Airtable"),
        "zapier" | "zapier.com" => Some("Zapier"),
        "todoist" | "todoist.net" => Some("Todoist"),
        "canva" | "canva.com" => Some("Canva"),
        "miroapp" | "miro" => Some("Miro"),
        "webflow" | "webflow.com" => Some("Webflow"),
        "klingai-dev" | "kling.ai" | "klingai.com" => Some("Kling AI"),
        "anthropic" | "anthropics" => Some("Anthropic"),
        "openai" => Some("OpenAI"),
        "expo" => Some("Expo"),
        "sveltejs" => Some("Svelte"),
        "postmanlabs" => Some("Postman"),
        "circleci.com" => Some("CircleCI"),
        "buildkite" => Some("Buildkite"),
        "sonarsource" => Some("SonarSource"),
        "snyk" => Some("Snyk"),
        "huggingface.co" => Some("Hugging Face"),
        "clerk.com" => Some("Clerk"),
        "resend" => Some("Resend"),
        "paypal.com" => Some("PayPal"),
        "hashicorp" => Some("HashiCorp"),
        "grafana" => Some("Grafana Labs"),
        "tencentcloudbase" => Some("Tencent CloudBase"),
        "mongodb-js" => Some("MongoDB"),
        "planetscale.com" => Some("PlanetScale"),
        "motherduckdb" => Some("MotherDuck"),
        "amplitude.com" => Some("Amplitude"),
        "firebase" => Some("Firebase"),
        "exa-labs" => Some("Exa"),
        "firecrawl" => Some("Firecrawl"),
        "apify" => Some("Apify"),
        "brave" => Some("Brave"),
        "tavily-ai" => Some("Tavily"),
        "perplexity.ai" => Some("Perplexity"),
        "mondaycom" => Some("monday.com"),
        "yuque" => Some("Yuque"),
        "sanity-io" => Some("Sanity"),
        "wix" => Some("Wix"),
        "mapbox" => Some("Mapbox"),
        "kettu-labs" | "kettu" => Some("Kettu"),
        _ => None,
    }
}

pub(crate) fn infer_skill_category(name: &str, description: &str, fallback: &str) -> &'static str {
    static DOCS_RE: OnceLock<Regex> = OnceLock::new();
    static SEC_RE: OnceLock<Regex> = OnceLock::new();
    static DESIGN_RE: OnceLock<Regex> = OnceLock::new();
    static FE_RE: OnceLock<Regex> = OnceLock::new();
    static CLOUD_RE: OnceLock<Regex> = OnceLock::new();
    static BE_RE: OnceLock<Regex> = OnceLock::new();
    static RES_RE: OnceLock<Regex> = OnceLock::new();
    static AUTO_RE: OnceLock<Regex> = OnceLock::new();

    let text = format!("{name} {description}").to_ascii_lowercase();
    if DOCS_RE
        .get_or_init(|| {
            Regex::new(r"\b(pdf|docx|xlsx|pptx|word|excel|powerpoint|spreadsheet|slides?|deck|document|doc-coauthoring|internal-comms)\b").unwrap()
        })
        .is_match(&text)
    {
        return "documents";
    }
    if SEC_RE
        .get_or_init(|| {
            Regex::new(r"\b(security|audit|vuln|vulnerability|fuzz|sarif|semgrep|codeql|crypto|pentest|supply-chain|threat)\b").unwrap()
        })
        .is_match(&text)
    {
        return "security";
    }
    if DESIGN_RE
        .get_or_init(|| {
            Regex::new(r"\b(design|ui-ux|typography|animation|motion|brand|theme|canvas-design|algorithmic-art|slack-gif)\b").unwrap()
        })
        .is_match(&text)
    {
        return "design";
    }
    if FE_RE
        .get_or_init(|| {
            Regex::new(r"\b(react|nextjs|next\.js|frontend|tailwind|css|html|svelte|vue|expo|react-native|swiftui|mobile|ios|android|web-design)\b").unwrap()
        })
        .is_match(&text)
    {
        return "frontend";
    }
    if CLOUD_RE
        .get_or_init(|| {
            Regex::new(r"\b(cloudflare|workers?|wrangler|r2|d1|kv|durable-objects|vercel|deploy|docker|kubernetes|aws|gcp|azure|cloud|terraform)\b").unwrap()
        })
        .is_match(&text)
    {
        return "cloud";
    }
    if BE_RE
        .get_or_init(|| {
            Regex::new(r"\b(supabase|prisma|postgres|postgresql|mysql|sqlite|sql|database|schema|migration|graphql|backend|api|server|mcp-builder)\b").unwrap()
        })
        .is_match(&text)
    {
        return "backend";
    }
    if RES_RE
        .get_or_init(|| {
            Regex::new(r"\b(research|scrape|crawl|search|literature|paper|analysis|benchmark)\b")
                .unwrap()
        })
        .is_match(&text)
    {
        return "research";
    }
    if AUTO_RE
        .get_or_init(|| {
            Regex::new(r"\b(automation|workflow|cron|schedule|playwright|webapp-testing|browser|ci-cd|github-actions)\b").unwrap()
        })
        .is_match(&text)
    {
        return "automation";
    }
    match fallback {
        "documents" => "documents",
        "frontend" => "frontend",
        "backend" => "backend",
        "security" => "security",
        "design" => "design",
        "research" => "research",
        "automation" => "automation",
        "cloud" => "cloud",
        _ => "development",
    }
}

pub(crate) fn infer_skill_scenario(
    name: &str,
    description: &str,
    category: Option<&str>,
) -> &'static str {
    static SEC_RE: OnceLock<Regex> = OnceLock::new();
    static MOB_RE: OnceLock<Regex> = OnceLock::new();
    static DOC_RE: OnceLock<Regex> = OnceLock::new();
    static FE_RE: OnceLock<Regex> = OnceLock::new();
    static BE_RE: OnceLock<Regex> = OnceLock::new();

    let cat = category.unwrap_or("").to_ascii_lowercase();
    let text = format!("{name} {description}").to_ascii_lowercase();
    if cat == "security"
        || SEC_RE
            .get_or_init(|| {
                Regex::new(r"\b(security|audit|vuln|vulnerability|fuzz|sarif|semgrep|codeql|crypto|pentest|supply-chain|threat|owasp|secret-scan)\b").unwrap()
            })
            .is_match(&text)
    {
        return "security";
    }
    if MOB_RE
        .get_or_init(|| {
            Regex::new(r"\b(mobile|ios|android|swiftui|uikit|xcode|cocoapods|react-native|expo|flutter|kotlin|jetpack-compose|app-store|testflight)\b").unwrap()
        })
        .is_match(&text)
    {
        return "mobile";
    }
    if cat == "documents"
        || DOC_RE
            .get_or_init(|| {
                Regex::new(r"\b(pdf|docx|xlsx|pptx|word|excel|powerpoint|spreadsheet|slides?|deck|document|doc-coauthoring|internal-comms|brand-guidelines|office)\b").unwrap()
            })
            .is_match(&text)
    {
        return "docs";
    }
    if cat == "design"
        || cat == "frontend"
        || FE_RE
            .get_or_init(|| {
                Regex::new(r"\b(frontend|react|nextjs|next\.js|tailwind|css|html|svelte|vue|figma|design|shadcn|ui-ux|typography|animation|motion|canvas-design|algorithmic-art|theme-factory|web-artifacts|slack-gif)\b").unwrap()
            })
            .is_match(&text)
    {
        return "frontend";
    }
    if cat == "backend"
        || cat == "cloud"
        || BE_RE
            .get_or_init(|| {
                Regex::new(r"\b(backend|cloud|cloudflare|workers?|wrangler|r2|d1|kv|durable-objects|vercel|deploy|docker|kubernetes|k8s|aws|gcp|azure|terraform|supabase|prisma|postgres|postgresql|mysql|sqlite|sql|database|schema|migration|graphql|aspnet|asp\.net|api|server|mcp-builder|cf-cli)\b").unwrap()
            })
            .is_match(&text)
    {
        return "backend";
    }
    "dev"
}

pub(crate) fn summarize_list_description(text: &str) -> String {
    let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.is_empty() {
        return String::new();
    }
    let cleaned = strip_trailing_ellipsis(&normalized);
    if cleaned.is_empty() || cleaned.chars().count() <= 160 {
        return cleaned;
    }
    let mut best: Option<usize> = None;
    let chars: Vec<(usize, char)> = cleaned.char_indices().collect();
    for (idx, &(byte_pos, ch)) in chars.iter().enumerate() {
        let is_ascii_end = matches!(ch, '.' | '!' | '?')
            && chars
                .get(idx + 1)
                .is_none_or(|(_, next)| next.is_whitespace());
        let is_cjk_end = matches!(ch, '。' | '！' | '？');
        if is_ascii_end || is_cjk_end {
            let end_byte = byte_pos + ch.len_utf8();
            let char_len = cleaned[..end_byte].chars().count();
            if (32..=260).contains(&char_len) {
                best = Some(end_byte);
                break;
            }
        }
    }
    if let Some(end) = best {
        cleaned[..end].trim().to_owned()
    } else {
        cleaned
    }
}

fn strip_trailing_ellipsis(text: &str) -> String {
    static ELLIPSIS_RE: OnceLock<Regex> = OnceLock::new();
    let re = ELLIPSIS_RE.get_or_init(|| Regex::new(r"(?:\.{2,}|…+)\s*$").unwrap());
    if !re.is_match(text) {
        return text.to_owned();
    }
    let without = re.replace(text, "").trim_end().to_owned();
    if without.is_empty() {
        return String::new();
    }
    let chars: Vec<(usize, char)> = without.char_indices().collect();
    let mut last_sentence_end = None;
    for (idx, &(byte_pos, ch)) in chars.iter().enumerate() {
        let is_ascii_end = matches!(ch, '.' | '!' | '?')
            && chars
                .get(idx + 1)
                .is_none_or(|(_, next)| next.is_whitespace());
        let is_cjk_end = matches!(ch, '。' | '！' | '？');
        if is_ascii_end || is_cjk_end {
            last_sentence_end = Some(byte_pos + ch.len_utf8());
        }
    }
    if let Some(end) = last_sentence_end {
        let complete = without[..end].trim();
        if !complete.is_empty() {
            return complete.to_owned();
        }
    }
    without
}

/// Scrubs inline credentials, private keys, bearer headers, and sensitive query
/// parameters from text while preserving ordinary documentation links and prose.
pub(crate) fn scrub_credentials(text: &str) -> String {
    static PRIVATE_KEY_RE: OnceLock<Regex> = OnceLock::new();
    static AUTH_SCHEME_RE: OnceLock<Regex> = OnceLock::new();
    static INLINE_SECRET_RE: OnceLock<Regex> = OnceLock::new();
    static INLINE_URL_RE: OnceLock<Regex> = OnceLock::new();

    let url_scrubbed = INLINE_URL_RE
        .get_or_init(|| Regex::new(r#"(?i)\bhttps?://[^\s<>"'`)\]}]+"#).unwrap())
        .replace_all(text, |caps: &regex::Captures<'_>| {
            scrub_url_credentials(&caps[0])
        });
    let pk_scrubbed = PRIVATE_KEY_RE
        .get_or_init(|| {
            Regex::new(r"(?s)-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----.*?(?:-----END [A-Z0-9 ]*PRIVATE KEY-----|$)")
                .unwrap()
        })
        .replace_all(&url_scrubbed, "[redacted]");
    let auth_scrubbed = AUTH_SCHEME_RE
        .get_or_init(|| Regex::new(r"(?i)\b(Bearer|Basic)\s+[A-Za-z0-9._~+/=-]{8,}").unwrap())
        .replace_all(&pk_scrubbed, "$1 [redacted]");
    INLINE_SECRET_RE
        .get_or_init(|| {
            Regex::new(r"\b(?:gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|sk-[A-Za-z0-9_-]{16,}|(?:AKIA|ASIA)[0-9A-Z]{16}\b|eyJ[A-Za-z0-9_-]{8,}\.eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,})")
                .unwrap()
        })
        .replace_all(&auth_scrubbed, "[redacted]")
        .into_owned()
}

pub(crate) fn scrub_url_credentials(raw: &str) -> String {
    let mut suffix_len = 0usize;
    let bytes = raw.as_bytes();
    while suffix_len < bytes.len()
        && matches!(
            bytes[bytes.len() - 1 - suffix_len],
            b'.' | b',' | b';' | b':' | b'!' | b'?'
        )
    {
        suffix_len += 1;
    }
    let candidate = &raw[..raw.len() - suffix_len];
    let suffix = &raw[raw.len() - suffix_len..];

    let Some(scheme_end) = candidate.find("://") else {
        return raw.to_owned();
    };
    let scheme = &candidate[..scheme_end];
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return raw.to_owned();
    }
    let after_scheme = &candidate[scheme_end + 3..];
    let auth_end = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    let authority = &after_scheme[..auth_end];
    let rest = &after_scheme[auth_end..];

    let mut changed = false;
    let clean_authority = if let Some(at) = authority.rfind('@') {
        changed = true;
        &authority[at + 1..]
    } else {
        authority
    };

    let (path_part, query_and_hash) = match rest.find(['?', '#']) {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    let (raw_query, raw_hash) = if let Some(without_q) = query_and_hash.strip_prefix('?') {
        match without_q.find('#') {
            Some(h) => (Some(&without_q[..h]), Some(&without_q[h + 1..])),
            None => (Some(without_q), None),
        }
    } else if let Some(without_h) = query_and_hash.strip_prefix('#') {
        (None, Some(without_h))
    } else {
        (None, None)
    };

    let clean_query = raw_query.map(|q| {
        let (scrubbed, did) = scrub_query_params(q);
        if did {
            changed = true;
        }
        scrubbed
    });
    let clean_hash = raw_hash.and_then(|h| {
        if h.contains('=') {
            let (scrubbed, did) = scrub_query_params(h);
            if did {
                changed = true;
            }
            (!scrubbed.is_empty()).then_some(scrubbed)
        } else if is_secret_token_value(h) {
            changed = true;
            None
        } else {
            Some(h.to_owned())
        }
    });

    if !changed {
        return raw.to_owned();
    }
    let mut out = format!("{scheme}://{clean_authority}{path_part}");
    if let Some(q) = clean_query
        && !q.is_empty()
    {
        out.push('?');
        out.push_str(&q);
    }
    if let Some(h) = clean_hash
        && !h.is_empty()
    {
        out.push('#');
        out.push_str(&h);
    }
    out.push_str(suffix);
    out
}

fn is_sensitive_query_key(key: &str) -> bool {
    static KEY_RE: OnceLock<Regex> = OnceLock::new();
    KEY_RE
        .get_or_init(|| {
            Regex::new(r"(?i)^(?:access[_-]?token|id[_-]?token|refresh[_-]?token|auth(?:[_-]?token)?|token|api[_-]?key|apikey|key|secret|client[_-]?secret|password|passwd|pwd|sig|signature|x-amz-security-token|x-amz-signature|x-amz-credential|sas|private[_-]?token|oauth[_-]?token|gh[_-]?token|pat|jwt|bearer|session[_-]?id|credential)$")
                .unwrap()
        })
        .is_match(key)
}

fn is_secret_token_value(val: &str) -> bool {
    static VAL_RE: OnceLock<Regex> = OnceLock::new();
    VAL_RE
        .get_or_init(|| {
            Regex::new(r"^(?:gh[pousr]_[A-Za-z0-9]{16,}|github_pat_[A-Za-z0-9_]{16,}|sk-[A-Za-z0-9_-]{16,}|(?:AKIA|ASIA)[0-9A-Z]{16}|eyJ[A-Za-z0-9_-]{8,}\.eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,})$")
                .unwrap()
        })
        .is_match(val)
}

fn scrub_query_params(raw: &str) -> (String, bool) {
    let mut kept = Vec::new();
    let mut changed = false;
    for part in raw.split('&') {
        if part.is_empty() {
            continue;
        }
        let (k, v) = part.split_once('=').unwrap_or((part, ""));
        if is_sensitive_query_key(k) || is_secret_token_value(v) {
            changed = true;
            continue;
        }
        kept.push(part);
    }
    if changed {
        (kept.join("&"), true)
    } else {
        (raw.to_owned(), false)
    }
}

/// Sanitizes single-line metadata matching `live-market-skills.ts::sanitizeText`.
pub(crate) fn sanitize_skill_text(value: &str, max_code_points: usize) -> String {
    let replaced: String = value
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let scrubbed = scrub_credentials(&replaced);
    let collapsed = scrubbed.split_whitespace().collect::<Vec<_>>().join(" ");
    slice_code_points(&collapsed, max_code_points)
}

/// Sanitizes single-line metadata matching `live-market.ts::sanitizeText`
/// (replaces URLs with `[link]` and emails with `[redacted]`).
pub(crate) fn sanitize_market_text(value: &str, max_len: usize) -> String {
    static URL_RE: OnceLock<Regex> = OnceLock::new();
    static EMAIL_RE: OnceLock<Regex> = OnceLock::new();
    let replaced: String = value
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let no_urls = URL_RE
        .get_or_init(|| Regex::new(r"(?i)[a-z][a-z0-9+.-]*://\S+").unwrap())
        .replace_all(&replaced, "[link]");
    let no_emails = EMAIL_RE
        .get_or_init(|| Regex::new(r"\b[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}\b").unwrap())
        .replace_all(&no_urls, "[redacted]");
    let collapsed = no_emails.split_whitespace().collect::<Vec<_>>().join(" ");
    slice_code_points(&collapsed, max_len)
}

/// Sanitizes single-line text matching `live-market-servers.ts::sanitizeText`.
pub(crate) fn sanitize_plain_text(value: &str, max_len: usize) -> String {
    let replaced: String = value
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let collapsed = replaced.split_whitespace().collect::<Vec<_>>().join(" ");
    slice_code_points(&collapsed, max_len)
}

pub(crate) fn slice_code_points(text: &str, max_code_points: usize) -> String {
    if max_code_points == 0 {
        return String::new();
    }
    let mut iter = text.char_indices();
    if let Some((byte_idx, _)) = iter.nth(max_code_points) {
        let mut out = text[..byte_idx].trim_end().to_owned();
        out.push('…');
        out
    } else {
        text.to_owned()
    }
}

/// Sanitizes multiline Markdown matching `live-market-skills.ts::sanitizeMultiline`.
pub(crate) fn sanitize_skill_multiline(value: &str, max_bytes: usize) -> (String, usize, bool) {
    let normalized = value.replace("\r\n", "\n").replace('\r', "\n");
    let cleaned: String = normalized
        .chars()
        .filter(|&c| c == '\n' || c == '\t' || !c.is_control())
        .collect();
    let scrubbed = scrub_credentials(&cleaned);
    let trimmed = scrubbed.trim();
    slice_utf8_bytes(trimmed, max_bytes)
}

/// Sanitizes multiline Markdown matching `live-market.ts::sanitizeMultilineText`.
pub(crate) fn sanitize_market_multiline(value: &str, max_chars: usize) -> String {
    static URL_RE: OnceLock<Regex> = OnceLock::new();
    static EMAIL_RE: OnceLock<Regex> = OnceLock::new();
    let normalized = value.replace("\r\n", "\n");
    let cleaned: String = normalized
        .chars()
        .filter(|&c| c == '\n' || c == '\t' || !c.is_control())
        .collect();
    let urls_checked = URL_RE
        .get_or_init(|| Regex::new(r"(?i)[a-z][a-z0-9+.-]*://\S+").unwrap())
        .replace_all(&cleaned, |caps: &regex::Captures<'_>| {
            let raw = &caps[0];
            if (raw.len() >= 7 && raw.as_bytes()[..7].eq_ignore_ascii_case(b"http://")
                || raw.len() >= 8 && raw.as_bytes()[..8].eq_ignore_ascii_case(b"https://"))
                && scrub_url_credentials(raw) == raw
            {
                raw.to_owned()
            } else {
                "[link]".to_owned()
            }
        });
    let no_emails = EMAIL_RE
        .get_or_init(|| Regex::new(r"\b[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}\b").unwrap())
        .replace_all(&urls_checked, "[redacted]");
    let trimmed = no_emails.trim();
    slice_code_points(trimmed, max_chars)
}

pub(crate) fn slice_utf8_bytes(text: &str, max_bytes: usize) -> (String, usize, bool) {
    if text.len() <= max_bytes {
        return (text.to_owned(), text.len(), false);
    }
    let mut end = 0usize;
    for (idx, ch) in text.char_indices() {
        let next = idx + ch.len_utf8();
        if next > max_bytes {
            break;
        }
        end = next;
    }
    (text[..end].to_owned(), end, true)
}

/// Exact match for `sliceUtf8Chunk` in `native/desktop/preview/live-market-skills.ts`.
pub(crate) fn slice_utf8_chunk(
    text: &str,
    byte_offset: usize,
    max_chunk_bytes: usize,
) -> (String, usize) {
    let total = text.len();
    if byte_offset >= total {
        return (String::new(), total);
    }
    let mut start = 0usize;
    for (idx, ch) in text.char_indices() {
        if idx >= byte_offset {
            start = idx;
            break;
        }
        let next = idx + ch.len_utf8();
        if next > byte_offset {
            start = idx;
            break;
        }
        start = next;
    }
    let mut end = start;
    let mut last_newline: Option<usize> = None;
    for (rel_idx, ch) in text[start..].char_indices() {
        let abs_next = start + rel_idx + ch.len_utf8();
        if abs_next - start > max_chunk_bytes {
            break;
        }
        end = abs_next;
        if ch == '\n' {
            last_newline = Some(end);
        }
    }
    if end < total
        && let Some(nl) = last_newline
        && nl > start
        && (nl - start) * 2 >= max_chunk_bytes
    {
        return (text[start..nl].to_owned(), nl);
    }
    (text[start..end].to_owned(), end)
}

pub(crate) fn strip_frontmatter(md: &str) -> &str {
    let s = md.strip_prefix('\u{feff}').unwrap_or(md);
    let after_open = if let Some(rest) = s.strip_prefix("---\r\n") {
        rest
    } else if let Some(rest) = s.strip_prefix("---\n") {
        rest
    } else {
        return md;
    };
    let mut pos = 0usize;
    for line in after_open.split_inclusive('\n') {
        let trimmed = line.trim_end_matches(['\r', '\n']);
        pos += line.len();
        if trimmed == "---" {
            let rest = &after_open[pos..];
            let trimmed_rest = rest.trim_start_matches(['\r', '\n']);
            return if trimmed_rest.is_empty() {
                md
            } else {
                trimmed_rest
            };
        }
    }
    md
}

// ---------------------------------------------------------------------------
// Minimal YAML frontmatter parser mirroring `src/agent-host/marketplace/frontmatter.ts`
// ---------------------------------------------------------------------------

struct FrontmatterEntry {
    key: String,
    raw: String,
    more: Vec<String>,
}

fn frontmatter_entries(text: &str) -> Vec<FrontmatterEntry> {
    let stripped = text.strip_prefix('\u{feff}').unwrap_or(text);
    let lines: Vec<&str> = stripped
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();
    if lines.first().map(|l| l.trim()) != Some("---") {
        return Vec::new();
    }
    let Some(end) = lines.iter().enumerate().skip(1).find_map(|(i, l)| {
        let t = l.trim_end();
        (t == "---" || t == "...").then_some(i)
    }) else {
        return Vec::new();
    };
    let body = &lines[1..end];
    let mut out = Vec::new();
    let mut idx = 0usize;
    while idx < body.len() {
        let line = body[idx];
        idx += 1;
        let Some((key, rest)) = parse_fm_key_line(line) else {
            continue;
        };
        let mut more = Vec::new();
        while idx < body.len() {
            let next = body[idx];
            let is_cont = next.trim().is_empty()
                || next.starts_with([' ', '\t'])
                || next == "-"
                || next.starts_with("- ")
                || next.starts_with("-\t");
            if !is_cont {
                break;
            }
            more.push(next.to_owned());
            idx += 1;
        }
        while more.last().is_some_and(|l| l.trim().is_empty()) {
            more.pop();
        }
        out.push(FrontmatterEntry {
            key: key.to_owned(),
            raw: rest.trim_end().to_owned(),
            more,
        });
    }
    out
}

fn parse_fm_key_line(line: &str) -> Option<(&str, &str)> {
    let colon = line.find(':')?;
    let key = &line[..colon];
    if key.is_empty()
        || !key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return None;
    }
    let after = &line[colon + 1..];
    if after.is_empty() {
        return Some((key, ""));
    }
    let first = after.as_bytes()[0];
    if first == b' ' || first == b'\t' {
        Some((key, after.trim_start()))
    } else {
        None
    }
}

pub(crate) fn frontmatter_scalars(text: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for entry in frontmatter_entries(text) {
        if let Some(val) = fm_scalar(&entry.raw, &entry.more) {
            out.insert(entry.key, val);
        }
    }
    out
}

pub(crate) fn frontmatter_lists(text: &str) -> HashMap<String, Vec<String>> {
    let mut out = HashMap::new();
    for entry in frontmatter_entries(text) {
        if entry.raw.is_empty() && entry.more.first().is_some_and(|l| is_dash_list_item(l)) {
            let items = entry
                .more
                .iter()
                .filter(|l| is_dash_list_item(l))
                .map(|l| {
                    let trimmed = l.trim_start();
                    let rest = trimmed.strip_prefix('-').unwrap_or(trimmed).trim_start();
                    fm_item(rest)
                })
                .collect();
            out.insert(entry.key, items);
        } else {
            let stripped = strip_inline_comment(&entry.raw);
            if let Some(inner) = stripped.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                let items = if inner.trim().is_empty() {
                    Vec::new()
                } else {
                    inner.split(',').map(fm_item).collect()
                };
                out.insert(entry.key, items);
            }
        }
    }
    out
}

fn is_dash_list_item(line: &str) -> bool {
    let trimmed = line.trim_start();
    trimmed == "-" || trimmed.starts_with("- ") || trimmed.starts_with("-\t")
}

fn strip_inline_comment(s: &str) -> &str {
    let bytes = s.as_bytes();
    for i in 1..bytes.len() {
        if bytes[i] == b'#' && bytes[i - 1].is_ascii_whitespace() {
            return s[..i].trim_end();
        }
    }
    s.trim_end()
}

fn fm_item(text: &str) -> String {
    let val = strip_inline_comment(text).trim();
    if val.starts_with('"') || val.starts_with('\'') {
        fm_quoted(val).unwrap_or_else(|| val.to_owned())
    } else {
        val.to_owned()
    }
}

fn fm_scalar(raw: &str, more: &[String]) -> Option<String> {
    if raw.starts_with('|') || raw.starts_with('>') {
        let fold = raw.starts_with('>');
        let filled: Vec<&String> = more.iter().filter(|l| !l.trim().is_empty()).collect();
        let indent = filled
            .iter()
            .map(|l| l.len() - l.trim_start_matches([' ', '\t']).len())
            .min()
            .unwrap_or(0);
        let stripped: Vec<String> = more
            .iter()
            .map(|l| {
                if l.trim().is_empty() {
                    String::new()
                } else {
                    l[indent.min(l.len())..].to_owned()
                }
            })
            .collect();
        return Some(fm_joined(&stripped, !fold));
    }
    if raw.starts_with('"') || raw.starts_with('\'') {
        let mut combined = raw.to_owned();
        for l in more {
            combined.push(' ');
            combined.push_str(l.trim());
        }
        return fm_quoted(&combined);
    }
    if raw.is_empty()
        && more.first().is_some_and(|l| {
            let t = l.trim_start();
            t.starts_with("- ") || parse_fm_key_line(t).is_some()
        })
    {
        return None;
    }
    let mut lines = Vec::with_capacity(1 + more.len());
    lines.push(strip_inline_comment(raw).to_owned());
    for l in more {
        lines.push(l.trim().to_owned());
    }
    Some(fm_joined(&lines, false))
}

fn fm_joined(lines: &[String], literal: bool) -> String {
    let mut out = String::new();
    let mut breaks = 0usize;
    let mut indented = false;
    for line in lines {
        if line.trim().is_empty() {
            breaks += 1;
            continue;
        }
        let deeper = line.starts_with([' ', '\t']);
        if !out.is_empty() {
            if literal {
                for _ in 0..=breaks {
                    out.push('\n');
                }
            } else if breaks > 0 {
                for _ in 0..breaks {
                    out.push('\n');
                }
            } else if deeper || indented {
                out.push('\n');
            } else {
                out.push(' ');
            }
        }
        out.push_str(line);
        breaks = 0;
        indented = deeper;
    }
    out.trim().to_owned()
}

fn fm_quoted(text: &str) -> Option<String> {
    let mut chars = text.chars();
    let quote = chars.next()?;
    let mut out = String::new();
    let mut iter = chars.peekable();
    while let Some(ch) = iter.next() {
        if quote == '\'' && ch == '\'' {
            if iter.peek() == Some(&'\'') {
                out.push('\'');
                iter.next();
            } else {
                return Some(out);
            }
        } else if quote == '"' && ch == '\\' {
            if let Some(next) = iter.next() {
                match next {
                    'n' => out.push('\n'),
                    't' => out.push('\t'),
                    other => out.push(other),
                }
            }
        } else if quote == '"' && ch == '"' {
            return Some(out);
        } else {
            out.push(ch);
        }
    }
    None
}

/// Extracts `allowed-tools` from SKILL.md frontmatter matching `skill-catalog.ts::allowedTools`.
pub(crate) fn extract_allowed_tools(skill_md: &str) -> Vec<String> {
    let raw_tools: Vec<String> =
        if let Some(list) = frontmatter_lists(skill_md).remove("allowed-tools") {
            list
        } else if let Some(line) = frontmatter_scalars(skill_md).remove("allowed-tools") {
            split_allowed_tools_line(&line)
        } else {
            Vec::new()
        };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for tool in raw_tools {
        if out.len() >= MAX_TOOLS {
            break;
        }
        if let Some(clean) = safe_token(&tool, MAX_TOOL_CHARS)
            && seen.insert(clean.clone())
        {
            out.push(clean);
        }
    }
    out
}

fn split_allowed_tools_line(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut depth = 0usize;
    for ch in line.chars() {
        match ch {
            '(' => {
                depth += 1;
                cur.push(ch);
            }
            ')' => {
                depth = depth.saturating_sub(1);
                cur.push(ch);
            }
            ',' | ' ' | '\t' if depth == 0 => {
                let t = cur.trim();
                if !t.is_empty() {
                    out.push(t.to_owned());
                }
                cur.clear();
            }
            _ => cur.push(ch),
        }
    }
    let t = cur.trim();
    if !t.is_empty() {
        out.push(t.to_owned());
    }
    out
}

pub(crate) fn extract_skill_license(skill_md: &str) -> Option<String> {
    let val = frontmatter_scalars(skill_md).remove("license")?;
    safe_token(&val, MAX_LICENSE_CHARS)
}

pub(crate) fn format_harness_label(agent_id: &str) -> String {
    let harness = harness_of(agent_id);
    let suffix = agent_id.split_once('~').map(|(_, rest)| rest).unwrap_or("");
    let base = match harness {
        "claude-code" => "Claude Code".to_owned(),
        "codex" => "Codex".to_owned(),
        "opencode" => "OpenCode".to_owned(),
        "pi" => "Pi".to_owned(),
        "gemini" => "Gemini CLI".to_owned(),
        "cursor" => "Cursor".to_owned(),
        "cline" => "Cline".to_owned(),
        "deepseek" => "DeepSeek".to_owned(),
        other => display_title(other),
    };
    if suffix.is_empty() {
        base
    } else {
        format!("{base} ({suffix})")
    }
}

#[cfg(test)]
mod utf8_tests {
    use super::*;

    #[test]
    fn sanitize_market_multiline_handles_multibyte_utf8_schemes() {
        assert_eq!(sanitize_market_multiline("a://中文", 128), "[link]");
    }
}
