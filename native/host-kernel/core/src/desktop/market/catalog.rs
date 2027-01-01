//! Local MCP registry catalog, cached skills catalog, installed MCP server
//! status/detail, and real profile workflow-card projection.
//!
//! Mirrors `src/agent-host/marketplace/catalog.ts`, `registry.ts`,
//! `mcp-router/tool-changes.ts`, `src/shared/mcp-insight.ts`,
//! `native/desktop/preview/live-market.ts`, and `live-market-servers.ts`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::desktop::agents::catalog::harness_of;

use super::storage::{
    MarketKeysSummary, MarketSettings, McpServerRun, McpServerSpec, McpSpecValue,
    McpToolsServerEntry, StoredMcpServer, accept_mcp_tools_in_state, current_epoch_ms,
    deterministic_project_handle, load_market_keys_summary, load_mcp_catalog_file,
    load_mcp_terminal_summary, load_mcp_tools_state, load_profile_project_handles,
    load_skills_catalog_file, query_mcp_calls, random_hex_handle,
};
use super::text::{
    MAX_DESC_CHARS, MAX_ID_CHARS, MAX_TITLE_CHARS, SKILL_REPOSITORIES, display_title,
    format_catalog_publisher, has_forbidden_chars, infer_skill_category, is_real_agent,
    is_safe_mcp_id, is_valid_handle, is_valid_listing_id, safe_token_label, sanitize_market_text,
    sanitize_plain_text, scrub_url_credentials, strict_tool_name,
};

const MARKET_KEPT_CATALOG_MS: i64 = 24 * 60 * 60 * 1_000;
const MARKET_KEPT_SKILLS_MS: i64 = 24 * 60 * 60 * 1_000;
const RECENT_CALL_WINDOW_MS: i64 = 30 * 86_400_000;
const REGISTRY_STATUS_KEY: &str = "io.modelcontextprotocol.registry/official";
const FIGMA_MCP_ID: &str = "com.figma.mcp/mcp";
const FIGMA_LOCAL_MCP_URL: &str = "http://127.0.0.1:3845/mcp";
const EXA_MCP_ID: &str = "ai.exa/exa";
const EXA_OAUTH_MCP_URL: &str = "https://mcp.exa.ai/mcp?login";
const MAX_ARGS: usize = 200;
const MAX_VALUES: usize = 64;
const MAX_TEXT: usize = 4_096;
const MAX_COMMAND_LINE_CHARS: usize = 2_048;
const MAX_HEADERS: usize = 32;

// ---------------------------------------------------------------------------
// Curated MCP catalog sections & listing metadata (`src/agent-host/marketplace/catalog.ts`)
// ---------------------------------------------------------------------------

struct CuratedSection {
    id: &'static str,
    ids: &'static [&'static str],
}

const CURATED_SECTIONS: &[CuratedSection] = &[
    CuratedSection {
        id: "featured",
        ids: &[
            "io.github.github/github-mcp-server",
            "com.notion/mcp",
            "app.linear/linear",
            "com.figma.mcp/mcp",
            "io.github.microsoft/playwright-mcp",
            "io.github.upstash/context7",
            "io.github.getsentry/sentry-mcp",
            "com.stripe/mcp",
            "io.github.klingai-dev/kling-ai",
        ],
    },
    CuratedSection {
        id: "development",
        ids: &[
            "io.github.github/github-mcp-server",
            "io.github.microsoft/playwright-mcp",
            "io.github.upstash/context7",
            "io.github.getsentry/sentry-mcp",
            "io.github.ChromeDevTools/chrome-devtools-mcp",
            "com.gitlab/mcp",
            "com.microsoft/microsoft-learn-mcp",
            "dev.svelte/mcp",
            "com.postman/postman-mcp-server",
            "com.circleci/mcp",
            "io.github.buildkite/buildkite-mcp-server",
            "io.github.SonarSource/sonarqube-mcp-server",
            "io.snyk/mcp",
            "co.huggingface/hf-mcp-server",
            "com.clerk/mcp",
            "com.resend/mcp",
            "com.stripe/mcp",
            "com.paypal.mcp/mcp",
        ],
    },
    CuratedSection {
        id: "cloud",
        ids: &[
            "com.vercel/vercel-mcp",
            "com.cloudflare.mcp/mcp",
            "com.microsoft/azure",
            "io.github.hashicorp/terraform-mcp-server",
            "io.github.grafana/mcp-grafana",
            "io.github.TencentCloudBase/cloudbase-mcp",
        ],
    },
    CuratedSection {
        id: "data",
        ids: &[
            "com.supabase/mcp",
            "com.neon/mcp",
            "io.github.timescale/pg-aiguide",
            "io.prisma/mcp",
            "io.github.ClickHouse/mcp-clickhouse",
            "com.posthog/mcp",
            "io.github.mongodb-js/mongodb-mcp-server",
            "com.planetscale/mcp",
            "io.github.motherduckdb/motherduck",
            "io.github.firebase/firebase-mcp",
            "com.amplitude/mcp-server",
        ],
    },
    CuratedSection {
        id: "search",
        ids: &[
            "ai.exa/exa",
            "io.github.firecrawl/firecrawl-mcp-server",
            "com.apify/apify-mcp-server",
            "io.github.brave/brave-search-mcp-server",
            "io.github.tavily-ai/tavily-mcp",
            "ai.perplexity/mcp-server",
        ],
    },
    CuratedSection {
        id: "productivity",
        ids: &[
            "com.notion/mcp",
            "app.linear/linear",
            "com.atlassian/atlassian-mcp-server",
            "com.airtable/mcp",
            "net.todoist/mcp",
            "com.zapier/mcp",
            "com.monday/monday.com",
            "io.github.yuque/yuque-mcp",
        ],
    },
    CuratedSection {
        id: "design",
        ids: &[
            "com.figma.mcp/mcp",
            "com.canva.mcp/mcp",
            "io.github.miroapp/mcp-server",
            "com.webflow/mcp",
            "io.github.klingai-dev/kling-ai",
            "io.github.klingai-dev/kling-ai-cn",
            "io.sanity.www/mcp",
            "com.wix/mcp",
            "io.github.mapbox/mcp-server",
        ],
    },
];

#[derive(Clone, Copy)]
struct CuratedListing {
    official: bool,
    brand: Option<&'static str>,
    title: Option<&'static str>,
    description: Option<&'static str>,
    bearer_auth: bool,
    signs_in: bool,
}

