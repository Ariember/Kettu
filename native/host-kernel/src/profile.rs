//! A profile belongs to one live host until its workers finish shutting down.
//! Keep the existing lock file and transaction compatible with older hosts.
use std::time::Duration;

use napi::bindgen_prelude::{AsyncTask, Env, Error, Result, Task};
use napi_derive::napi;
use rusqlite::{Connection, ErrorCode, OpenFlags};

pub struct Acquire(String);

#[napi]
pub fn lock_profile(file: String) -> AsyncTask<Acquire> {
    AsyncTask::new(Acquire(file))
}

impl Task for Acquire {
    type Output = Option<Connection>;
    type JsValue = Option<ProfileLock>;

    fn compute(&mut self) -> Result<Self::Output> {
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NOFOLLOW;
        let db = Connection::open_with_flags(&self.0, flags)
            .map_err(|_| Error::from_reason("Could not open profile lock"))?;
        // A second desktop should report profile_busy immediately.
        db.busy_timeout(Duration::ZERO)
            .map_err(|_| Error::from_reason("Could not configure profile lock"))?;
        match db.execute_batch("BEGIN EXCLUSIVE") {
            Ok(()) => Ok(Some(db)),
            Err(e) if e.sqlite_error_code() == Some(ErrorCode::DatabaseBusy) => Ok(None),
            Err(_) => Err(Error::from_reason("Could not lock profile")),
        }
    }

    fn resolve(&mut self, _env: Env, db: Self::Output) -> Result<Self::JsValue> {
        Ok(db.map(|db| ProfileLock { db: Some(db) }))
    }
}

#[napi]
pub struct ProfileLock {
    db: Option<Connection>,
}

#[napi]
impl ProfileLock {
    #[napi]
    pub fn close(&mut self) -> AsyncTask<Release> {
        AsyncTask::new(Release(self.db.take()))
    }
}

pub struct Release(Option<Connection>);

impl Task for Release {
    type Output = ();
    type JsValue = ();

    fn compute(&mut self) -> Result<()> {
        if let Some(db) = self.0.take() {
            db.close()
                .map_err(|_| Error::from_reason("Could not release profile lock"))?;
        }
        Ok(())
    }

    fn resolve(&mut self, _env: Env, (): ()) -> Result<()> {
        Ok(())
    }
}
