//! N-API adapter for the per-Sends deduplication ledger.

use kettu_host_core::send_ledger::{
    ClaimOutcome, CompletedLookup, SENDS_KEPT_MAX, SENDS_KEPT_MS, SendLedger, SendLedgerError,
    SentRecord, StatusOutcome, parse_flight_id,
};
use napi::Status;
use napi::bindgen_prelude::{Error, Result};
use napi_derive::napi;

fn to_napi_error(error: SendLedgerError) -> Error {
    match error {
        SendLedgerError::InvalidTimestamp
        | SendLedgerError::InvalidKeptMs
        | SendLedgerError::InvalidFlightId
        | SendLedgerError::InvalidPersistedData => {
            Error::new(Status::InvalidArg, error.to_string())
        }
        SendLedgerError::FlightIdOverflow | SendLedgerError::SerializeFailed => {
            Error::from_reason(error.to_string())
        }
    }
}

#[napi(object, object_to_js = false, use_nullable = true)]
pub struct NativeSentRecord {
    pub scope: String,
    pub id: String,
    pub answer: Option<String>,
    pub at: f64,
}

#[napi(object, object_from_js = false)]
pub struct NativeSendClaim {
    /// "completed" | "in_flight" | "claimed"
    pub kind: String,
    pub answer: Option<String>,
    pub flight_id: Option<f64>,
}

#[napi(object, object_from_js = false)]
pub struct NativeSendStatus {
    /// "completed" | "in_flight" | "missing"
    pub kind: String,
    pub flight_id: Option<f64>,
}

#[napi(object, object_from_js = false)]
pub struct NativeSendCompleted {
    pub found: bool,
    pub answer: Option<String>,
}

#[napi]
pub struct NativeSendLedger {
    inner: SendLedger,
}

#[napi]
impl NativeSendLedger {
    #[napi(constructor)]
    pub fn new(kept_ms: Option<f64>, kept_max: Option<u32>) -> Result<Self> {
        let ttl = kept_ms.unwrap_or(SENDS_KEPT_MS);
        let cap = kept_max.map_or(SENDS_KEPT_MAX, |value| value as usize);
        let inner = SendLedger::new(ttl, cap).map_err(to_napi_error)?;
        Ok(Self { inner })
    }

    #[napi]
    pub fn restore(&mut self, records: Vec<NativeSentRecord>, now: f64) -> Result<u32> {
        let converted = records
            .into_iter()
            .map(|record| SentRecord {
                scope: record.scope,
                id: record.id,
                answer: record.answer,
                at: record.at,
            })
            .collect();
        let count = self.inner.restore(converted, now).map_err(to_napi_error)?;
        u32::try_from(count)
            .map_err(|_| Error::from_reason("Send ledger record count exceeded u32 range"))
    }

    #[napi]
    pub fn claim(&mut self, scope: String, id: String, now: f64) -> Result<NativeSendClaim> {
        match self.inner.claim(scope, id, now).map_err(to_napi_error)? {
            ClaimOutcome::Completed { answer } => Ok(NativeSendClaim {
                kind: "completed".to_owned(),
                answer,
                flight_id: None,
            }),
            ClaimOutcome::InFlight { flight_id } => Ok(NativeSendClaim {
                kind: "in_flight".to_owned(),
                answer: None,
                flight_id: Some(flight_id as f64),
            }),
            ClaimOutcome::Claimed { flight_id } => Ok(NativeSendClaim {
                kind: "claimed".to_owned(),
                answer: None,
                flight_id: Some(flight_id as f64),
            }),
        }
    }

    #[napi]
    pub fn complete(&mut self, flight_id: f64, answer: Option<String>, now: f64) -> Result<bool> {
        let id = parse_flight_id(flight_id).map_err(to_napi_error)?;
        self.inner.complete(id, answer, now).map_err(to_napi_error)
    }

    #[napi]
    pub fn fail(&mut self, flight_id: f64) -> Result<bool> {
        let id = parse_flight_id(flight_id).map_err(to_napi_error)?;
        Ok(self.inner.fail(id))
    }

    #[napi]
    pub fn status(&mut self, scope: String, id: String, now: f64) -> Result<NativeSendStatus> {
        match self.inner.status(&scope, &id, now).map_err(to_napi_error)? {
            StatusOutcome::Completed => Ok(NativeSendStatus {
                kind: "completed".to_owned(),
                flight_id: None,
            }),
            StatusOutcome::InFlight { flight_id } => Ok(NativeSendStatus {
                kind: "in_flight".to_owned(),
                flight_id: Some(flight_id as f64),
            }),
            StatusOutcome::Missing => Ok(NativeSendStatus {
                kind: "missing".to_owned(),
                flight_id: None,
            }),
        }
    }

    #[napi]
    pub fn get_completed(
        &mut self,
        scope: String,
        id: String,
        now: f64,
    ) -> Result<NativeSendCompleted> {
        match self
            .inner
            .get_completed(&scope, &id, now)
            .map_err(to_napi_error)?
        {
            CompletedLookup::Found { answer } => Ok(NativeSendCompleted {
                found: true,
                answer,
            }),
            CompletedLookup::Missing => Ok(NativeSendCompleted {
                found: false,
                answer: None,
            }),
        }
    }

    #[napi]
    pub fn delete_completed(&mut self, scope: String, id: String) -> bool {
        self.inner.delete_completed(&scope, &id)
    }

    #[napi]
    pub fn forget_scope(&mut self, scope: String) -> bool {
        self.inner.forget_scope(&scope)
    }

    #[napi]
    pub fn export_json(&self) -> Result<String> {
        self.inner.export_json().map_err(to_napi_error)
    }
}