fn curated_listing(id: &str) -> Option<CuratedListing> {
    let base = CuratedListing {
        official: true,
        brand: None,
        title: None,
        description: None,
        bearer_auth: false,
        signs_in: false,
    };
    Some(match id {
        "io.github.github/github-mcp-server" => CuratedListing {
            brand: Some("github"),
            ..base
        },
        "io.github.microsoft/playwright-mcp" => CuratedListing {
            brand: Some("playwright"),
            title: Some("Playwright"),
            ..base
        },
        "io.github.upstash/context7" => CuratedListing {
            bearer_auth: true,
            ..base
        },
        "com.notion/mcp" => CuratedListing {
            brand: Some("notion"),
            title: Some("Notion"),
            ..base
        },
        "app.linear/linear" => CuratedListing {
            brand: Some("linear"),
            ..base
        },
        "io.github.getsentry/sentry-mcp" => CuratedListing {
            brand: Some("sentry"),
            ..base
        },
        "com.stripe/mcp" => CuratedListing {
            brand: Some("stripe"),
            title: Some("Stripe"),
            ..base
        },
        "com.supabase/mcp" => CuratedListing {
            brand: Some("supabase"),
            ..base
        },
        "com.cloudflare.mcp/mcp" => CuratedListing {
            brand: Some("cloudflare"),
            title: Some("Cloudflare Docs"),
            ..base
        },
        "com.atlassian/atlassian-mcp-server" => CuratedListing {
            brand: Some("jira"),
            ..base
        },
        FIGMA_MCP_ID => CuratedListing {
            brand: Some("figma"),
            description: Some(
                "Connects to Figma Desktop local MCP server (enable Dev Mode and turn on the desktop MCP server in Figma Desktop).",
            ),
            ..base
        },
        "com.vercel/vercel-mcp" => CuratedListing {
            brand: Some("vercel"),
            title: Some("Vercel"),
            ..base
        },
        "io.github.ChromeDevTools/chrome-devtools-mcp" => CuratedListing {
            brand: Some("chrome"),
            ..base
        },
        "com.gitlab/mcp" => CuratedListing {
            brand: Some("gitlab"),
            ..base
        },
        "io.github.timescale/pg-aiguide" => CuratedListing {
            official: false,
            brand: Some("postgresql"),
            title: Some("Postgres AI Guide"),
            ..base
        },
        "com.neon/mcp" => CuratedListing {
            title: Some("Neon"),
            bearer_auth: true,
            ..base
        },
        "io.prisma/mcp" => CuratedListing {
            brand: Some("prisma"),
            bearer_auth: true,
            ..base
        },
        "io.github.ClickHouse/mcp-clickhouse" => CuratedListing {
            brand: Some("clickhouse"),
            ..base
        },
        "com.posthog/mcp" => CuratedListing {
            brand: Some("posthog"),
            ..base
        },
        "com.airtable/mcp" => CuratedListing {
            brand: Some("airtable"),
            title: Some("Airtable"),
            ..base
        },
        "com.zapier/mcp" => base,
        "net.todoist/mcp" => CuratedListing {
            brand: Some("todoist"),
            ..base
        },
        "com.canva.mcp/mcp" => base,
        "io.github.miroapp/mcp-server" => CuratedListing {
            brand: Some("miro"),
            ..base
        },
        "com.webflow/mcp" => CuratedListing {
            brand: Some("webflow"),
            title: Some("Webflow"),
            ..base
        },
        "io.github.klingai-dev/kling-ai" => CuratedListing {
            brand: Some("kling"),
            title: Some("Kling AI"),
            ..base
        },
        "io.github.klingai-dev/kling-ai-cn" => CuratedListing {
            brand: Some("kling"),
            title: Some("Kling AI (China)"),
            ..base
        },
        "com.microsoft/microsoft-learn-mcp"
        | "dev.svelte/mcp"
        | "io.github.SonarSource/sonarqube-mcp-server"
        | "co.huggingface/hf-mcp-server"
        | "com.clerk/mcp"
        | "com.resend/mcp"
        | "com.microsoft/azure"
        | "io.github.hashicorp/terraform-mcp-server"
        | "io.github.TencentCloudBase/cloudbase-mcp"
        | "com.planetscale/mcp"
        | "io.github.motherduckdb/motherduck"
        | "com.amplitude/mcp-server"
        | EXA_MCP_ID
        | "ai.perplexity/mcp-server"
        | "io.sanity.www/mcp" => base,
        "com.postman/postman-mcp-server"
        | "com.circleci/mcp"
        | "io.github.grafana/mcp-grafana"
        | "com.apify/apify-mcp-server" => CuratedListing {
            signs_in: true,
            ..base
        },
        "io.github.buildkite/buildkite-mcp-server" => CuratedListing {
            title: Some("Buildkite"),
            ..base
        },
        "io.snyk/mcp" => CuratedListing {
            title: Some("Snyk"),
            ..base
        },
        "com.paypal.mcp/mcp" => CuratedListing {
            title: Some("PayPal"),
            signs_in: true,
            ..base
        },
        "io.github.mongodb-js/mongodb-mcp-server" => CuratedListing {
            brand: Some("mongodb"),
            title: Some("MongoDB"),
            ..base
        },
        "io.github.firebase/firebase-mcp" => CuratedListing {
            brand: Some("firebase"),
            title: Some("Firebase"),
            ..base
        },
        "io.github.firecrawl/firecrawl-mcp-server" => CuratedListing {
            bearer_auth: true,
            ..base
        },
        "io.github.brave/brave-search-mcp-server" => CuratedListing {
            title: Some("Brave Search"),
            ..base
        },
        "io.github.tavily-ai/tavily-mcp" => CuratedListing {
            title: Some("Tavily"),
            ..base
        },
        "com.monday/monday.com" => CuratedListing {
            title: Some("monday.com"),
            signs_in: true,
            ..base
        },
        "io.github.yuque/yuque-mcp" => CuratedListing {
            title: Some("Yuque"),
            ..base
        },
        "com.wix/mcp" => CuratedListing {
            title: Some("Wix"),
            ..base
        },
        "io.github.mapbox/mcp-server" => CuratedListing {
            title: Some("Mapbox"),
            ..base
        },
        _ => return None,
    })
}

fn curated_spec_override(id: &str) -> Option<McpServerSpec> {
    match id {
        FIGMA_MCP_ID => Some(McpServerSpec::Http {
            transport: "streamable-http".to_owned(),
            url: FIGMA_LOCAL_MCP_URL.to_owned(),
            headers: Vec::new(),
            oauth_flow: None,
        }),
        EXA_MCP_ID => Some(McpServerSpec::Http {
            transport: "streamable-http".to_owned(),
            url: EXA_OAUTH_MCP_URL.to_owned(),
            headers: Vec::new(),
            oauth_flow: Some("browser".to_owned()),
        }),
        _ => None,
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ParsedCatalogServer {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) publisher: String,
    pub(crate) official: bool,
    pub(crate) description: String,
    pub(crate) version: String,
    pub(crate) updated: Option<String>,
    pub(crate) repository: Option<String>,
    pub(crate) website: Option<String>,
    pub(crate) brand: Option<String>,
    pub(crate) spec: McpServerSpec,
}

pub(crate) struct LoadedMcpCatalog {
    pub(crate) wire: Value,
    pub(crate) servers_by_id: HashMap<String, ParsedCatalogServer>,
    pub(crate) is_fresh: bool,
}

/// Loads cached MCP catalog from `<profile>/state/market-catalog.json` (`version: 1`)
/// and projects exact `WireCatalogData` matching `live-market.ts`.
pub(crate) fn load_mcp_catalog_cache(
    profile: &Path,
    now_ms: i64,
) -> Result<LoadedMcpCatalog, &'static str> {
    let Some(file) = load_mcp_catalog_file(profile)? else {
        return Ok(LoadedMcpCatalog {
            wire: json!({
                "sections": [],
                "fetchedAt": Value::Null,
                "stale": false,
                "hasError": false,
            }),
            servers_by_id: HashMap::new(),
            is_fresh: false,
        });
    };

    let mut parsed_map: HashMap<String, ParsedCatalogServer> = HashMap::new();
    for (id, entry) in &file.entries {
        let listing = curated_listing(id);
        if let Some(srv) = parse_registry_catalog_server(entry, listing)
            && srv.id == *id
        {
            parsed_map.insert(id.clone(), srv);
        }
    }

    let mut sections_json = Vec::new();
    let mut has_items = false;
    for section in CURATED_SECTIONS {
        let mut items = Vec::new();
        for &id in section.ids {
            if let Some(srv) = parsed_map.get(id)
                && let Some(wire) = project_wire_catalog_server(srv)
            {
                items.push(wire);
                has_items = true;
            }
        }
        if !items.is_empty() || file.fetched_at.is_some() {
            sections_json.push(json!({
                "id": section.id,
                "items": items,
            }));
        }
    }

    let all_curated: HashSet<&str> = CURATED_SECTIONS
        .iter()
        .flat_map(|s| s.ids.iter().copied())
        .collect();
    let missing_curated = if let Some(ref ids) = file.ids {
        let known: HashSet<&str> = ids.iter().map(String::as_str).collect();
        all_curated.iter().copied().any(|id| !known.contains(id))
    } else {
        all_curated
            .iter()
            .copied()
            .any(|id| !file.entries.contains_key(id))
    };

    let stale = match file.fetched_at {
        None => true,
        Some(at) => now_ms.saturating_sub(at) >= MARKET_KEPT_CATALOG_MS || missing_curated,
    };
    let is_fresh = file.fetched_at.is_some() && !stale && has_items;

    Ok(LoadedMcpCatalog {
        wire: json!({
            "sections": sections_json,
            "fetchedAt": file.fetched_at.filter(|&t| t >= 0),
            "stale": file.fetched_at.is_some() && stale,
            "hasError": false,
        }),
        servers_by_id: parsed_map,
        is_fresh,
    })
}

fn project_wire_catalog_server(srv: &ParsedCatalogServer) -> Option<Value> {
    if !is_safe_mcp_id(&srv.id) {
        return None;
    }
    let inputs = srv.spec.inputs();
    let title_clean = sanitize_market_text(&srv.title, MAX_TITLE_CHARS);
    let title = if title_clean.is_empty() {
        srv.id.clone()
    } else {
        title_clean
    };
    let pub_clean = sanitize_market_text(&srv.publisher, 80);
    let publisher = if pub_clean.is_empty() {
        "MCP Registry".to_owned()
    } else {
        pub_clean
    };
    Some(json!({
        "id": srv.id,
        "title": title,
        "publisher": publisher,
        "official": srv.official,
        "description": sanitize_market_text(&srv.description, MAX_DESC_CHARS),
        "version": safe_token_label(&srv.version, 48).unwrap_or_default(),
        "updated": srv.updated.as_deref().and_then(safe_date_string),
        "brand": srv.brand.as_deref().and_then(|b| safe_token_label(b, 40)),
        "transport": srv.spec.wire_transport(),
        "requiresAuth": srv.spec.has_oauth(),
        "requiredInputsCount": inputs.iter().filter(|i| i.required).count(),
        "hasSecretInputs": inputs.iter().any(|i| i.secret),
    }))
}

