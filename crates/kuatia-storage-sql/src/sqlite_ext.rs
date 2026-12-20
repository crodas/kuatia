//! The SQLite money functions, registered as an auto-extension.
//!
//! SQLite has no 128-bit integer. So a money column stores the 16-byte
//! order-preserving encoding from `kuatia-money`, and this module teaches the
//! engine to fold and print it. `kuatia_i128_sum` is what makes the overdraft
//! floor one aggregate row instead of one row per posting. It is also exact: it
//! accumulates with `i128::checked_add`, and it raises instead of a wrap.
//!
//! Registration goes through `sqlite3_auto_extension` because `sqlx::Any` never
//! exposes the `sqlite3*` handle below it, so there is nowhere to hook a
//! per-connection callback. That makes it process-global and one-way. Every
//! SQLite connection opened after it, by anyone in the process, sees these
//! functions, which is why the names are prefixed. It also has to happen before
//! the first connection is opened;
//! [`SqlStore::migrate`](crate::SqlStore::migrate) probes for the functions and
//! reports a typed error if it did not.

use std::ffi::{CStr, c_char, c_int, c_void};
use std::sync::Once;
use std::sync::atomic::{AtomicI32, Ordering};

use libsqlite3_sys as ffi;

use kuatia_storage::error::StoreError;
use kuatia_types::Direction;
use kuatia_types::internals::{decode_storage_i128, encode_storage_i128};

use crate::dialect::Dialect;

/// Width of a stored amount, in bytes.
const WIDTH: usize = 16;

static INSTALL: Once = Once::new();
static INSTALL_RC: AtomicI32 = AtomicI32::new(ffi::SQLITE_OK);

/// Register the money functions with every SQLite connection this process opens
/// from now on. Idempotent, and cheap to call again.
///
/// Must run before the first connection is opened. A connection established
/// earlier does not get the functions, and any statement that names one fails
/// to prepare.
pub fn install() -> Result<(), StoreError> {
    INSTALL.call_once(|| {
        let rc = unsafe { ffi::sqlite3_auto_extension(Some(entry_point)) };
        INSTALL_RC.store(rc, Ordering::SeqCst);
    });
    match INSTALL_RC.load(Ordering::SeqCst) {
        ffi::SQLITE_OK => Ok(()),
        rc => Err(StoreError::Misconfigured(format!(
            "sqlite3_auto_extension failed with code {rc}"
        ))),
    }
}

/// The auto-extension entry point SQLite calls for each new connection.
///
/// # Safety
///
/// Called by SQLite with a live connection handle. Every argument is used only
/// for the duration of the call.
unsafe extern "C" fn entry_point(
    db: *mut ffi::sqlite3,
    _err_msg: *mut *mut c_char,
    _api: *const ffi::sqlite3_api_routines,
) -> c_int {
    let deterministic = ffi::SQLITE_UTF8 | ffi::SQLITE_DETERMINISTIC;

    let rc = unsafe {
        ffi::sqlite3_create_function_v2(
            db,
            c"kuatia_i128_sum".as_ptr(),
            1,
            ffi::SQLITE_UTF8,
            std::ptr::null_mut(),
            None,
            Some(sum_step),
            Some(sum_final),
            None,
        )
    };
    if rc != ffi::SQLITE_OK {
        return rc;
    }

    let rc = unsafe {
        ffi::sqlite3_create_function_v2(
            db,
            c"kuatia_i128_directed_sum".as_ptr(),
            2,
            ffi::SQLITE_UTF8,
            std::ptr::null_mut(),
            None,
            Some(directed_sum_step),
            Some(sum_final),
            None,
        )
    };
    if rc != ffi::SQLITE_OK {
        return rc;
    }

    let rc = unsafe {
        ffi::sqlite3_create_function_v2(
            db,
            c"kuatia_i128_abs".as_ptr(),
            1,
            deterministic,
            std::ptr::null_mut(),
            Some(abs_value),
            None,
            None,
            None,
        )
    };
    if rc != ffi::SQLITE_OK {
        return rc;
    }

    let rc = unsafe {
        ffi::sqlite3_create_function_v2(
            db,
            c"kuatia_i128_from_text".as_ptr(),
            1,
            deterministic,
            std::ptr::null_mut(),
            Some(from_text),
            None,
            None,
            None,
        )
    };
    if rc != ffi::SQLITE_OK {
        return rc;
    }

    unsafe {
        ffi::sqlite3_create_function_v2(
            db,
            c"kuatia_i128_to_text".as_ptr(),
            1,
            deterministic,
            std::ptr::null_mut(),
            Some(to_text),
            None,
            None,
            None,
        )
    }
}

/// The accumulator of both sum aggregates.
///
/// The sum is held as raw bytes rather than an `i128` field on purpose.
/// `sqlite3_aggregate_context` returns memory aligned for 8 bytes, and not the
/// 16 an `i128` wants. A struct with an `i128` field in it could then not be
/// read through the returned pointer on every target.
///
/// They are *native* bytes, and not the storage encoding. SQLite hands back the
/// allocation zeroed, and zeroed native bytes are the zero this fold has to
/// start from. The same 16 zero bytes read as a storage encoding would be
/// `i128::MIN`.
#[repr(C)]
#[derive(Clone, Copy)]
struct Accumulator {
    sum: [u8; WIDTH],
    failed: c_int,
}

