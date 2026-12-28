//! `partscore(words)`: an FTS5 auxiliary function that computes the score of
//! `score` in one pass, as `bm25()` does. FTS5 offers this only through its C
//! interface, which is why this file and no other holds `unsafe`.
//!
//! No function here may panic: a panic cannot cross into SQLite. Every fault is
//! reported as the query's error.

use std::ffi::{c_char, c_int, c_void, CStr};
use std::sync::Arc;

use anyhow::{ensure, Result};
use rusqlite::{ffi, Connection};

use super::{Cache, Lengths};

const NAME: &CStr = c"partscore";
/// The name under which SQLite hands out its FTS5 interface.
const API_POINTER: &CStr = c"fts5_api_ptr";

/// What one query has worked out once: the weight of each phrase.
struct Query {
    weights: Vec<f64>,
    lengths: Arc<Lengths>,
    /// Times each phrase stands in the row at hand.
    times: Vec<u32>,
}

/// Make `partscore` known to this connection. It reads the lengths in `cache`.
pub(in super::super) fn register(db: &Connection, cache: Cache) -> Result<()> {
    let mut api: *mut ffi::fts5_api = std::ptr::null_mut();
    // SAFETY: the handle is the open connection's. The statement is finalized
    // here, and `api` outlives it; SQLite writes it during the one step.
    let prepared = unsafe {
        let handle = db.handle();
        let mut statement = std::ptr::null_mut();
        let code = ffi::sqlite3_prepare_v2(
            handle,
            c"SELECT fts5(?1)".as_ptr(),
            -1,
            &mut statement,
            std::ptr::null_mut(),
        );
        if code == ffi::SQLITE_OK {
            ffi::sqlite3_bind_pointer(
                statement,
                1,
                std::ptr::addr_of_mut!(api).cast(),
                API_POINTER.as_ptr(),
                None,
            );
            ffi::sqlite3_step(statement);
        }
        ffi::sqlite3_finalize(statement)
    };
    ensure!(
        prepared == ffi::SQLITE_OK && !api.is_null(),
        "SQLite gives no FTS5 interface"
    );
    let user = Box::into_raw(Box::new(cache));
    // SAFETY: `api` is the connection's FTS5 interface. SQLite owns `user` once
    // the function is made and frees it with `drop_cache` when the connection
    // closes. A registration that fails (no memory) leaves the box unfreed.
    let code = unsafe {
        match (*api).xCreateFunction {
            Some(create) => create(
                api,
                NAME.as_ptr(),
                user.cast(),
                Some(score),
                Some(drop_cache),
            ),
            None => {
                drop(Box::from_raw(user));
                ffi::SQLITE_ERROR
            }
        }
    };
    ensure!(
        code == ffi::SQLITE_OK,
        "partscore was not registered: {code}"
    );
    Ok(())
}

/// SAFETY: `user` is the box `register` made, freed once by SQLite.
unsafe extern "C" fn drop_cache(user: *mut c_void) {
    drop(Box::from_raw(user.cast::<Cache>()));
}

/// SAFETY: `held` is the box `prepare` made, freed once by SQLite.
unsafe extern "C" fn drop_query(held: *mut c_void) {
    drop(Box::from_raw(held.cast::<Query>()));
}

/// SAFETY: called by SQLite once for each row that holds a phrase; `count` is
/// the counter `prepare` passed in, alive for the whole call.
unsafe extern "C" fn count_row(
    _: *const ffi::Fts5ExtensionApi,
    _: *mut ffi::Fts5Context,
    count: *mut c_void,
) -> c_int {
    *count.cast::<u64>() += 1;
    ffi::SQLITE_OK
}