fn parse_registry_catalog_server(
    entry: &Value,
    listing: Option<CuratedListing>,
) -> Option<ParsedCatalogServer> {
    let entry_obj = entry.as_object()?;
    let server = entry_obj.get("server")?.as_object()?;
    let name = server.get("name")?.as_str()?;
    let version = server.get("version")?.as_str()?;
    if name.is_empty() || name.len() > 200 || !is_registry_name(name) {
        return None;
    }
    if version.is_empty() || version.len() > 100 {
        return None;
    }
    let meta = entry_obj
        .get("_meta")
        .and_then(|m| m.get(REGISTRY_STATUS_KEY))
        .and_then(Value::as_object);
    if let Some(status) = meta.and_then(|m| m.get("status")).and_then(Value::as_str)
        && status != "active"
    {
        return None;
    }

    let mut spec = curated_spec_override(name).or_else(|| {
        let remotes = server.get("remotes").and_then(Value::as_array)?;
        parse_remote_spec(remotes, listing)
    });
    if spec.is_none()
        && let Some(pkgs) = server.get("packages").and_then(Value::as_array)
    {
        for pkg in pkgs {
            if let Some(p) = parse_package_spec(name, pkg, listing) {
                spec = Some(p);
                break;
            }
        }
    }
    let spec = spec?;

    let repository = server
        .get("repository")
        .and_then(|r| r.get("url"))
        .and_then(Value::as_str)
        .filter(|u| is_https_url(u))
        .map(ToOwned::to_owned);
    let website = server
        .get("websiteUrl")
        .and_then(Value::as_str)
        .filter(|u| is_https_url(u))
        .map(ToOwned::to_owned);

    let own_title = server
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let fallback_slug = name.split('/').nth(1).unwrap_or(name);
    let title = own_title
        .or(listing.and_then(|l| l.title))
        .unwrap_or(fallback_slug)
        .chars()
        .take(200)
        .collect::<String>();

    let description = listing
        .and_then(|l| l.description)
        .or_else(|| {
            server
                .get("description")
                .and_then(Value::as_str)
                .map(str::trim)
        })
        .unwrap_or("")
        .to_owned();

    let updated = meta
        .and_then(|m| m.get("updatedAt"))
        .and_then(Value::as_str)
        .and_then(safe_date_string);

    Some(ParsedCatalogServer {
        id: name.to_owned(),
        title,
        publisher: infer_registry_publisher(name, repository.as_deref()),
        official: listing.is_some_and(|l| l.official),
        description,
        version: version.to_owned(),
        updated,
        repository,
        website,
        brand: listing.and_then(|l| l.brand).map(ToOwned::to_owned),
        spec,
    })
}

fn is_registry_name(s: &str) -> bool {
    let Some((ns, slug)) = s.split_once('/') else {
        return false;
    };
    !slug.contains('/')
        && !ns.is_empty()
        && !slug.is_empty()
        && ns
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
        && slug
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn is_https_url(s: &str) -> bool {
    s.len() <= 2_048 && s.starts_with("https://") && !has_forbidden_chars(s)
}

fn infer_registry_publisher(name: &str, repository: Option<&str>) -> String {
    if let Some(rest) = name.strip_prefix("io.github.")
        && let Some((owner, _)) = rest.split_once('/')
        && !owner.is_empty()
    {
        return owner.to_owned();
    }
    if let Some(repo) = repository {
        for prefix in ["https://github.com/", "https://gitlab.com/"] {
            if let Some(rest) = repo.strip_prefix(prefix)
                && let Some((owner, _)) = rest.split_once('/')
                && !owner.is_empty()
            {
                return owner.to_owned();
            }
        }
    }
    let ns = name.split('/').next().unwrap_or(name);
    let mut parts: Vec<&str> = ns.split('.').collect();
    parts.reverse();
    if parts.len() >= 2 {
        format!("{}.{}", parts[parts.len() - 2], parts[parts.len() - 1])
    } else {
        parts.join(".")
    }
}

fn parse_remote_spec(remotes: &[Value], listing: Option<CuratedListing>) -> Option<McpServerSpec> {
    for transport in ["streamable-http", "sse"] {
        for remote in remotes {
            let Some(obj) = remote.as_object() else {
                continue;
            };
            if obj.get("type").and_then(Value::as_str) != Some(transport) {
                continue;
            }
            let Some(url) = obj.get("url").and_then(Value::as_str) else {
                continue;
            };
            if !is_https_url(url) || url.contains('{') {
                continue;
            }
            let raw_headers = obj
                .get("headers")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let Some(mut headers) = parse_spec_values(raw_headers, true, listing) else {
                continue;
            };
            if listing.is_some_and(|l| l.signs_in) {
                headers.retain(|h| !h.input);
            }
            let host = url_hostname(url).unwrap_or("");
            let is_device = host.eq_ignore_ascii_case("api.githubcopilot.com");
            let oauth_flow = if is_device {
                headers.retain(|h| !(h.input && h.name.eq_ignore_ascii_case("authorization")));
                Some("device".to_owned())
            } else if headers.iter().any(|h| h.input && h.secret) {
                None
            } else {
                Some("browser".to_owned())
            };
            return Some(McpServerSpec::Http {
                transport: transport.to_owned(),
                url: url.to_owned(),
                headers,
                oauth_flow,
            });
        }
    }
    None
}

fn parse_package_spec(
    server_id: &str,
    pkg: &Value,
    listing: Option<CuratedListing>,
) -> Option<McpServerSpec> {
    let obj = pkg.as_object()?;
    if obj
        .get("transport")
        .and_then(|t| t.get("type"))
        .and_then(Value::as_str)
        != Some("stdio")
    {
        return None;
    }
    let identifier = obj.get("identifier").and_then(Value::as_str)?;
    if identifier.is_empty()
        || identifier.chars().any(char::is_whitespace)
        || identifier.starts_with('-')
    {
        return None;
    }
    let version = obj.get("version").and_then(Value::as_str);
    let kind = obj.get("registryType").and_then(Value::as_str)?;
    let raw_env = obj
        .get("environmentVariables")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let mut env = parse_spec_values(raw_env, false, listing)?;
    if server_id == "ai.perplexity/mcp-server"
        && !env.iter().any(|v| v.name == "PERPLEXITY_API_KEY")
    {
        env.push(McpSpecValue {
            name: "PERPLEXITY_API_KEY".to_owned(),
            input: true,
            value: None,
            secret: true,
            required: true,
            description: Some("https://console.perplexity.ai".to_owned()),
            prefix: None,
        });
    }
    if env.len() > MAX_VALUES {
        return None;
    }
    let (command, args) = match kind {
        "npm" => {
            let ver = version.filter(|v| !v.is_empty() && !v.chars().any(char::is_whitespace))?;
            (
                "npx".to_owned(),
                vec!["-y".to_owned(), format!("{identifier}@{ver}")],
            )
        }
        "pypi" => {
            let ver = version.filter(|v| !v.is_empty() && !v.chars().any(char::is_whitespace))?;
            ("uvx".to_owned(), vec![format!("{identifier}=={ver}")])
        }
        "oci" => {
            let tagged = match version {
                Some(v)
                    if !v.is_empty() && !identifier.contains(':') && !identifier.contains('@') =>
                {
                    format!("{identifier}:{v}")
                }
                _ => identifier.to_owned(),
            };
            let mut a = vec!["run".to_owned(), "-i".to_owned(), "--rm".to_owned()];
            for v in &env {
                a.push("-e".to_owned());
                a.push(v.name.clone());
            }
            a.push(tagged);
            ("docker".to_owned(), a)
        }
        _ => return None,
    };
    if args.len() > MAX_ARGS || args.iter().any(|a| a.len() > MAX_TEXT) {
        return None;
    }
    Some(McpServerSpec::Stdio {
        runtime: None,
        command,
        args,
        env,
    })
}

fn parse_spec_values(
    items: &[Value],
    is_header: bool,
    listing: Option<CuratedListing>,
) -> Option<Vec<McpSpecValue>> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for item in items {
        let obj = item.as_object()?;
        let name = obj.get("name").and_then(Value::as_str)?;
        if name.is_empty() || name.len() > 128 || !seen.insert(name.to_owned()) {
            return None;
        }
        let valid_name = if is_header {
            name.bytes().all(|b| {
                b.is_ascii_alphanumeric()
                    || matches!(
                        b,
                        b'!' | b'#'
                            | b'$'
                            | b'%'
                            | b'&'
                            | b'\''
                            | b'*'
                            | b'+'
                            | b'-'
                            | b'.'
                            | b'^'
                            | b'_'
                            | b'`'
                            | b'|'
                            | b'~'
                    )
            })
        } else {
            let b = name.as_bytes();
            (b[0].is_ascii_alphabetic() || b[0] == b'_')
                && b.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'_')
        };
        if !valid_name {
            return None;
        }
        let is_secret = obj.get("isSecret").and_then(Value::as_bool) == Some(true);
        let is_required = obj.get("isRequired").and_then(Value::as_bool) == Some(true);
        let desc = obj
            .get("description")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(1_000).collect::<String>());
        let prefix = if listing.is_some_and(|l| l.bearer_auth) && name == "Authorization" {
            Some("Bearer ".to_owned())
        } else {
            None
        };
        if let Some(given) = obj.get("value").and_then(Value::as_str) {
            if !given.contains('{') {
                if given.len() > MAX_TEXT || given.contains(['\r', '\n', '\0']) {
                    return None;
                }
                out.push(McpSpecValue {
                    name: name.to_owned(),
                    input: false,
                    value: Some(given.to_owned()),
                    secret: false,
                    required: false,
                    description: None,
                    prefix: None,
                });
                continue;
            }
            // Template like `Bearer {token}` -> input with prefix before `{`.
            let before = given.split('{').next().unwrap_or("");
            out.push(McpSpecValue {
                name: name.to_owned(),
                input: true,
                value: None,
                secret: is_secret,
                required: is_required,
                description: desc,
                prefix: if before.is_empty() {
                    prefix
                } else {
                    Some(before.to_owned())
                },
            });
            continue;
        }
        if !is_secret
            && let Some(def) = obj.get("default").and_then(Value::as_str)
            && def.len() <= MAX_TEXT
            && !def.contains(['\r', '\n', '\0'])
        {
            out.push(McpSpecValue {
                name: name.to_owned(),
                input: false,
                value: Some(def.to_owned()),
                secret: false,
                required: false,
                description: None,
                prefix: None,
            });
            continue;
        }
        out.push(McpSpecValue {
            name: name.to_owned(),
            input: true,
            value: None,
            secret: is_secret,
            required: is_required,
            description: desc,
            prefix,
        });
    }
    if out.len() > MAX_VALUES {
        return None;
    }
    Some(out)
}

