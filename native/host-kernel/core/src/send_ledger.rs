//! Per-Sends deduplication ledger: completed record store, in-flight claim lifecycle,
//! TTL and capacity pruning, scope cleanup, and persisted file serialization.

use std::borrow::Borrow;
use std::collections::HashMap;
use std::fmt;
use std::hash::{Hash, Hasher};

use serde::{Deserialize, Serialize, Serializer};
use serde_json::Value;

/// Persisted schema version for `sends.json`.
pub const SENDS_VERSION: u32 = 1;
/// Default retention window for completed send records (7 days in milliseconds).
pub const SENDS_KEPT_MS: f64 = 7.0 * 24.0 * 60.0 * 60_000.0;
/// Default maximum number of completed send records retained in oldest-first order.
pub const SENDS_KEPT_MAX: usize = 2_000;
/// Maximum UTF-16 code unit length accepted for `scope` and `id` when restoring persisted records.
pub const ID_CHARS: usize = 512;
/// JavaScript `Number.MAX_SAFE_INTEGER` (2^53 - 1).
pub const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

const COMPACT_MIN_DEAD: usize = 256;
const SHRINK_CAPACITY_THRESHOLD: usize = 4_096;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SendLedgerError {
    InvalidTimestamp,
    InvalidKeptMs,
    InvalidFlightId,
    FlightIdOverflow,
    SerializeFailed,
    InvalidPersistedData,
}

impl fmt::Display for SendLedgerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidTimestamp => f.write_str("Send ledger timestamp must be a finite number"),
            Self::InvalidKeptMs => {
                f.write_str("Send ledger TTL must be a non-negative finite number")
            }
            Self::InvalidFlightId => {
                f.write_str("Send ledger flight id must be a positive safe integer")
            }
            Self::FlightIdOverflow => {
                f.write_str("Send ledger flight id exceeded JavaScript safe integer range")
            }
            Self::SerializeFailed => f.write_str("Could not encode send ledger state"),
            Self::InvalidPersistedData => f.write_str("Send ledger persisted data is invalid"),
        }
    }
}

impl std::error::Error for SendLedgerError {}

fn serialize_js_number<S: Serializer>(
    value: &f64,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    if value.is_finite() && value.fract() == 0.0 && value.abs() <= MAX_SAFE_INTEGER as f64 {
        serializer.serialize_i64(*value as i64)
    } else {
        serializer.serialize_f64(*value)
    }
}

/// Persisted completed send entry, serialized in the exact `sends.json` wire shape.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SentRecord {
    pub scope: String,
    pub id: String,
    pub answer: Option<String>,
    #[serde(serialize_with = "serialize_js_number")]
    pub at: f64,
}

#[derive(Serialize)]
struct PersistedSendsFile<'a> {
    version: u32,
    sends: Vec<&'a SentRecord>,
}

/// Result of attempting to claim a `(scope, id)` send in `once()`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClaimOutcome {
    /// A non-expired completed record exists; `answer` may be `None` (JSON `null`).
    Completed { answer: Option<String> },
    /// Another call with the same `(scope, id)` is currently in flight.
    InFlight { flight_id: u64 },
    /// This caller claimed the key and owns `flight_id` until `complete()` or `fail()`.
    Claimed { flight_id: u64 },
}

/// Result of checking a `(scope, id)` send in `ran()` or `check()`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StatusOutcome {
    Completed,
    InFlight { flight_id: u64 },
    Missing,
}

/// Result of peeking a completed record for `onceFor()` `kept` checks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CompletedLookup {
    Found { answer: Option<String> },
    Missing,
}

trait KeyParts {
    fn key_parts(&self) -> (&str, &str);
}

impl PartialEq for dyn KeyParts + '_ {
    fn eq(&self, other: &Self) -> bool {
        self.key_parts() == other.key_parts()
    }
}

impl Eq for dyn KeyParts + '_ {}

impl Hash for dyn KeyParts + '_ {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.key_parts().hash(state);
    }
}

/// Composite `(scope, id)` key with zero delimiter aliasing.
#[derive(Clone, Debug)]
struct SendKey {
    scope: String,
    id: String,
}

impl KeyParts for SendKey {
    fn key_parts(&self) -> (&str, &str) {
        (&self.scope, &self.id)
    }
}

