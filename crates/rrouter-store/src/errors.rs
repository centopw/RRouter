use rrouter_core::Error;

pub(crate) fn db_err(e: rusqlite::Error) -> Error {
    match e {
        rusqlite::Error::SqliteFailure(err, _)
            if err.code == rusqlite::ErrorCode::ConstraintViolation =>
        {
            Error::BadRequest(format!("conflicting record: {e}"))
        }
        other => Error::Store(other.to_string()),
    }
}

pub(crate) fn pg_err(e: postgres::Error) -> Error {
    if let Some(db) = e.as_db_error() {
        let code = db.code().code();
        if matches!(code, "23505" | "23503" | "23514" | "23502") {
            return Error::BadRequest(format!("conflicting record: {e}"));
        }
    }
    Error::Store(e.to_string())
}