// ---------------------------------------------------------------------------
// Cached skills catalog overview (`state/market-skills.json`)
// ---------------------------------------------------------------------------

pub(crate) struct LoadedSkillsCatalogOverview {
    pub(crate) catalog: Vec<Value>,
    pub(crate) repositories: Vec<Value>,
    pub(crate) stale: bool,
    pub(crate) is_fresh: bool,
}

pub(crate) fn load_skills_catalog_overview(
    profile: &Path,
    now_ms: i64,
) -> Result<LoadedSkillsCatalogOverview, &'static str> {
    let file = load_skills_catalog_file(profile)?;
    if file.is_none() {
        return Ok(LoadedSkillsCatalogOverview {
            catalog: Vec::new(),
            repositories: Vec::new(),
            stale: false,
            is_fresh: false,
        });
    }
    let repos_map = file.unwrap_or_default();

    let mut catalog = Vec::new();
    let mut repositories = Vec::new();
    let mut any_stale = false;
    let mut any_read = false;

    for meta in SKILL_REPOSITORIES {
        let repo_id = format!("{}/{}", meta.owner, meta.repo);
        let entry = repos_map.get(&repo_id);
        let read = entry.is_some_and(|e| e.fetched_at.is_some());
        let repo_stale = match entry.and_then(|e| e.fetched_at) {
            None => true,
            Some(at) => now_ms.saturating_sub(at) >= MARKET_KEPT_SKILLS_MS,
        };
        if read {
            any_read = true;
        }
        if repo_stale || !read {
            any_stale = true;
        }
        let pub_raw = format_catalog_publisher(meta.publisher);
        let publisher = if pub_raw.is_empty() {
            meta.publisher.to_owned()
        } else {
            pub_raw
        };
        repositories.push(json!({
            "id": repo_id,
            "publisher": sanitize_market_text(&publisher, 80),
            "trust": meta.trust,
            "category": meta.category,
            "read": read,
            "hasError": false,
            "stale": repo_stale,
        }));

        if let Some(copy) = entry {
            for skill in &copy.skills {
                let Some(id) = safe_token_label(&skill.id, MAX_ID_CHARS) else {
                    continue;
                };
                let Some(name) = safe_token_label(&skill.name, 80) else {
                    continue;
                };
                let title_clean = sanitize_market_text(&display_title(&name), MAX_TITLE_CHARS);
                let title = if title_clean.is_empty() {
                    name.clone()
                } else {
                    title_clean
                };
                let cat = infer_skill_category(&name, &skill.description, meta.category);
                catalog.push(json!({
                    "id": id,
                    "name": name,
                    "title": title,
                    "description": sanitize_market_text(&skill.description, MAX_DESC_CHARS),
                    "publisher": sanitize_market_text(&publisher, 80),
                    "official": meta.trust == "official",
                    "trust": meta.trust,
                    "category": cat,
                    "version": skill.commit.as_deref().and_then(|c| safe_token_label(c, 48)),
                    "license": skill.license.as_deref().and_then(|l| safe_token_label(l, 48)),
                    "allowedToolsCount": skill.allowed_tools.len(),
                }));
            }
        }
    }

    let is_fresh = any_read && !any_stale;
    Ok(LoadedSkillsCatalogOverview {
        catalog,
        repositories,
        stale: any_read && any_stale,
        is_fresh,
    })
}

// ---------------------------------------------------------------------------
// Real profile workflow cards (`crate::desktop::workflows::service`)
// ---------------------------------------------------------------------------

/// Projects community-origin workflows installed in the real profile into exact
/// `WireCommunityItem[]` workflow cards (`kind: "workflow"`). Never fabricates
/// synthetic listing IDs for purely local workflows.
pub(crate) fn load_profile_workflow_cards(
    profile: &Path,
    settings: &MarketSettings,
) -> Result<Vec<Value>, &'static str> {
    if !settings.cloud_enabled {
        return Ok(Vec::new());
    }
    let raw_val = Value::Object(settings.raw_obj.clone());
    let listed = match crate::desktop::workflows::service(
        profile,
        &raw_val,
        "workflows",
        &json!({ "action": "list" }),
    ) {
        Ok(v) => v,
        Err(_) => return Ok(Vec::new()),
    };

    let Some(workflows) = listed.get("workflows").and_then(Value::as_array) else {
        return Ok(Vec::new());
    };

    let mut cards = Vec::new();
    let mut seen_ids = HashSet::new();
    for wf in workflows {
        let Some(obj) = wf.as_object() else {
            continue;
        };
        if obj.get("originKind").and_then(Value::as_str) != Some("community") {
            continue;
        }
        let Some(listing_id) = obj.get("communityListingId").and_then(Value::as_str) else {
            continue;
        };
        if !is_valid_listing_id(listing_id) || !seen_ids.insert(listing_id.to_owned()) {
            continue;
        }
        let Some(wf_id) = obj.get("id").and_then(Value::as_str) else {
            continue;
        };
        let handle = obj
            .get("communityHandle")
            .and_then(Value::as_str)
            .filter(|h| is_valid_handle(h))
            .unwrap_or("community");
        let slug = safe_token_label(wf_id, 80).unwrap_or_else(|| listing_id.to_owned());
        let name_raw = obj.get("name").and_then(Value::as_str).unwrap_or(&slug);
        let name_clean = sanitize_market_text(name_raw, MAX_TITLE_CHARS);
        let name = if name_clean.is_empty() {
            slug.clone()
        } else {
            name_clean
        };
        let desc = obj
            .get("description")
            .and_then(Value::as_str)
            .map(|d| sanitize_market_text(d, MAX_DESC_CHARS))
            .unwrap_or_default();
        let version = obj
            .get("communityVersion")
            .and_then(Value::as_str)
            .and_then(|v| safe_token_label(v, 48));
        let steps_count = obj.get("stepCount").and_then(Value::as_u64).unwrap_or(0);
        let updated_ms = obj
            .get("changedAt")
            .and_then(Value::as_i64)
            .or_else(|| obj.get("addedAt").and_then(Value::as_i64));
        let updated_at = updated_ms.map(epoch_ms_to_iso_utc).unwrap_or_default();
        let official = handle == "kettu" || handle == "kettu-labs";

        cards.push(json!({
            "id": listing_id,
            "installedId": wf_id,
            "handle": handle,
            "slug": slug,
            "name": name,
            "description": desc,
            "kind": "workflow",
            "official": official,
            "version": version,
            "installs": Value::Null,
            "updatedAt": updated_at,
            "category": Value::Null,
            "tags": [],
            "runtimeTier": "declarative",
            "visibility": "public",
            "stepsCount": steps_count,
            "addsLabels": [],
        }));
    }
    Ok(cards)
}