impl PartialEq for SendKey {
    fn eq(&self, other: &Self) -> bool {
        self.key_parts() == other.key_parts()
    }
}

impl Eq for SendKey {}

impl Hash for SendKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.key_parts().hash(state);
    }
}

impl<'a> Borrow<dyn KeyParts + 'a> for SendKey {
    fn borrow(&self) -> &(dyn KeyParts + 'a) {
        self
    }
}

struct BorrowedKey<'a>(&'a str, &'a str);

impl KeyParts for BorrowedKey<'_> {
    fn key_parts(&self) -> (&str, &str) {
        (self.0, self.1)
    }
}

fn within_id_chars(value: &str) -> bool {
    value.len() <= ID_CHARS || value.encode_utf16().count() <= ID_CHARS
}

fn is_valid_restored_record(record: &SentRecord) -> bool {
    record.at.is_finite() && within_id_chars(&record.scope) && within_id_chars(&record.id)
}

/// Insertion-ordered map of completed send records (oldest first) with O(1) lookup and head prune.
struct OrderedSent {
    slots: Vec<Option<SentRecord>>,
    index: HashMap<SendKey, usize>,
    head: usize,
    live: usize,
}

impl OrderedSent {
    fn new() -> Self {
        Self {
            slots: Vec::new(),
            index: HashMap::new(),
            head: 0,
            live: 0,
        }
    }

    fn len(&self) -> usize {
        self.live
    }

    fn get(&self, scope: &str, id: &str) -> Option<&SentRecord> {
        let lookup = BorrowedKey(scope, id);
        let &slot = self.index.get(&lookup as &dyn KeyParts)?;
        self.slots[slot].as_ref()
    }

    fn contains(&self, scope: &str, id: &str) -> bool {
        let lookup = BorrowedKey(scope, id);
        self.index.contains_key(&lookup as &dyn KeyParts)
    }

    /// Inserts or updates in place without moving an existing key, matching JS `Map.set` on load.
    fn insert_preserve_order(&mut self, record: SentRecord) {
        let lookup = BorrowedKey(&record.scope, &record.id);
        if let Some(&slot) = self.index.get(&lookup as &dyn KeyParts) {
            self.slots[slot] = Some(record);
            return;
        }
        let key = SendKey {
            scope: record.scope.clone(),
            id: record.id.clone(),
        };
        let slot = self.slots.len();
        self.slots.push(Some(record));
        self.index.insert(key, slot);
        self.live += 1;
    }

    /// Inserts at the newest (tail) position, replacing any prior slot for the same key.
    fn upsert_newest(&mut self, record: SentRecord) {
        let key = SendKey {
            scope: record.scope.clone(),
            id: record.id.clone(),
        };
        if let Some(old_slot) = self.index.remove(&key) {
            self.slots[old_slot] = None;
            self.live -= 1;
            self.advance_head();
        }
        let slot = self.slots.len();
        self.slots.push(Some(record));
        self.index.insert(key, slot);
        self.live += 1;
        self.maybe_compact();
    }

    fn remove(&mut self, scope: &str, id: &str) -> bool {
        let lookup = BorrowedKey(scope, id);
        let Some(slot) = self.index.remove(&lookup as &dyn KeyParts) else {
            return false;
        };
        self.slots[slot] = None;
        self.live -= 1;
        self.advance_head();
        self.maybe_compact();
        true
    }

    fn forget_scope(&mut self, scope: &str) -> bool {
        let mut changed = false;
        for slot in self.head..self.slots.len() {
            let Some(record) = self.slots[slot].as_ref() else {
                continue;
            };
            if record.scope != scope {
                continue;
            }
            if let Some(record) = self.slots[slot].take() {
                let lookup = BorrowedKey(&record.scope, &record.id);
                self.index.remove(&lookup as &dyn KeyParts);
                self.live -= 1;
                changed = true;
            }
        }
        if changed {
            self.advance_head();
            self.maybe_compact();
        }
        changed
    }