/// The query's weights, worked out on its first row.
///
/// SAFETY: `api` and `fts` are those SQLite gave the running function.
unsafe fn prepare(
    api: &ffi::Fts5ExtensionApi,
    fts: *mut ffi::Fts5Context,
) -> std::result::Result<*mut Query, c_int> {
    let (Some(get), Some(set), Some(phrases), Some(holding), Some(user)) = (
        api.xGetAuxdata,
        api.xSetAuxdata,
        api.xPhraseCount,
        api.xQueryPhrase,
        api.xUserData,
    ) else {
        return Err(ffi::SQLITE_ERROR);
    };
    let held = get(fts, 0).cast::<Query>();
    if !held.is_null() {
        return Ok(held);
    }
    let cache = user(fts).cast::<Cache>();
    let lengths = cache
        .as_ref()
        .and_then(|cache| cache.lock().ok()?.clone())
        .ok_or(ffi::SQLITE_ERROR)?;
    let rows = lengths.rows() as f64;
    let count = usize::try_from(phrases(fts)).map_err(|_| ffi::SQLITE_ERROR)?;
    let mut weights = Vec::with_capacity(count);
    for phrase in 0..count {
        let mut with = 0u64;
        let code = holding(
            fts,
            phrase as c_int,
            std::ptr::addr_of_mut!(with).cast(),
            Some(count_row),
        );
        if code != ffi::SQLITE_OK {
            return Err(code);
        }
        let with = with as f64;
        weights.push((1.0 + (rows - with + 0.5) / (with + 0.5)).ln());
    }
    let query = Box::into_raw(Box::new(Query {
        times: vec![0; weights.len()],
        weights,
        lengths,
    }));
    // SQLite frees it with `drop_query` when the query ends, or at once if it
    // cannot keep it.
    let code = set(fts, query.cast(), Some(drop_query));
    if code != ffi::SQLITE_OK {
        return Err(code);
    }
    Ok(query)
}

/// SAFETY: `api` and `fts` are those SQLite gave the running function.
unsafe fn of_row(
    api: &ffi::Fts5ExtensionApi,
    fts: *mut ffi::Fts5Context,
) -> std::result::Result<f64, c_int> {
    let query = prepare(api, fts)?;
    // Nothing else holds it while this row is scored.
    let query = &mut *query;
    let (Some(count), Some(instance), Some(rowid)) = (api.xInstCount, api.xInst, api.xRowid) else {
        return Err(ffi::SQLITE_ERROR);
    };
    query.times.iter_mut().for_each(|times| *times = 0);
    let mut instances = 0;
    let code = count(fts, &mut instances);
    if code != ffi::SQLITE_OK {
        return Err(code);
    }
    for at in 0..instances {
        let (mut phrase, mut column, mut offset) = (0, 0, 0);
        let code = instance(fts, at, &mut phrase, &mut column, &mut offset);
        if code != ffi::SQLITE_OK {
            return Err(code);
        }
        if let Some(times) = usize::try_from(phrase)
            .ok()
            .and_then(|phrase| query.times.get_mut(phrase))
        {
            *times += 1;
        }
    }
    // A row the lengths do not know is a fault of the index, not a short row.
    let length = f64::from(query.lengths.of(rowid(fts)).ok_or(ffi::SQLITE_CORRUPT)?);
    let average = query.lengths.average();
    let relative = if average > 0.0 { length / average } else { 1.0 };
    let norm = 1.2 * (0.25 + 0.75 * relative);
    Ok(query
        .weights
        .iter()
        .zip(&query.times)
        .map(|(weight, times)| {
            let times = f64::from(*times);
            weight * times * 2.2 / (times + norm)
        })
        .sum())
}

/// SAFETY: called by SQLite with its own interface, query and result context.
unsafe extern "C" fn score(
    api: *const ffi::Fts5ExtensionApi,
    fts: *mut ffi::Fts5Context,
    result: *mut ffi::sqlite3_context,
    _: c_int,
    _: *mut *mut ffi::sqlite3_value,
) {
    let outcome = api
        .as_ref()
        .ok_or(ffi::SQLITE_ERROR)
        .and_then(|api| of_row(api, fts));
    match outcome {
        Ok(score) => ffi::sqlite3_result_double(result, score),
        Err(code) => {
            const WHY: &CStr = c"partscore could not score a row";
            ffi::sqlite3_result_error(result, WHY.as_ptr().cast::<c_char>(), -1);
            ffi::sqlite3_result_error_code(result, code);
        }
    }
}