// ---------------------------------------------------------------------------
// Installed MCP servers status & detail (`state/mcp-tools.json` + `settings.json`)
// ---------------------------------------------------------------------------

const DIFF_REVIEW_TTL_MS: i64 = 10 * 60_000;
const MAX_STAGED_REVIEWS: usize = 64;
const MAX_SCHEMA_PREVIEW_CHARS: usize = 16_384;

#[derive(Clone, Debug)]
struct StagedToolDiffReview {
    server_id: String,
    digest: String,
    pending_names: HashSet<String>,
    created_at: i64,
}

fn staged_diff_reviews() -> &'static Mutex<HashMap<String, StagedToolDiffReview>> {
    static REVIEWS: OnceLock<Mutex<HashMap<String, StagedToolDiffReview>>> = OnceLock::new();
    REVIEWS.get_or_init(|| Mutex::new(HashMap::new()))
}

struct ComputedToolDiff {
    guard: &'static str,
    added: Vec<String>,
    changed: Vec<String>,
    removed: Vec<String>,
    wire_diffs: Vec<Value>,
    truncated: bool,
    digest: String,
}

struct ComputedServerView {
    instances: Vec<Value>,
    wire_status: Value,
    wire_tools: Option<Vec<Value>>,
    diff: Option<ComputedToolDiff>,
}

fn stage_tool_diff_review(
    prefix: &str,
    server_id: &str,
    diff: &ComputedToolDiff,
) -> Result<String, &'static str> {
    let handle = random_hex_handle(prefix)?;
    let now = current_epoch_ms();
    let mut pending = HashSet::new();
    for name in diff.added.iter().chain(diff.changed.iter()) {
        pending.insert(name.clone());
    }
    let mut guard = staged_diff_reviews().lock().map_err(|_| "request_failed")?;
    guard.retain(|_, v| now.saturating_sub(v.created_at) < DIFF_REVIEW_TTL_MS);
    while guard.len() >= MAX_STAGED_REVIEWS {
        if let Some(oldest) = guard
            .iter()
            .min_by_key(|(_, v)| v.created_at)
            .map(|(k, _)| k.clone())
        {
            guard.remove(&oldest);
        } else {
            break;
        }
    }
    guard.insert(
        handle.clone(),
        StagedToolDiffReview {
            server_id: server_id.to_owned(),
            digest: diff.digest.clone(),
            pending_names: pending,
            created_at: now,
        },
    );
    Ok(handle)
}

/// Validates a staged one-shot `mcpdiff_` / `srvdiff_` review handle against live
/// `<profile>/state/mcp-tools.json` and promotes the accepted tools atomically.
pub(crate) fn accept_staged_mcp_tools(
    profile: &Path,
    settings: &MarketSettings,
    server_id: &str,
    handle: &str,
    names: &[String],
) -> Result<(), &'static str> {
    if settings.hosting_enabled {
        return Err("operation_restricted");
    }
    let server = settings
        .mcp_servers
        .iter()
        .find(|s| s.id == server_id)
        .ok_or("not_found")?;

    let staged = {
        let mut guard = staged_diff_reviews().lock().map_err(|_| "request_failed")?;
        guard.remove(handle)
    }
    .ok_or("not_found")?;

    let now = current_epoch_ms();
    if now.saturating_sub(staged.created_at) >= DIFF_REVIEW_TTL_MS {
        return Err("not_found");
    }
    if staged.server_id != server_id {
        return Err("conflict");
    }

    let mut deduped = Vec::new();
    let mut seen = HashSet::new();
    for raw_name in names {
        let exact = strict_tool_name(raw_name).ok_or("invalid_request")?;
        if !staged.pending_names.contains(exact) {
            return Err("invalid_request");
        }
        if seen.insert(exact.to_owned()) {
            deduped.push(exact.to_owned());
        }
    }
    if deduped.is_empty() {
        return Err("invalid_request");
    }

    let tools_state = load_mcp_tools_state(profile)?;
    let keys_summary = load_market_keys_summary(profile)?;
    let view = compute_server_view(
        profile,
        server,
        tools_state.get(server_id),
        &keys_summary,
        settings,
    );
    let Some(live_diff) = view.diff else {
        return Err("conflict");
    };
    if live_diff.digest != staged.digest {
        return Err("conflict");
    }

    accept_mcp_tools_in_state(profile, server_id, &deduped)
}

/// Computes `WireMcpServerStatus[]` for all installed MCP servers in
/// `settings.marketplace.mcp`.
pub(crate) fn project_mcp_server_statuses(
    profile: &Path,
    settings: &MarketSettings,
) -> Result<Vec<Value>, &'static str> {
    if settings.mcp_servers.len() != settings.mcp_server_ids.len() {
        return Err("request_failed");
    }
    let keys_summary = load_market_keys_summary(profile)?;
    let tools_state = load_mcp_tools_state(profile)?;
    let mut out = Vec::with_capacity(settings.mcp_servers.len());
    for server in &settings.mcp_servers {
        if !is_safe_mcp_id(&server.id) {
            continue;
        }
        let view = compute_server_view(
            profile,
            server,
            tools_state.get(&server.id),
            &keys_summary,
            settings,
        );
        out.push(view.wire_status);
    }
    Ok(out)
}

/// Computes a single server's projected wire status for top-level MCP lifecycle replies.
pub(crate) fn project_single_mcp_server_status(
    profile: &Path,
    settings: &MarketSettings,
    server_id: &str,
) -> Result<Option<Value>, &'static str> {
    let Some(server) = settings.mcp_servers.iter().find(|s| s.id == server_id) else {
        return Ok(None);
    };
    let keys_summary = load_market_keys_summary(profile)?;
    let tools_state = load_mcp_tools_state(profile)?;
    let view = compute_server_view(
        profile,
        server,
        tools_state.get(server_id),
        &keys_summary,
        settings,
    );
    Ok(Some(view.wire_status))
}

/// Searches cached MCP catalog entries locally by id, title, publisher, or description.
pub(crate) fn search_local_mcp_catalog(
    profile: &Path,
    query: &str,
    now_ms: i64,
) -> Result<Vec<Value>, &'static str> {
    let needle = query.trim().to_ascii_lowercase();
    let catalog = load_mcp_catalog_cache(profile, now_ms)?;
    let mut matches = Vec::new();
    for item in catalog.servers_by_id.values() {
        let hay = format!(
            "{} {} {} {}",
            item.id, item.title, item.publisher, item.description
        )
        .to_ascii_lowercase();
        if !hay.contains(&needle) {
            continue;
        }
        let inputs = item.spec.inputs();
        matches.push(json!({
            "id": item.id,
            "title": sanitize_plain_text(&item.title, MAX_TITLE_CHARS),
            "publisher": sanitize_plain_text(&item.publisher, 80),
            "official": item.official,
            "description": sanitize_plain_text(&item.description, MAX_DESC_CHARS),
            "version": item.version,
            "updated": item.updated.as_deref().and_then(safe_date_string),
            "brand": item.brand,
            "transport": item.spec.wire_transport(),
            "requiresAuth": item.spec.has_oauth(),
            "requiredInputsCount": inputs.iter().filter(|i| i.required).count(),
            "hasSecretInputs": inputs.iter().any(|i| i.secret),
        }));
    }
    matches.sort_by(|a, b| {
        a["title"]
            .as_str()
            .unwrap_or("")
            .to_lowercase()
            .cmp(&b["title"].as_str().unwrap_or("").to_lowercase())
    });
    matches.truncate(60);
    Ok(matches)
}