    fn prune(&mut self, now: f64, kept_ms: f64, kept_max: usize) -> usize {
        let oldest = now - kept_ms;
        let mut evicted = 0;
        while self.head < self.slots.len() {
            let Some(record) = self.slots[self.head].as_ref() else {
                self.head += 1;
                continue;
            };
            if record.at >= oldest && self.live <= kept_max {
                break;
            }
            if let Some(removed) = self.slots[self.head].take() {
                let lookup = BorrowedKey(&removed.scope, &removed.id);
                self.index.remove(&lookup as &dyn KeyParts);
                self.live -= 1;
                evicted += 1;
            }
            self.head += 1;
        }
        self.advance_head();
        self.maybe_compact();
        evicted
    }

    fn iter(&self) -> impl Iterator<Item = &SentRecord> {
        self.slots[self.head..].iter().flatten()
    }

    fn advance_head(&mut self) {
        while self.head < self.slots.len() && self.slots[self.head].is_none() {
            self.head += 1;
        }
    }

    fn maybe_compact(&mut self) {
        if self.live == 0 {
            self.slots.clear();
            self.head = 0;
            if self.slots.capacity() > SHRINK_CAPACITY_THRESHOLD {
                self.slots.shrink_to(SHRINK_CAPACITY_THRESHOLD);
            }
            return;
        }
        let dead = self.slots.len() - self.live;
        if dead < COMPACT_MIN_DEAD || dead < self.live {
            return;
        }
        let mut compacted = Vec::with_capacity(self.live);
        for record in self.slots.drain(self.head..).flatten() {
            let slot = compacted.len();
            let lookup = BorrowedKey(&record.scope, &record.id);
            if let Some(entry) = self.index.get_mut(&lookup as &dyn KeyParts) {
                *entry = slot;
            }
            compacted.push(Some(record));
        }
        self.slots = compacted;
        self.head = 0;
    }
}

/// Validates and parses a `sends.json` document from untrusted JSON text.
pub fn parse_persisted_json(raw: &str) -> Result<Vec<SentRecord>, SendLedgerError> {
    let value: Value =
        serde_json::from_str(raw).map_err(|_| SendLedgerError::InvalidPersistedData)?;
    let Some(obj) = value.as_object() else {
        return Err(SendLedgerError::InvalidPersistedData);
    };
    let Some(version) = obj.get("version").and_then(Value::as_u64) else {
        return Err(SendLedgerError::InvalidPersistedData);
    };
    if version != u64::from(SENDS_VERSION) {
        return Err(SendLedgerError::InvalidPersistedData);
    }
    let Some(list) = obj.get("sends").and_then(Value::as_array) else {
        return Err(SendLedgerError::InvalidPersistedData);
    };
    let mut out = Vec::with_capacity(list.len());
    for item in list {
        let Some(rec) = item.as_object() else {
            continue;
        };
        let Some(scope) = rec.get("scope").and_then(Value::as_str) else {
            continue;
        };
        let Some(id) = rec.get("id").and_then(Value::as_str) else {
            continue;
        };
        let answer = match rec.get("answer") {
            Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.clone()),
            _ => continue,
        };
        let Some(at) = rec.get("at").and_then(Value::as_f64) else {
            continue;
        };
        let candidate = SentRecord {
            scope: scope.to_owned(),
            id: id.to_owned(),
            answer,
            at,
        };
        if is_valid_restored_record(&candidate) {
            out.push(candidate);
        }
    }
    Ok(out)
}

/// Validates a JS numeric flight id into a non-zero safe integer.
pub fn parse_flight_id(flight_id: f64) -> Result<u64, SendLedgerError> {
    if !flight_id.is_finite()
        || flight_id.fract() != 0.0
        || !(1.0..=(MAX_SAFE_INTEGER as f64)).contains(&flight_id)
    {
        return Err(SendLedgerError::InvalidFlightId);
    }
    Ok(flight_id as u64)
}

/// Per-`Sends` deduplication and in-flight state machine.
pub struct SendLedger {
    kept_ms: f64,
    kept_max: usize,
    next_flight_id: u64,
    sent: OrderedSent,
    in_flight: HashMap<SendKey, u64>,
    flight_keys: HashMap<u64, SendKey>,
}

impl SendLedger {
    pub fn new(kept_ms: f64, kept_max: usize) -> Result<Self, SendLedgerError> {
        if !kept_ms.is_finite() || kept_ms < 0.0 {
            return Err(SendLedgerError::InvalidKeptMs);
        }
        Ok(Self {
            kept_ms,
            kept_max,
            next_flight_id: 1,
            sent: OrderedSent::new(),
            in_flight: HashMap::new(),
            flight_keys: HashMap::new(),
        })
    }