/// Report `message` as the failure of the SQL statement in progress.
///
/// # Safety
///
/// `ctx` must be the context SQLite passed to the callback around this call.
unsafe fn fail(ctx: *mut ffi::sqlite3_context, message: &CStr) {
    unsafe { ffi::sqlite3_result_error(ctx, message.as_ptr(), -1) }
}

/// Read the 16-byte amount out of one argument, or `None` if it is not a blob
/// of exactly that width.
///
/// # Safety
///
/// `value` must be an argument SQLite passed to the callback around this call.
unsafe fn amount_arg(value: *mut ffi::sqlite3_value) -> Option<i128> {
    if unsafe { ffi::sqlite3_value_type(value) } != ffi::SQLITE_BLOB {
        return None;
    }
    if unsafe { ffi::sqlite3_value_bytes(value) } != WIDTH as c_int {
        return None;
    }
    let ptr = unsafe { ffi::sqlite3_value_blob(value) };
    if ptr.is_null() {
        return None;
    }
    let mut bytes = [0u8; WIDTH];
    unsafe { std::ptr::copy_nonoverlapping(ptr.cast::<u8>(), bytes.as_mut_ptr(), WIDTH) };
    Some(decode_storage_i128(&bytes))
}

/// Return a 16-byte amount as the result of the current call.
/// `SQLITE_TRANSIENT` makes SQLite copy the buffer before this frame goes away.
///
/// # Safety
///
/// `ctx` must be the context SQLite passed to the callback around this call.
unsafe fn result_amount(ctx: *mut ffi::sqlite3_context, value: i128) {
    let bytes = encode_storage_i128(value);
    unsafe {
        ffi::sqlite3_result_blob(
            ctx,
            bytes.as_ptr().cast::<c_void>(),
            WIDTH as c_int,
            ffi::SQLITE_TRANSIENT(),
        )
    }
}

/// Fold one row into the sum so far.
///
/// # Safety
///
/// Called by SQLite with its own context and argument array.
unsafe extern "C" fn sum_step(
    ctx: *mut ffi::sqlite3_context,
    argc: c_int,
    argv: *mut *mut ffi::sqlite3_value,
) {
    let raw = unsafe {
        ffi::sqlite3_aggregate_context(ctx, size_of::<Accumulator>() as c_int).cast::<Accumulator>()
    };
    if raw.is_null() {
        unsafe { ffi::sqlite3_result_error_nomem(ctx) };
        return;
    }
    let mut acc = unsafe { std::ptr::read_unaligned(raw) };
    if acc.failed != 0 {
        return;
    }

    let stepped = if argc != 1 {
        None
    } else {
        unsafe { amount_arg(*argv) }
            .and_then(|v| i128::from_ne_bytes(acc.sum).checked_add(v))
            .map(i128::to_ne_bytes)
    };

    match stepped {
        Some(sum) => acc.sum = sum,
        None => acc.failed = 1,
    }
    unsafe { std::ptr::write_unaligned(raw, acc) };
}

/// Read a direction out of one argument. The codes are
/// [`Dialect::direction_code`](crate::dialect::Dialect::direction_code), and
/// anything else is a corrupt row and a failure, never a credit.
///
/// # Safety
///
/// `value` must be an argument SQLite passed to the callback around this call.
unsafe fn direction_arg(value: *mut ffi::sqlite3_value) -> Option<Direction> {
    if unsafe { ffi::sqlite3_value_type(value) } != ffi::SQLITE_INTEGER {
        return None;
    }
    Dialect::direction_from_code(unsafe { ffi::sqlite3_value_int64(value) })
}

/// Fold one magnitude into the sum so far, the way its direction points.
///
/// A debit subtracts rather than negates, so no intermediate is ever
/// `i128::MIN`. A negative magnitude fails the statement: the column holds a
/// magnitude and the direction column beside it is what says the side, so a
/// negative one disagrees with its own row.
///
/// # Safety
///
/// Called by SQLite with its own context and argument array.
unsafe extern "C" fn directed_sum_step(
    ctx: *mut ffi::sqlite3_context,
    argc: c_int,
    argv: *mut *mut ffi::sqlite3_value,
) {
    let raw = unsafe {
        ffi::sqlite3_aggregate_context(ctx, size_of::<Accumulator>() as c_int).cast::<Accumulator>()
    };
    if raw.is_null() {
        unsafe { ffi::sqlite3_result_error_nomem(ctx) };
        return;
    }
    let mut acc = unsafe { std::ptr::read_unaligned(raw) };
    if acc.failed != 0 {
        return;
    }

    let stepped = if argc != 2 {
        None
    } else {
        let magnitude = unsafe { amount_arg(*argv) }.filter(|m| *m >= 0);
        let direction = unsafe { direction_arg(*argv.add(1)) };
        let so_far = i128::from_ne_bytes(acc.sum);
        match (magnitude, direction) {
            (Some(m), Some(Direction::Credit)) => so_far.checked_add(m),
            (Some(m), Some(Direction::Debit)) => so_far.checked_sub(m),
            _ => None,
        }
        .map(i128::to_ne_bytes)
    };

    match stepped {
        Some(sum) => acc.sum = sum,
        None => acc.failed = 1,
    }
    unsafe { std::ptr::write_unaligned(raw, acc) };
}