/// Handles top-level `detail(kind="mcp", id)` directly from local settings,
/// vault key summary, and `state/mcp-tools.json` (staging `mcpdiff_` handles
/// when pending tool diffs exist).
pub(crate) fn handle_top_mcp_detail(
    profile: &Path,
    settings: &MarketSettings,
    server_id: &str,
) -> Result<Value, &'static str> {
    let Some(server) = settings.mcp_servers.iter().find(|s| s.id == server_id) else {
        return Ok(json!({
            "action": "detail",
            "kind": "mcp",
            "id": server_id,
            "missing": true,
            "detail": Value::Null,
        }));
    };
    let keys_summary = load_market_keys_summary(profile)?;
    let tools_state = load_mcp_tools_state(profile)?;
    let view = compute_server_view(
        profile,
        server,
        tools_state.get(server_id),
        &keys_summary,
        settings,
    );

    let (
        tool_guard,
        added_tools,
        changed_tools,
        removed_tools,
        tool_diffs,
        truncated,
        review_handle,
    ) = match view.diff {
        Some(ref d) => {
            let has_pending = !d.added.is_empty() || !d.changed.is_empty();
            let handle = if has_pending {
                Some(stage_tool_diff_review("mcpdiff", server_id, d)?)
            } else {
                None
            };
            (
                Value::String(d.guard.to_owned()),
                d.added.clone(),
                d.changed.clone(),
                d.removed.clone(),
                d.wire_diffs.clone(),
                d.truncated,
                handle,
            )
        }
        None => (
            Value::Null,
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            false,
            None,
        ),
    };

    Ok(json!({
        "action": "detail",
        "kind": "mcp",
        "id": server_id,
        "missing": false,
        "detail": {
            "kind": "mcp",
            "status": view.wire_status,
            "tools": view.wire_tools,
            "toolGuard": tool_guard,
            "addedTools": added_tools,
            "changedTools": changed_tools,
            "removedTools": removed_tools,
            "toolDiffs": tool_diffs,
            "toolDiffTruncated": truncated,
            "diffReviewHandle": review_handle,
            "instances": view.instances,
            "instancesError": false,
            "sessionState": Value::Null,
            "oauth": Value::Null,
        },
    }))
}