    pub fn with_defaults() -> Self {
        Self {
            kept_ms: SENDS_KEPT_MS,
            kept_max: SENDS_KEPT_MAX,
            next_flight_id: 1,
            sent: OrderedSent::new(),
            in_flight: HashMap::new(),
            flight_keys: HashMap::new(),
        }
    }

    pub fn completed_len(&self) -> usize {
        self.sent.len()
    }

    pub fn in_flight_len(&self) -> usize {
        self.flight_keys.len()
    }

    /// Merges restored records in order and prunes expired or over-cap entries.
    pub fn restore(
        &mut self,
        records: Vec<SentRecord>,
        now: f64,
    ) -> Result<usize, SendLedgerError> {
        validate_timestamp(now)?;
        for record in records {
            if is_valid_restored_record(&record) {
                self.sent.insert_preserve_order(record);
            }
        }
        self.sent.prune(now, self.kept_ms, self.kept_max);
        Ok(self.sent.len())
    }

    /// Prunes expired/over-cap entries, then returns an existing completed answer,
    /// an active in-flight handle, or claims a new flight id for `(scope, id)`.
    pub fn claim(
        &mut self,
        scope: String,
        id: String,
        now: f64,
    ) -> Result<ClaimOutcome, SendLedgerError> {
        validate_timestamp(now)?;
        self.sent.prune(now, self.kept_ms, self.kept_max);
        if let Some(record) = self.sent.get(&scope, &id) {
            return Ok(ClaimOutcome::Completed {
                answer: record.answer.clone(),
            });
        }
        let lookup = BorrowedKey(&scope, &id);
        if let Some(&flight_id) = self.in_flight.get(&lookup as &dyn KeyParts) {
            return Ok(ClaimOutcome::InFlight { flight_id });
        }
        if self.next_flight_id > MAX_SAFE_INTEGER {
            return Err(SendLedgerError::FlightIdOverflow);
        }
        let flight_id = self.next_flight_id;
        self.next_flight_id += 1;
        let key = SendKey { scope, id };
        self.in_flight.insert(key.clone(), flight_id);
        self.flight_keys.insert(flight_id, key);
        Ok(ClaimOutcome::Claimed { flight_id })
    }

    /// Completes an active flight, records its answer, and prunes. Idempotent for settled ids.
    pub fn complete(
        &mut self,
        flight_id: u64,
        answer: Option<String>,
        now: f64,
    ) -> Result<bool, SendLedgerError> {
        validate_timestamp(now)?;
        let Some(key) = self.flight_keys.remove(&flight_id) else {
            return Ok(false);
        };
        if self.in_flight.get(&key) == Some(&flight_id) {
            self.in_flight.remove(&key);
        }
        self.sent.upsert_newest(SentRecord {
            scope: key.scope,
            id: key.id,
            answer,
            at: now,
        });
        self.sent.prune(now, self.kept_ms, self.kept_max);
        Ok(true)
    }

    /// Releases an active flight after a failed send without recording completion. Idempotent.
    pub fn fail(&mut self, flight_id: u64) -> bool {
        let Some(key) = self.flight_keys.remove(&flight_id) else {
            return false;
        };
        if self.in_flight.get(&key) == Some(&flight_id) {
            self.in_flight.remove(&key);
        }
        true
    }

    /// Prunes expired/over-cap entries and reports whether `(scope, id)` is completed, in flight, or missing.
    pub fn status(
        &mut self,
        scope: &str,
        id: &str,
        now: f64,
    ) -> Result<StatusOutcome, SendLedgerError> {
        validate_timestamp(now)?;
        self.sent.prune(now, self.kept_ms, self.kept_max);
        if self.sent.contains(scope, id) {
            return Ok(StatusOutcome::Completed);
        }
        let lookup = BorrowedKey(scope, id);
        if let Some(&flight_id) = self.in_flight.get(&lookup as &dyn KeyParts) {
            return Ok(StatusOutcome::InFlight { flight_id });
        }
        Ok(StatusOutcome::Missing)
    }

