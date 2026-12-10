//! Small SQLite C API boundary; statements contain only SQL-quoted text or hex blobs.
use anyhow::{Result, ensure};
use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    ptr,
};
#[link(name = "sqlite3")]
unsafe extern "C" {
    fn sqlite3_open_v2(
        name: *const c_char,
        db: *mut *mut c_void,
        flags: c_int,
        vfs: *const c_char,
    ) -> c_int;
    fn sqlite3_close(db: *mut c_void) -> c_int;
    fn sqlite3_exec(
        db: *mut c_void,
        sql: *const c_char,
        callback: Option<
            unsafe extern "C" fn(*mut c_void, c_int, *mut *mut c_char, *mut *mut c_char) -> c_int,
        >,
        arg: *mut c_void,
        error: *mut *mut c_char,
    ) -> c_int;
    fn sqlite3_free(p: *mut c_void);
    fn sqlite3_last_insert_rowid(db: *mut c_void) -> i64;
}
pub fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}
pub struct Db(*mut c_void);
impl Db {
    pub(crate) fn open_private(path: &std::path::Path) -> Result<Self> {
        crate::store::open_state_file(
            path,
            std::fs::OpenOptions::new()
                .create(true)
                .read(true)
                .write(true),
        )?;
        Self::open(path)
    }

    pub fn open(path: &std::path::Path) -> Result<Self> {
        let name = CString::new(path.as_os_str().as_encoded_bytes())?;
        let mut db = ptr::null_mut();
        // SAFETY: SQLite initializes db; name remains alive through the call.
        let rc = unsafe { sqlite3_open_v2(name.as_ptr(), &mut db, 2 | 4, ptr::null()) };
        if rc != 0 {
            if !db.is_null() {
                unsafe {
                    sqlite3_close(db);
                }
            }
            anyhow::bail!("cannot open SQLite database (code {rc})");
        }
        Ok(Self(db))
    }
    pub fn query(&self, sql: &str) -> Result<Vec<Vec<String>>> {
        let sql = CString::new(sql)?;
        let mut rows: Vec<Vec<String>> = vec![];
        let mut error = ptr::null_mut();
        // SAFETY: callback receives a live rows vector; SQLite strings are copied during callback.
        let rc = unsafe {
            sqlite3_exec(
                self.0,
                sql.as_ptr(),
                Some(collect),
                &mut rows as *mut _ as *mut c_void,
                &mut error,
            )
        };
        if !error.is_null() {
            unsafe {
                sqlite3_free(error.cast());
            }
        }
        ensure!(rc == 0, "SQLite statement failed (code {rc})");
        Ok(rows)
    }
    pub fn exec(&self, sql: &str) -> Result<()> {
        self.query(sql)?;
        Ok(())
    }
    pub fn close(mut self) -> Result<()> {
        let rc = unsafe { sqlite3_close(self.0) };
        ensure!(rc == 0, "SQLite close failed (code {rc})");
        self.0 = ptr::null_mut();
        Ok(())
    }
    pub fn last_id(&self) -> i64 {
        unsafe { sqlite3_last_insert_rowid(self.0) }
    }
}
unsafe extern "C" fn collect(
    arg: *mut c_void,
    n: c_int,
    values: *mut *mut c_char,
    _names: *mut *mut c_char,
) -> c_int {
    // SAFETY: sqlite3_exec passes n valid pointers and our original rows pointer.
    unsafe {
        let rows = &mut *(arg as *mut Vec<Vec<String>>);
        let mut row = Vec::new();
        for i in 0..n {
            let p = *values.add(i as usize);
            row.push(if p.is_null() {
                String::new()
            } else {
                CStr::from_ptr(p).to_string_lossy().into_owned()
            });
        }
        rows.push(row);
    }
    0
}
impl Drop for Db {
    fn drop(&mut self) {
        unsafe {
            sqlite3_close(self.0);
        }
    }
}