/// Handles `servers.detail` for installed servers, cached catalog servers, or
/// missing entries directly in Rust.
pub(crate) fn handle_servers_detail(
    profile: &Path,
    settings: &MarketSettings,
    server_id: &str,
    _refresh_catalog: bool,
) -> Result<Value, &'static str> {
    if server_id.starts_with("kettu:") && !settings.cloud_enabled {
        return Err("operation_restricted");
    }

    let now_ms = current_epoch_ms();
    let catalog = load_mcp_catalog_cache(profile, now_ms)?;
    let cat_item = catalog.servers_by_id.get(server_id);
    let installed = settings.mcp_servers.iter().find(|s| s.id == server_id);
    let (_, terminal_summary) = load_mcp_terminal_summary(profile)?;
    let project_handles = load_profile_project_handles(profile)?;
    let available_projects: Vec<Value> = project_handles
        .iter()
        .map(|(handle, name, _)| json!({ "handle": handle, "name": name }))
        .collect();
    let can_mutate = !settings.hosting_enabled;

    let Some(inst) = installed else {
        let available_agents: Vec<Value> = settings
            .agents
            .iter()
            .map(|a| {
                json!({
                    "id": a.id,
                    "name": a.name,
                    "carry": Value::Null,
                    "tokens": Value::Null,
                })
            })
            .collect();
        let Some(cat) = cat_item else {
            return Ok(json!({
                "action": "servers.detail",
                "kind": "missing",
                "serverId": server_id,
                "listingId": Value::Null,
                "title": sanitize_plain_text(server_id, MAX_TITLE_CHARS),
                "publisher": "",
                "official": false,
                "description": "",
                "version": Value::Null,
                "updated": Value::Null,
                "brand": Value::Null,
                "websiteHost": Value::Null,
                "repositoryHost": Value::Null,
                "spec": Value::Null,
                "installed": Value::Null,
                "status": Value::Null,
                "tools": Value::Null,
                "toolChanges": Value::Null,
                "instances": [],
                "sessionState": Value::Null,
                "oauth": Value::Null,
                "availableAgents": available_agents,
                "availableProjects": available_projects,
                "terminalSummary": terminal_summary,
                "hasBundle": false,
                "bundle": Value::Null,
                "canMutate": can_mutate,
            }));
        };
        let empty_keys: HashSet<&str> = HashSet::new();
        return Ok(json!({
            "action": "servers.detail",
            "kind": "catalog",
            "serverId": server_id,
            "listingId": Value::Null,
            "title": sanitize_plain_text(&cat.title, MAX_TITLE_CHARS),
            "publisher": sanitize_plain_text(&cat.publisher, 80),
            "official": cat.official,
            "description": sanitize_plain_text(&cat.description, 1_200),
            "version": (!cat.version.is_empty()).then_some(cat.version.as_str()),
            "updated": cat.updated.as_deref().and_then(safe_date_string),
            "brand": cat.brand,
            "websiteHost": cat.website.as_deref().and_then(url_hostname),
            "repositoryHost": cat.repository.as_deref().and_then(url_hostname),
            "spec": project_spec_summary(&cat.spec, false, &empty_keys),
            "installed": Value::Null,
            "status": Value::Null,
            "tools": Value::Null,
            "toolChanges": Value::Null,
            "instances": [],
            "sessionState": Value::Null,
            "oauth": Value::Null,
            "availableAgents": available_agents,
            "availableProjects": available_projects,
            "terminalSummary": terminal_summary,
            "hasBundle": false,
            "bundle": Value::Null,
            "canMutate": can_mutate,
        }));
    };

    let keys_summary = load_market_keys_summary(profile)?;
    let tools_state = load_mcp_tools_state(profile)?;
    let view = compute_server_view(
        profile,
        inst,
        tools_state.get(server_id),
        &keys_summary,
        settings,
    );

    let tool_changes_val = match view.diff {
        Some(ref d) => {
            let has_pending = !d.added.is_empty() || !d.changed.is_empty();
            let handle = if has_pending {
                Some(stage_tool_diff_review("srvdiff", server_id, d)?)
            } else {
                None
            };
            json!({
                "guard": d.guard,
                "added": d.added,
                "changed": d.changed,
                "removed": d.removed,
                "diffs": d.wire_diffs,
                "truncated": d.truncated,
                "diffReviewHandle": handle,
            })
        }
        None => Value::Null,
    };

    let recent_calls = query_mcp_calls(
        profile,
        server_id,
        false,
        now_ms.saturating_sub(RECENT_CALL_WINDOW_MS),
        "",
        1,
        now_ms,
    )?;
    let last_call = recent_calls.first();

    let from_plugin = inst.source == "plugin" || inst.id.starts_with("plugin:");
    let can_edit_endpoint = !from_plugin
        && (matches!(inst.spec, McpServerSpec::Stdio { .. })
            || (matches!(inst.spec, McpServerSpec::Http { .. }) && inst.source == "manual"));
    let can_uninstall = !from_plugin;

    let title = sanitize_plain_text(&inst.title, MAX_TITLE_CHARS);
    let publisher = cat_item
        .map(|c| sanitize_plain_text(&c.publisher, 80))
        .unwrap_or_else(|| {
            if inst.source == "manual" {
                "Manual".to_owned()
            } else {
                "MCP Registry".to_owned()
            }
        });
    let description = cat_item
        .map(|c| sanitize_plain_text(&c.description, 1_200))
        .unwrap_or_default();
    let version = inst.version.as_deref().or_else(|| {
        cat_item
            .map(|c| c.version.as_str())
            .filter(|v| !v.is_empty())
    });

    let agents_json = match &inst.agents {
        super::storage::SkillAgents::All => Value::String("all".to_owned()),
        super::storage::SkillAgents::List(list) => json!(list),
    };
    let cost_by_agent: HashMap<&str, (&str, u64)> = view
        .wire_status
        .get("agents")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|a| {
            let id = a.get("agentId")?.as_str()?;
            let carry = a.get("carry")?.as_str()?;
            let tokens = a.get("tokens")?.as_u64()?;
            Some((id, (carry, tokens)))
        })
        .collect();
    let available_agents: Vec<Value> = settings
        .agents
        .iter()
        .map(|a| {
            let cost = cost_by_agent.get(a.id.as_str()).copied();
            json!({
                "id": a.id,
                "name": a.name,
                "carry": cost.map(|(c, _)| c),
                "tokens": cost.map(|(_, t)| t),
            })
        })
        .collect();

    let declared_inputs: HashSet<&str> =
        inst.spec.inputs().iter().map(|i| i.name.as_str()).collect();
    let keys_set: Vec<String> = keys_summary
        .keys_set
        .get(&inst.id)
        .map(|names| {
            names
                .iter()
                .filter(|n| declared_inputs.contains(n.as_str()))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let keys_set_lookup: HashSet<&str> = keys_set.iter().map(String::as_str).collect();
    let selected_handles: Vec<String> = if inst.projects_mode == "all" {
        Vec::new()
    } else {
        inst.projects_paths
            .iter()
            .map(|p| deterministic_project_handle(p))
            .collect()
    };

    Ok(json!({
        "action": "servers.detail",
        "kind": "installed",
        "serverId": server_id,
        "listingId": Value::Null,
        "title": title,
        "publisher": publisher,
        "official": cat_item.is_some_and(|c| c.official),
        "description": description,
        "version": version,
        "updated": cat_item.and_then(|c| c.updated.as_deref()).and_then(safe_date_string),
        "brand": cat_item.and_then(|c| c.brand.as_deref()),
        "websiteHost": cat_item.and_then(|c| c.website.as_deref()).and_then(url_hostname),
        "repositoryHost": cat_item.and_then(|c| c.repository.as_deref()).and_then(url_hostname),
        "spec": project_spec_summary(&inst.spec, can_edit_endpoint, &keys_set_lookup),
        "installed": {
            "id": inst.id,
            "name": inst.name,
            "title": inst.title,
            "source": inst.source,
            "version": inst.version,
            "on": inst.on,
            "agents": agents_json,
            "run": {
                "mode": inst.run.mode,
                "idleMinutes": inst.run.idle_minutes,
                "startSeconds": inst.run.start_seconds,
            },
            "toolsOff": inst.tools_off,
            "projects": {
                "mode": inst.projects_mode,
                "selectedHandles": selected_handles,
            },
            "terminal": inst.terminal,
            "fromPlugin": from_plugin,
            "canEditEndpoint": can_edit_endpoint,
            "canUninstall": can_uninstall,
            "keysSet": keys_set,
            "updateVersion": Value::Null,
        },
        "status": {
            "runState": view.wire_status["runState"],
            "instances": view.wire_status["instances"],
            "toolsCount": view.wire_status["toolsCount"],
            "activeToolsCount": view.wire_status["activeToolsCount"],
            "connectionState": view.wire_status["connectionState"],
            "connectionAccount": Value::Null,
            "checkState": Value::Null,
            "checkReason": Value::Null,
            "pendingToolChanges": view.wire_status["pendingToolChanges"],
            "lastUsedAt": last_call.map(|c| c.at),
            "lastUsedAgentId": last_call.and_then(|c| c.agent_id.as_deref()),
        },
        "tools": view.wire_tools,
        "toolChanges": tool_changes_val,
        "instances": view.instances,
        "sessionState": Value::Null,
        "oauth": Value::Null,
        "availableAgents": available_agents,
        "availableProjects": available_projects,
        "terminalSummary": terminal_summary,
        "hasBundle": false,
        "bundle": Value::Null,
        "canMutate": can_mutate,
    }))
}

fn project_spec_summary(
    spec: &McpServerSpec,
    can_edit_endpoint: bool,
    keys_set: &HashSet<&str>,
) -> Value {
    let inputs: Vec<Value> = spec
        .inputs()
        .into_iter()
        .map(|input| {
            json!({
                "name": input.name,
                "label": sanitize_plain_text(&input.name, 120),
                "secret": input.secret,
                "required": input.required,
                "description": input.description.as_deref().map(|d| sanitize_plain_text(d, 280)).unwrap_or_default(),
                "prefix": input.prefix.as_deref().filter(|p| !p.is_empty()).map(|p| p.chars().take(64).collect::<String>()),
                "isSet": keys_set.contains(input.name.as_str()),
            })
        })
        .collect();

    match spec {
        McpServerSpec::Http {
            url,
            headers,
            oauth_flow,
            ..
        } => {
            let safe_url = scrub_url_credentials(url);
            let static_headers: Vec<Value> = if can_edit_endpoint {
                headers
                    .iter()
                    .filter(|h| !h.input)
                    .take(MAX_HEADERS)
                    .filter_map(|h| {
                        let val = h.value.as_deref()?;
                        Some(json!({ "name": h.name, "value": val }))
                    })
                    .collect()
            } else {
                Vec::new()
            };
            json!({
                "type": "http",
                "transport": spec.wire_transport(),
                "runsPreview": safe_url,
                "commandLine": Value::Null,
                "url": safe_url,
                "staticHeaders": static_headers,
                "hasOAuth": oauth_flow.is_some(),
                "oauthFlow": oauth_flow,
                "inputs": inputs,
            })
        }
        McpServerSpec::Stdio { command, args, .. } => {
            let mut parts = Vec::with_capacity(1 + args.len());
            parts.push(command.as_str());
            for a in args {
                parts.push(a.as_str());
            }
            let cmd_line = parts.join(" ");
            let runs_preview = sanitize_plain_text(&cmd_line, MAX_COMMAND_LINE_CHARS);
            json!({
                "type": "stdio",
                "transport": spec.wire_transport(),
                "runsPreview": runs_preview,
                "commandLine": cmd_line,
                "url": Value::Null,
                "staticHeaders": [],
                "hasOAuth": false,
                "oauthFlow": Value::Null,
                "inputs": inputs,
            })
        }
    }
}

fn compute_server_view(
    profile: &Path,
    server: &StoredMcpServer,
    tools_entry: Option<&McpToolsServerEntry>,
    keys_summary: &MarketKeysSummary,
    settings: &MarketSettings,
) -> ComputedServerView {
    let guard = tool_guard_for(server);
    let (diff, wire_tools, tools_count, active_tools_count, pending_changes, tool_bytes_by_flag) =
        if let Some(entry) = tools_entry {
            let (added, changed, removed) = summarize_tool_changes(entry);
            let pending = added.len() + changed.len();
            let diff_opt = if pending > 0 || !removed.is_empty() {
                let (wire_diffs, truncated, digest) =
                    build_wire_tool_diffs(entry, &added, &changed, &removed);
                Some(ComputedToolDiff {
                    guard,
                    added: added.clone(),
                    changed: changed.clone(),
                    removed,
                    wire_diffs,
                    truncated,
                    digest,
                })
            } else {
                None
            };

            let added_set: HashSet<&str> = added.iter().map(String::as_str).collect();
            let changed_set: HashSet<&str> = changed.iter().map(String::as_str).collect();
            let off_set: HashSet<&str> = server.tools_off.iter().map(String::as_str).collect();

            let mut wire_list = Vec::with_capacity(entry.latest.len());
            let mut active = 0usize;
            let mut active_bytes_sum = 0usize;
            let mut active_name_bytes_sum = 0usize;

            for (name, raw_def) in &entry.latest {
                let Some(valid_name) = strict_tool_name(name) else {
                    continue;
                };
                let summary = raw_def
                    .get("description")
                    .and_then(Value::as_str)
                    .map(first_sentence)
                    .unwrap_or_default();
                let def_bytes = serde_json::to_string(raw_def).map(|s| s.len()).unwrap_or(0);
                let off = off_set.contains(valid_name);
                let change = if added_set.contains(valid_name) {
                    Some("added")
                } else if changed_set.contains(valid_name) {
                    Some("changed")
                } else {
                    None
                };
                let held = change.is_some() && guard == "hold";
                if !off && !held {
                    active += 1;
                    active_bytes_sum += def_bytes;
                    active_name_bytes_sum += format!("mcp__{}__{valid_name}", server.name).len();
                }
                wire_list.push(json!({
                    "name": valid_name,
                    "summary": sanitize_market_text(&summary, 240),
                    "bytes": def_bytes as u64,
                    "tags": [],
                    "off": off,
                    "change": change,
                    "held": held,
                }));
            }
            let total = wire_list.len();
            (
                diff_opt,
                Some(wire_list),
                Some(total),
                Some(active),
                pending,
                Some((active_bytes_sum, active_name_bytes_sum)),
            )
        } else {
            (None, None, None, None, 0, None)
        };

    let by_agent = matches!(server.spec, McpServerSpec::Stdio { .. }) && server.run.mode == "agent";
    let oauth_connected = matches!(&server.spec,
        McpServerSpec::Http { url, oauth_flow: Some(_), .. }
        if keys_summary.oauth_servers.get(&server.id) == Some(url));
    let (run_state, connection_state) = if server.spec.has_oauth() {
        if oauth_connected {
            ("idle", Value::String("connected".to_owned()))
        } else {
            ("needs-sign-in", Value::String("disconnected".to_owned()))
        }
    } else if by_agent {
        ("by-agent", Value::Null)
    } else {
        ("idle", Value::Null)
    };
    let declared_inputs: HashSet<&str> = server
        .spec
        .inputs()
        .iter()
        .map(|i| i.name.as_str())
        .collect();
    let keys_set_count = keys_summary
        .keys_set
        .get(&server.id)
        .map(|names| {
            names
                .iter()
                .filter(|n| declared_inputs.contains(n.as_str()))
                .count()
        })
        .unwrap_or(0);

    let agents: Vec<Value> = settings
        .agents
        .iter()
        .filter(|a| is_real_agent(&a.id))
        .map(|a| {
            let carry = if harness_of(&a.id) == "claude-code" {
                "names"
            } else {
                "full"
            };
            let tokens = match tool_bytes_by_flag {
                None => 0u64,
                Some((full_bytes, name_bytes)) => {
                    let b = if carry == "names" {
                        name_bytes
                    } else {
                        full_bytes
                    };
                    b.div_ceil(4) as u64
                }
            };
            json!({
                "agentId": a.id,
                "carry": carry,
                "tokens": tokens,
            })
        })
        .collect();

    let instances = super::instances::list(profile, &server.id);
    let wire_status = json!({
        "serverId": server.id,
        "name": sanitize_market_text(&server.name, 80),
        "title": sanitize_market_text(&server.title, MAX_TITLE_CHARS),
        "runState": if instances.is_empty() { run_state } else { "running" },
        "instances": instances.len(),
        "toolsCount": tools_count,
        "activeToolsCount": active_tools_count,
        "connectionState": connection_state,
        "checkState": Value::Null,
        "checkReason": Value::Null,
        "pendingToolChanges": pending_changes,
        "keysSetCount": keys_set_count,
        "agents": agents,
    });

    ComputedServerView {
        instances,
        wire_status,
        wire_tools,
        diff,
    }
}

fn format_schema_preview(schema: Option<&Value>) -> (Option<String>, bool) {
    let Some(val) = schema else {
        return (None, false);
    };
    if val.is_null() {
        return (None, false);
    }
    let text = serde_json::to_string_pretty(&canonicalize_json(val)).unwrap_or_default();
    if text.len() <= MAX_SCHEMA_PREVIEW_CHARS {
        (Some(text), false)
    } else {
        let clipped: String = text.chars().take(MAX_SCHEMA_PREVIEW_CHARS).collect();
        (Some(clipped), true)
    }
}

fn build_wire_tool_diffs(
    entry: &McpToolsServerEntry,
    added: &[String],
    changed: &[String],
    removed: &[String],
) -> (Vec<Value>, bool, String) {
    let mut diffs = Vec::new();
    let mut any_truncated = false;
    let mut hasher = Sha256::new();

    for (kind, names) in [("added", added), ("changed", changed), ("removed", removed)] {
        for name in names {
            let Some(valid_name) = strict_tool_name(name) else {
                any_truncated = true;
                continue;
            };
            let before = entry.accepted.get(valid_name);
            let after = entry.latest.get(valid_name);
            let before_desc = before.map(|d| {
                sanitize_market_text(
                    d.get("description").and_then(Value::as_str).unwrap_or(""),
                    2_000,
                )
            });
            let after_desc = after.map(|d| {
                sanitize_market_text(
                    d.get("description").and_then(Value::as_str).unwrap_or(""),
                    2_000,
                )
            });
            let (before_schema, b_trunc) =
                format_schema_preview(before.and_then(|d| d.get("inputSchema")));
            let (after_schema, a_trunc) =
                format_schema_preview(after.and_then(|d| d.get("inputSchema")));
            let item_trunc = b_trunc || a_trunc;
            if item_trunc {
                any_truncated = true;
            }
            let desc_changed =
                before_desc.as_deref().unwrap_or("") != after_desc.as_deref().unwrap_or("");
            let schema_changed = before_schema != after_schema || item_trunc;

            hasher.update(kind.as_bytes());
            hasher.update(b"\0");
            hasher.update(valid_name.as_bytes());
            hasher.update(b"\0");
            if let Some(d) = before {
                hasher.update(tool_definition_digest(d));
            }
            hasher.update(b"\0");
            if let Some(d) = after {
                hasher.update(tool_definition_digest(d));
            }
            hasher.update(b"\n");

            diffs.push(json!({
                "name": valid_name,
                "kind": kind,
                "descriptionChanged": desc_changed,
                "beforeDescription": before_desc,
                "afterDescription": after_desc,
                "schemaChanged": schema_changed,
                "beforeSchema": before_schema,
                "afterSchema": after_schema,
                "truncated": item_trunc,
            }));
        }
    }

    let raw_digest = hasher.finalize();
    let mut digest = String::with_capacity(64);
    for b in raw_digest {
        use std::fmt::Write as _;
        let _ = write!(&mut digest, "{b:02x}");
    }
    (diffs, any_truncated, digest)
}

fn tool_guard_for(server: &StoredMcpServer) -> &'static str {
    if matches!(server.spec, McpServerSpec::Stdio { .. }) && server.run.mode == "agent" {
        return "by-agent";
    }
    let trusted =
        server.source == "registry" && is_registry_name(&server.id) && !server.imported_from;
    if trusted { "note" } else { "hold" }
}