    /// Looks up a completed record after pruning so `onceFor()` can check `kept(answer)`.
    pub fn get_completed(
        &mut self,
        scope: &str,
        id: &str,
        now: f64,
    ) -> Result<CompletedLookup, SendLedgerError> {
        validate_timestamp(now)?;
        self.sent.prune(now, self.kept_ms, self.kept_max);
        match self.sent.get(scope, id) {
            Some(record) => Ok(CompletedLookup::Found {
                answer: record.answer.clone(),
            }),
            None => Ok(CompletedLookup::Missing),
        }
    }

    /// Deletes a single completed record (used by `onceFor()` when `kept(answer)` returns false).
    pub fn delete_completed(&mut self, scope: &str, id: &str) -> bool {
        self.sent.remove(scope, id)
    }

    /// Deletes all completed records belonging to `scope`, leaving in-flight entries untouched.
    pub fn forget_scope(&mut self, scope: &str) -> bool {
        self.sent.forget_scope(scope)
    }

    /// Prunes expired and over-cap completed records at `now`, returning the eviction count.
    pub fn prune(&mut self, now: f64) -> Result<usize, SendLedgerError> {
        validate_timestamp(now)?;
        Ok(self.sent.prune(now, self.kept_ms, self.kept_max))
    }

    /// Serializes the persisted `sends.json` payload in exact oldest-first compact JSON format.
    pub fn export_json(&self) -> Result<String, SendLedgerError> {
        let payload = PersistedSendsFile {
            version: SENDS_VERSION,
            sends: self.sent.iter().collect(),
        };
        serde_json::to_string(&payload).map_err(|_| SendLedgerError::SerializeFailed)
    }
}

