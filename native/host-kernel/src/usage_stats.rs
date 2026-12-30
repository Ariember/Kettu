//! Native usage statistics engine: pricing catalog, model normalization, row deduplication,
//! cross-instance log directory canonicalization and discovery, ownership attribution,
//! local SQLite log readers (OpenCode, ZCode, Antigravity summaries), and the usage database.

mod agy;
mod agy_wire;
mod attribution;
mod db;
mod discovery;
mod locations;
mod pricing;
mod sqlite_readers;

pub use agy::*;
pub use agy_wire::{decode_agy_generation, decode_agy_parent_ids, decode_agy_step};
pub use attribution::{
    NativeAgentTokenParts, NativeDedupeDiffInput, NativeDedupeDiffOutput, NativeLogStateEntry,
    NativeProjectUsage, NativeResolveSourcesInput, NativeSourceStatsInput, NativeUsageTotal,
    usage_aggregate_totals, usage_compute_dedupe_diff, usage_merge_projects, usage_resolve_sources,
};
pub use db::{
    NativeBucketPage, NativeBucketQuery, NativeBucketRow, NativeClockRequest, NativeClockZone,
    NativeDayUsage, NativeDbLogEntry, NativeDbSummary, NativeDbSummaryFilter, NativeFileCursor,
    NativeFileCursorInput, NativeHarnessCursor, NativeHourUsage, NativeModelUsage,
    NativeProjectSummaryRow, NativeSettleResult, NativeSourceStats, NativeSummaryRequest,
    NativeUsageDb, NativeUsagePragmas, NativeUsageReclaimResult, NativeUsageRowInput,
    NativeUsageStatsRead, NativeUsageTotalsRead, UsageReadStatsTask, UsageReadTotalsTask,
    open_usage_db, usage_read_stats, usage_read_totals,
};
pub use discovery::{
    NativeAgyDiscoveredDb, NativeAgyDiscoveredTranscript, NativeAgyProductRoot,
    NativeAgyRootsInput, NativeAgySessionSource, NativeAgySourcesDiscoveryResult,
    NativeAgyStepInput, NativeAgyStepsBuildResult, NativeCodexDiscoveryResult,
    NativeCodexRolloutFile, NativeDiscoveredFile, NativeDiscoveredFilesResult,
    NativeGrokDiscoveredSession, NativeGrokDiscoveryResult, NativeTokenTotals,
    usage_build_antigravity_step_rows, usage_dedupe_antigravity_rows,
    usage_discover_antigravity_roots, usage_discover_antigravity_roots_sync,
    usage_discover_antigravity_sources, usage_discover_claude_logs, usage_discover_codex_rollouts,
    usage_discover_grok_sessions, usage_discover_pi_logs, usage_probe_antigravity_session_source,
};
pub use locations::{
    NativeDedupeResult, NativeReaderLocationInput, usage_canonical_location_key,
    usage_deduplicate_canonical_locations, usage_deduplicate_reader_locations,
};
pub use pricing::{
    NativeModelPrice, NativeModelTokensInput, NativeRecordedTurn, NativeRowCostEstimate,
    NativeRowCostInput, NativeTokenTotalsInput, NativeTurnModelUsage, NativeTurnUsage,
    usage_build_turn_usage, usage_canonical_model, usage_estimate_row_cost, usage_keeps_newer,
    usage_normalize_model, usage_parse_turn_entry_id, usage_price_for, usage_prices_as_of,
    usage_record_rows, usage_reprice_turn_usage, usage_resolve_zcode_input_tokens,
};
pub use sqlite_readers::{
    NativeAgyDescendant, NativeAgyDescendantsRequest, NativeAgyDescendantsResult,
    NativeAgyWorkspacesResult, NativeDbSessionBatch, NativeOpenCodeScanRequest,
    NativeOpenCodeScanResult, NativeOpenCodeSessionInfo, NativeOpenCodeSessionsResult,
    NativeSqliteChange, NativeZCodeScanRequest, NativeZCodeScanResult, NativeZCodeSessionGroup,
    NativeZCodeSessionsResult, usage_discover_antigravity_descendants,
    usage_list_opencode_sessions, usage_list_zcode_sessions, usage_read_antigravity_workspaces,
    usage_scan_opencode_sessions, usage_scan_zcode_sessions, usage_stat_sqlite_files,
};