fn summarize_tool_changes(entry: &McpToolsServerEntry) -> (Vec<String>, Vec<String>, Vec<String>) {
    let mut added = Vec::new();
    let mut changed = Vec::new();
    for (name, latest_def) in &entry.latest {
        match entry.accepted.get(name) {
            None => added.push(name.clone()),
            Some(acc_def) => {
                if tool_definition_digest(acc_def) != tool_definition_digest(latest_def) {
                    changed.push(name.clone());
                }
            }
        }
    }
    let mut removed = Vec::new();
    for name in entry.accepted.keys() {
        if !entry.latest.contains_key(name) {
            removed.push(name.clone());
        }
    }
    added.sort();
    changed.sort();
    removed.sort();
    (added, changed, removed)
}

fn tool_definition_digest(def: &Value) -> [u8; 32] {
    let desc = def.get("description").and_then(Value::as_str).unwrap_or("");
    let schema = def.get("inputSchema").unwrap_or(&Value::Null);
    let mut shape = Map::new();
    shape.insert("description".to_owned(), Value::String(desc.to_owned()));
    shape.insert("inputSchema".to_owned(), canonicalize_json(schema));
    let canonical = serde_json::to_string(&Value::Object(shape)).unwrap_or_default();
    let digest = Sha256::digest(canonical.as_bytes());
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

fn canonicalize_json(val: &Value) -> Value {
    match val {
        Value::Object(map) => {
            let mut sorted: BTreeMap<&String, Value> = BTreeMap::new();
            for (k, v) in map {
                sorted.insert(k, canonicalize_json(v));
            }
            let mut out = Map::new();
            for (k, v) in sorted {
                out.insert(k.clone(), v);
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(canonicalize_json).collect()),
        other => other.clone(),
    }
}

fn first_sentence(description: &str) -> String {
    let flat = description.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.is_empty() {
        return String::new();
    }
    let chars: Vec<(usize, char)> = flat.char_indices().collect();
    for (idx, &(pos, ch)) in chars.iter().enumerate() {
        let end = matches!(ch, '.' | '!' | '?' | '\u{3002}' | '\u{ff01}' | '\u{ff1f}')
            && chars
                .get(idx + 1)
                .is_none_or(|(_, next)| next.is_whitespace());
        if end {
            let slice = &flat[..pos + ch.len_utf8()];
            return clip_summary(slice, 240);
        }
    }
    clip_summary(&flat, 240)
}

fn clip_summary(text: &str, max_chars: usize) -> String {
    let mut iter = text.char_indices();
    if let Some((byte_idx, _)) = iter.nth(max_chars) {
        let mut s = text[..byte_idx].trim_end().to_owned();
        s.push('\u{2026}');
        s
    } else {
        text.to_owned()
    }
}

fn safe_date_string(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty()
        || trimmed.len() > 40
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'T' | b':' | b'.' | b'Z' | b'+' | b'-'))
    {
        return None;
    }
    Some(trimmed.to_owned())
}

fn url_hostname(url: &str) -> Option<&str> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host_port = authority.rsplit('@').next()?;
    let host = if host_port.starts_with('[') {
        host_port.split(']').next()?.strip_prefix('[')?
    } else {
        host_port.split(':').next()?
    };
    (!host.is_empty()).then_some(host)
}

fn epoch_ms_to_iso_utc(ms: i64) -> String {
    let secs = ms.div_euclid(1_000);
    let dt =
        time::OffsetDateTime::from_unix_timestamp(secs).unwrap_or(time::OffsetDateTime::UNIX_EPOCH);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        dt.year(),
        dt.month() as u8,
        dt.day(),
        dt.hour(),
        dt.minute(),
        dt.second()
    )
}

pub(crate) fn default_mcp_run(spec: &McpServerSpec) -> McpServerRun {
    McpServerRun {
        mode: "session".to_owned(),
        idle_minutes: 15,
        start_seconds: if matches!(spec, McpServerSpec::Http { .. }) {
            60
        } else {
            30
        },
    }
}