fn validate_timestamp(now: f64) -> Result<(), SendLedgerError> {
    if !now.is_finite() {
        return Err(SendLedgerError::InvalidTimestamp);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claim_in_flight_complete_and_idempotence() {
        let mut ledger = SendLedger::with_defaults();

        let ClaimOutcome::Claimed { flight_id } =
            ledger.claim("s1".into(), "r1".into(), 1_000.0).unwrap()
        else {
            panic!("expected Claimed");
        };
        assert_eq!(flight_id, 1);
        assert_eq!(ledger.in_flight_len(), 1);
        assert_eq!(ledger.completed_len(), 0);

        // Concurrent claim and status observe the same in-flight handle.
        assert_eq!(
            ledger.claim("s1".into(), "r1".into(), 1_001.0).unwrap(),
            ClaimOutcome::InFlight { flight_id: 1 }
        );
        assert_eq!(
            ledger.status("s1", "r1", 1_001.0).unwrap(),
            StatusOutcome::InFlight { flight_id: 1 }
        );

        // Completing stores the answer and clears in-flight state.
        assert!(
            ledger
                .complete(flight_id, Some("item-1".into()), 1_005.0)
                .unwrap()
        );
        assert_eq!(ledger.in_flight_len(), 0);
        assert_eq!(ledger.completed_len(), 1);

        // Repeat complete or fail on the settled flight id is a no-op.
        assert!(
            !ledger
                .complete(flight_id, Some("item-2".into()), 1_010.0)
                .unwrap()
        );
        assert!(!ledger.fail(flight_id));

        assert_eq!(
            ledger.claim("s1".into(), "r1".into(), 1_020.0).unwrap(),
            ClaimOutcome::Completed {
                answer: Some("item-1".into()),
            }
        );
        assert_eq!(
            ledger.status("s1", "r1", 1_020.0).unwrap(),
            StatusOutcome::Completed
        );
    }

    #[test]
    fn distinguishes_null_answer_empty_string_and_missing() {
        let mut ledger = SendLedger::with_defaults();

        assert_eq!(
            ledger.get_completed("s1", "null-id", 100.0).unwrap(),
            CompletedLookup::Missing
        );
        assert_eq!(
            ledger.get_completed("s1", "empty-id", 100.0).unwrap(),
            CompletedLookup::Missing
        );

        let ClaimOutcome::Claimed { flight_id: f1 } =
            ledger.claim("s1".into(), "null-id".into(), 100.0).unwrap()
        else {
            panic!("expected Claimed");
        };
        assert!(ledger.complete(f1, None, 100.0).unwrap());

        let ClaimOutcome::Claimed { flight_id: f2 } =
            ledger.claim("s1".into(), "empty-id".into(), 100.0).unwrap()
        else {
            panic!("expected Claimed");
        };
        assert!(ledger.complete(f2, Some(String::new()), 100.0).unwrap());

        assert_eq!(
            ledger.get_completed("s1", "null-id", 100.0).unwrap(),
            CompletedLookup::Found { answer: None }
        );
        assert_eq!(
            ledger.claim("s1".into(), "null-id".into(), 100.0).unwrap(),
            ClaimOutcome::Completed { answer: None }
        );
        assert_eq!(
            ledger.get_completed("s1", "empty-id", 100.0).unwrap(),
            CompletedLookup::Found {
                answer: Some(String::new()),
            }
        );
        assert_eq!(
            ledger.claim("s1".into(), "empty-id".into(), 100.0).unwrap(),
            ClaimOutcome::Completed {
                answer: Some(String::new()),
            }
        );
        assert_eq!(
            ledger.status("s1", "other", 100.0).unwrap(),
            StatusOutcome::Missing
        );
    }

    #[test]
    fn transient_failure_releases_key_for_retry_without_stale_flight_interference() {
        let mut ledger = SendLedger::with_defaults();

        let ClaimOutcome::Claimed { flight_id: f1 } =
            ledger.claim("s1".into(), "r1".into(), 10.0).unwrap()
        else {
            panic!("expected Claimed");
        };
        assert!(ledger.fail(f1));
        assert!(!ledger.fail(f1));
        assert_eq!(
            ledger.status("s1", "r1", 10.0).unwrap(),
            StatusOutcome::Missing
        );

        let ClaimOutcome::Claimed { flight_id: f2 } =
            ledger.claim("s1".into(), "r1".into(), 20.0).unwrap()
        else {
            panic!("expected Claimed");
        };
        assert_ne!(f1, f2);

        // Stale calls with f1 cannot affect active f2.
        assert!(!ledger.fail(f1));
        assert!(!ledger.complete(f1, Some("stale".into()), 25.0).unwrap());
        assert_eq!(
            ledger.status("s1", "r1", 25.0).unwrap(),
            StatusOutcome::InFlight { flight_id: f2 }
        );

        assert!(ledger.complete(f2, Some("ok".into()), 30.0).unwrap());
        assert_eq!(
            ledger.claim("s1".into(), "r1".into(), 30.0).unwrap(),
            ClaimOutcome::Completed {
                answer: Some("ok".into()),
            }
        );
    }

    #[test]
    fn prevents_key_aliasing_across_nul_boundaries() {
        let mut ledger = SendLedger::with_defaults();

        let ClaimOutcome::Claimed { flight_id: f1 } =
            ledger.claim("a\0b".into(), "c".into(), 1_000.0).unwrap()
        else {
            panic!("expected Claimed");
        };
        assert!(ledger.complete(f1, Some("first".into()), 1_000.0).unwrap());

        // Must NOT alias with ("a", "b\0c").
        assert_eq!(
            ledger.status("a", "b\0c", 1_000.0).unwrap(),
            StatusOutcome::Missing
        );
        let ClaimOutcome::Claimed { flight_id: f2 } =
            ledger.claim("a".into(), "b\0c".into(), 1_001.0).unwrap()
        else {
            panic!("expected Claimed");
        };
        assert!(ledger.complete(f2, Some("second".into()), 1_001.0).unwrap());

        assert_eq!(
            ledger.claim("a\0b".into(), "c".into(), 1_002.0).unwrap(),
            ClaimOutcome::Completed {
                answer: Some("first".into()),
            }
        );
        assert_eq!(
            ledger.claim("a".into(), "b\0c".into(), 1_002.0).unwrap(),
            ClaimOutcome::Completed {
                answer: Some("second".into()),
            }
        );

        // Forgetting scope "a" removes only ("a", "b\0c"), never ("a\0b", "c").
        assert!(ledger.forget_scope("a"));
        assert_eq!(
            ledger.status("a", "b\0c", 1_003.0).unwrap(),
            StatusOutcome::Missing
        );
        assert_eq!(
            ledger.status("a\0b", "c", 1_003.0).unwrap(),
            StatusOutcome::Completed
        );
    }

    #[test]
    fn enforces_ttl_boundary_and_oldest_first_cap_eviction() {
        let mut ledger = SendLedger::new(1_000.0, 3).unwrap();

        for i in 0..3 {
            let ClaimOutcome::Claimed { flight_id } = ledger
                .claim("s1".into(), format!("r{i}"), 1_000.0 + i as f64)
                .unwrap()
            else {
                panic!("expected Claimed");
            };
            assert!(
                ledger
                    .complete(flight_id, None, 1_000.0 + i as f64)
                    .unwrap()
            );
        }

        // Exact TTL boundary (record.at == now - kept_ms) stays kept.
        assert_eq!(
            ledger.status("s1", "r0", 2_000.0).unwrap(),
            StatusOutcome::Completed
        );
        // One millisecond past TTL evicts r0 while keeping r1 and r2.
        assert_eq!(
            ledger.status("s1", "r0", 2_001.0).unwrap(),
            StatusOutcome::Missing
        );
        assert_eq!(
            ledger.status("s1", "r1", 2_001.0).unwrap(),
            StatusOutcome::Completed
        );

        // Pushing past cap=3 evicts the oldest remaining entries first.
        for i in 3..5 {
            let ClaimOutcome::Claimed { flight_id } =
                ledger.claim("s1".into(), format!("r{i}"), 2_001.0).unwrap()
            else {
                panic!("expected Claimed");
            };
            assert!(ledger.complete(flight_id, None, 2_001.0).unwrap());
        }
        assert_eq!(ledger.completed_len(), 3);
        assert_eq!(
            ledger.status("s1", "r1", 2_001.0).unwrap(),
            StatusOutcome::Missing
        );
        assert_eq!(
            ledger.status("s1", "r2", 2_001.0).unwrap(),
            StatusOutcome::Completed
        );
        assert_eq!(
            ledger.status("s1", "r3", 2_001.0).unwrap(),
            StatusOutcome::Completed
        );
        assert_eq!(
            ledger.status("s1", "r4", 2_001.0).unwrap(),
            StatusOutcome::Completed
        );
    }

    #[test]
    fn persists_exact_shape_ordering_and_restores_safely() {
        let mut before = SendLedger::with_defaults();
        let ClaimOutcome::Claimed { flight_id: f1 } =
            before.claim("s1".into(), "r1".into(), 1_000.0).unwrap()
        else {
            panic!("expected Claimed");
        };
        assert!(before.complete(f1, Some("item".into()), 1_000.0).unwrap());
        let ClaimOutcome::Claimed { flight_id: f2 } =
            before.claim("s2".into(), "r2".into(), 1_005.0).unwrap()
        else {
            panic!("expected Claimed");
        };
        assert!(before.complete(f2, None, 1_005.0).unwrap());

        let json = before.export_json().unwrap();
        assert_eq!(
            json,
            r#"{"version":1,"sends":[{"scope":"s1","id":"r1","answer":"item","at":1000},{"scope":"s2","id":"r2","answer":null,"at":1005}]}"#
        );

        let parsed = parse_persisted_json(&json).unwrap();
        let mut after = SendLedger::with_defaults();
        assert_eq!(after.restore(parsed.clone(), 2_000.0).unwrap(), 2);
        // Second restore is idempotent and preserves order.
        assert_eq!(after.restore(parsed, 2_000.0).unwrap(), 2);
        assert_eq!(after.export_json().unwrap(), json);

        // Untrusted oversized or non-finite records are ignored during restore.
        let untrusted = vec![
            SentRecord {
                scope: "x".repeat(ID_CHARS + 1),
                id: "bad-scope".into(),
                answer: None,
                at: 2_000.0,
            },
            SentRecord {
                scope: "s3".into(),
                id: "bad-at".into(),
                answer: None,
                at: f64::NAN,
            },
            SentRecord {
                scope: "s3".into(),
                id: "ok".into(),
                answer: Some("v".into()),
                at: 2_000.0,
            },
        ];
        assert_eq!(after.restore(untrusted, 2_000.0).unwrap(), 3);
        assert_eq!(
            after.status("s3", "bad-at", 2_000.0).unwrap(),
            StatusOutcome::Missing
        );
        assert_eq!(
            after.status("s3", "ok", 2_000.0).unwrap(),
            StatusOutcome::Completed
        );
    }

    #[test]
    fn forget_scope_and_delete_completed_do_not_touch_in_flight() {
        let mut ledger = SendLedger::with_defaults();

        let ClaimOutcome::Claimed { flight_id: f1 } =
            ledger.claim("s1".into(), "done".into(), 100.0).unwrap()
        else {
            panic!("expected Claimed");
        };
        assert!(ledger.complete(f1, Some("a".into()), 100.0).unwrap());

        let ClaimOutcome::Claimed { flight_id: f2 } =
            ledger.claim("s2".into(), "keep".into(), 101.0).unwrap()
        else {
            panic!("expected Claimed");
        };
        assert!(ledger.complete(f2, Some("b".into()), 101.0).unwrap());

        let ClaimOutcome::Claimed { flight_id: f3 } =
            ledger.claim("s1".into(), "live".into(), 102.0).unwrap()
        else {
            panic!("expected Claimed");
        };

        assert!(ledger.forget_scope("s1"));
        // Second forget on same scope reports no change.
        assert!(!ledger.forget_scope("s1"));
        assert_eq!(
            ledger.status("s1", "done", 102.0).unwrap(),
            StatusOutcome::Missing
        );
        assert_eq!(
            ledger.status("s2", "keep", 102.0).unwrap(),
            StatusOutcome::Completed
        );
        // In-flight entry under s1 remains active and can still complete.
        assert_eq!(
            ledger.status("s1", "live", 102.0).unwrap(),
            StatusOutcome::InFlight { flight_id: f3 }
        );
        assert!(ledger.complete(f3, Some("c".into()), 103.0).unwrap());
        assert_eq!(
            ledger.status("s1", "live", 103.0).unwrap(),
            StatusOutcome::Completed
        );

        // delete_completed removes only the targeted completed entry.
        assert!(ledger.delete_completed("s1", "live"));
        assert!(!ledger.delete_completed("s1", "live"));
        assert_eq!(
            ledger.status("s1", "live", 103.0).unwrap(),
            StatusOutcome::Missing
        );
    }

    #[test]
    fn compacts_tombstones_across_churn_without_losing_order() {
        let mut ledger = SendLedger::new(1_000_000.0, 200).unwrap();
        for i in 0..1_000 {
            let ClaimOutcome::Claimed { flight_id } = ledger
                .claim("s1".into(), format!("k{i}"), i as f64)
                .unwrap()
            else {
                panic!("expected Claimed");
            };
            assert!(ledger.complete(flight_id, None, i as f64).unwrap());
        }
        assert_eq!(ledger.completed_len(), 200);
        assert_eq!(
            ledger.status("s1", "k799", 1_000.0).unwrap(),
            StatusOutcome::Missing
        );
        assert_eq!(
            ledger.status("s1", "k800", 1_000.0).unwrap(),
            StatusOutcome::Completed
        );
        assert_eq!(
            ledger.status("s1", "k999", 1_000.0).unwrap(),
            StatusOutcome::Completed
        );
        assert!(ledger.sent.slots.len() < 600);
    }

    #[test]
    fn rejects_invalid_timestamps_ttl_and_flight_ids() {
        assert_eq!(
            SendLedger::new(-1.0, 10).err(),
            Some(SendLedgerError::InvalidKeptMs)
        );
        assert_eq!(
            SendLedger::new(f64::NAN, 10).err(),
            Some(SendLedgerError::InvalidKeptMs)
        );
        let mut ledger = SendLedger::with_defaults();
        assert_eq!(
            ledger.claim("s".into(), "i".into(), f64::NAN),
            Err(SendLedgerError::InvalidTimestamp)
        );
        assert_eq!(
            ledger.status("s", "i", f64::INFINITY),
            Err(SendLedgerError::InvalidTimestamp)
        );
        assert_eq!(parse_flight_id(0.0), Err(SendLedgerError::InvalidFlightId));
        assert_eq!(parse_flight_id(-5.0), Err(SendLedgerError::InvalidFlightId));
        assert_eq!(parse_flight_id(1.5), Err(SendLedgerError::InvalidFlightId));
        assert_eq!(
            parse_flight_id(f64::NAN),
            Err(SendLedgerError::InvalidFlightId)
        );
        assert_eq!(
            parse_flight_id((MAX_SAFE_INTEGER as f64) + 1.0),
            Err(SendLedgerError::InvalidFlightId)
        );
        assert_eq!(parse_flight_id(1.0), Ok(1));
    }
}