/// `kuatia_i128_abs(BLOB) -> BLOB`: the magnitude of a stored amount.
///
/// Used by the migration that splits the one signed amount column into a
/// magnitude and a direction, the way `kuatia_i128_from_text` served the
/// migration that converted the text columns. `i128::MIN` has no magnitude in
/// range, so it fails the statement rather than wrapping back to itself.
///
/// # Safety
///
/// Called by SQLite with its own context and argument array.
unsafe extern "C" fn abs_value(
    ctx: *mut ffi::sqlite3_context,
    argc: c_int,
    argv: *mut *mut ffi::sqlite3_value,
) {
    let amount = if argc == 1 {
        unsafe { amount_arg(*argv) }
    } else {
        None
    };
    match amount.and_then(i128::checked_abs) {
        Some(value) => unsafe { result_amount(ctx, value) },
        None => unsafe {
            fail(
                ctx,
                c"kuatia_i128_abs: argument is not a 16-byte amount, or its magnitude left the i128 range",
            )
        },
    }
}

/// Produce the result of the aggregate, which is the summed amount. It is an
/// error instead if any row was not a 16-byte amount, or if the total so far
/// left the `i128` range. An empty group sums to zero rather than to SQL
/// `NULL`, so a caller can decode the result unconditionally.
///
/// # Safety
///
/// Called by SQLite with its own context.
unsafe extern "C" fn sum_final(ctx: *mut ffi::sqlite3_context) {
    let raw = unsafe { ffi::sqlite3_aggregate_context(ctx, 0).cast::<Accumulator>() };
    if raw.is_null() {
        unsafe { result_amount(ctx, 0) };
        return;
    }
    let acc = unsafe { std::ptr::read_unaligned(raw) };
    if acc.failed != 0 {
        unsafe {
            fail(
                ctx,
                c"kuatia i128 sum: an argument is not a 16-byte amount or a direction, a magnitude was negative, or the sum left the i128 range",
            )
        };
        return;
    }
    unsafe { result_amount(ctx, i128::from_ne_bytes(acc.sum)) };
}

/// `kuatia_i128_from_text(TEXT) -> BLOB`: the decimal form of an amount to its
/// stored encoding. Used by the migration that converts the old text columns,
/// which is also what makes an absent installation fail at prepare time.
///
/// # Safety
///
/// Called by SQLite with its own context and argument array.
unsafe extern "C" fn from_text(
    ctx: *mut ffi::sqlite3_context,
    argc: c_int,
    argv: *mut *mut ffi::sqlite3_value,
) {
    if argc != 1 {
        unsafe { fail(ctx, c"kuatia_i128_from_text: expected one argument") };
        return;
    }
    let value = unsafe { *argv };
    if unsafe { ffi::sqlite3_value_type(value) } != ffi::SQLITE_TEXT {
        unsafe { fail(ctx, c"kuatia_i128_from_text: argument is not text") };
        return;
    }
    let ptr = unsafe { ffi::sqlite3_value_text(value) };
    if ptr.is_null() {
        unsafe { fail(ctx, c"kuatia_i128_from_text: argument is not text") };
        return;
    }
    let len = unsafe { ffi::sqlite3_value_bytes(value) };
    if len < 0 {
        unsafe { fail(ctx, c"kuatia_i128_from_text: argument is not text") };
        return;
    }
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len as usize) };
    let parsed = std::str::from_utf8(bytes)
        .ok()
        .and_then(|s| s.trim().parse::<i128>().ok());
    match parsed {
        Some(v) => unsafe { result_amount(ctx, v) },
        None => unsafe { fail(ctx, c"kuatia_i128_from_text: not a decimal i128") },
    }
}

/// `kuatia_i128_to_text(BLOB) -> TEXT`: an amount's stored encoding back to its
/// decimal form. The amount columns are not human-readable any more, so this is
/// how a client that registered these functions reads one. A plain `sqlite3`
/// CLI has no access to it and sees the blob.
///
/// # Safety
///
/// Called by SQLite with its own context and argument array.
unsafe extern "C" fn to_text(
    ctx: *mut ffi::sqlite3_context,
    argc: c_int,
    argv: *mut *mut ffi::sqlite3_value,
) {
    let amount = if argc == 1 {
        unsafe { amount_arg(*argv) }
    } else {
        None
    };
    let Some(amount) = amount else {
        unsafe {
            fail(
                ctx,
                c"kuatia_i128_to_text: argument is not a 16-byte amount",
            )
        };
        return;
    };
    let text = amount.to_string();
    unsafe {
        ffi::sqlite3_result_text(
            ctx,
            text.as_ptr().cast::<c_char>(),
            text.len() as c_int,
            ffi::SQLITE_TRANSIENT(),
        )
    };
}
