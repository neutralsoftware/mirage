use std::collections::BTreeMap;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::error::{CoreError, CoreResult};
use crate::pattern::Pattern;
use crate::program::LoadOptions;
use crate::types::Address;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EditSource {
    Human,
    Agent,
}

impl EditSource {
    fn as_str(self) -> &'static str {
        match self {
            Self::Human => "Human",
            Self::Agent => "Agent",
        }
    }

    fn from_str(value: &str) -> CoreResult<Self> {
        match value {
            "Human" => Ok(Self::Human),
            "Agent" => Ok(Self::Agent),
            other => Err(CoreError::LoadFailed(format!(
                "unknown edit source: {other}"
            ))),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EditStatus {
    Proposed,
    Accepted,
    Rejected,
    Reverted,
}

impl EditStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::Proposed => "Proposed",
            Self::Accepted => "Accepted",
            Self::Rejected => "Rejected",
            Self::Reverted => "Reverted",
        }
    }

    fn from_str(value: &str) -> CoreResult<Self> {
        match value {
            "Proposed" => Ok(Self::Proposed),
            "Accepted" => Ok(Self::Accepted),
            "Rejected" => Ok(Self::Rejected),
            "Reverted" => Ok(Self::Reverted),
            other => Err(CoreError::LoadFailed(format!(
                "unknown edit status: {other}"
            ))),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EditKind {
    Rename,
    Comment,
    FunctionSignature,
    /// Type of a local variable. The slot is its original name.
    RecoveredType,
    /// Name of a local variable. The slot is its original name.
    LocalRename,
    /// C declarations added to the program. The slot is a title, the address is 0.
    TypeHeader,
    Bookmark,
    /// Other bytes, as `Pattern` reads them.
    Patch,
}

impl EditKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Rename => "Rename",
            Self::Comment => "Comment",
            Self::FunctionSignature => "FunctionSignature",
            Self::RecoveredType => "RecoveredType",
            Self::LocalRename => "LocalRename",
            Self::TypeHeader => "TypeHeader",
            Self::Bookmark => "Bookmark",
            Self::Patch => "Patch",
        }
    }

    fn from_str(value: &str) -> CoreResult<Self> {
        match value {
            "Rename" => Ok(Self::Rename),
            "Comment" => Ok(Self::Comment),
            "FunctionSignature" => Ok(Self::FunctionSignature),
            "RecoveredType" => Ok(Self::RecoveredType),
            "LocalRename" => Ok(Self::LocalRename),
            "TypeHeader" => Ok(Self::TypeHeader),
            "Bookmark" => Ok(Self::Bookmark),
            "Patch" => Ok(Self::Patch),
            other => Err(CoreError::LoadFailed(format!("unknown edit kind: {other}"))),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NewEdit {
    pub binary_hash: String,
    pub address: Address,
    pub kind: EditKind,
    pub slot: String,
    pub source: EditSource,
    pub new_value: String,
    pub rationale: Option<String>,
    pub confidence: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EditEntry {
    pub id: i64,
    pub binary_hash: String,
    pub address: Address,
    pub kind: EditKind,
    pub slot: String,
    pub source: EditSource,
    pub status: EditStatus,
    pub previous_value: Option<String>,
    pub new_value: String,
    pub rationale: Option<String>,
    pub confidence: Option<f64>,
    pub created_at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveredType {
    pub slot: String,
    pub type_str: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectAnnotations {
    pub renames: BTreeMap<Address, String>,
    pub comments: BTreeMap<Address, String>,
    pub signatures: BTreeMap<Address, String>,
    pub types: BTreeMap<Address, Vec<RecoveredType>>,
    /// Original local name to new name, per function.
    #[serde(default)]
    pub locals: BTreeMap<Address, BTreeMap<String, String>>,
    /// C declarations by title.
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub bookmarks: BTreeMap<Address, String>,
    /// Changed bytes. Where two of these overlap, the later one counts.
    #[serde(default)]
    pub patches: Vec<(Address, Vec<u8>)>,
}

impl ProjectAnnotations {
    /// Puts the changed bytes over what was read from an address.
    pub fn patch(&self, address: Address, bytes: &mut [u8]) {
        apply_patches(&self.patches, address, bytes);
    }

    pub fn is_patched(&self, range: std::ops::Range<Address>) -> bool {
        self.patches
            .iter()
            .any(|(start, bytes)| *start < range.end && start + bytes.len() as u64 > range.start)
    }
}

/// Puts changed bytes over what was read from an address.
pub fn apply_patches(patches: &[(Address, Vec<u8>)], address: Address, bytes: &mut [u8]) {
    for (start, changed) in patches {
        for (n, byte) in changed.iter().enumerate() {
            let at = (start + n as u64).wrapping_sub(address);
            if let Some(slot) = usize::try_from(at).ok().and_then(|at| bytes.get_mut(at)) {
                *slot = *byte;
            }
        }
    }
}

/// SQLite-backed project database with an append-only transactional `EditLog`.
///
/// All 64-bit addresses are cast losslessly via `addr as i64` / `col as u64`.
/// Rows are never deleted from `edit_log` or `edit_transitions`.
pub struct ProjectDb {
    conn: Connection,
}

impl ProjectDb {
    pub fn open(path: &Path) -> CoreResult<Self> {
        let conn = Connection::open(path)?;
        let db = Self { conn };
        db.init_schema()?;
        Ok(db)
    }

    pub fn open_in_memory() -> CoreResult<Self> {
        let conn = Connection::open_in_memory()?;
        let db = Self { conn };
        db.init_schema()?;
        Ok(db)
    }

    fn init_schema(&self) -> CoreResult<()> {
        self.conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA foreign_keys = ON;

            CREATE TABLE IF NOT EXISTS annotations (
                binary_hash TEXT NOT NULL,
                address INTEGER NOT NULL,
                kind TEXT NOT NULL,
                slot TEXT NOT NULL DEFAULT '',
                value TEXT NOT NULL,
                updated_by_edit_id INTEGER NOT NULL,
                PRIMARY KEY (binary_hash, address, kind, slot)
            );

            CREATE TABLE IF NOT EXISTS edit_log (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                binary_hash TEXT NOT NULL,
                address INTEGER NOT NULL,
                kind TEXT NOT NULL,
                slot TEXT NOT NULL DEFAULT '',
                source TEXT NOT NULL,
                status TEXT NOT NULL,
                previous_value TEXT,
                new_value TEXT NOT NULL,
                rationale TEXT,
                confidence REAL,
                created_at INTEGER NOT NULL,
                applied_seq INTEGER,
                reverted_seq INTEGER,
                redo_eligible INTEGER NOT NULL DEFAULT 0
            );

            CREATE TABLE IF NOT EXISTS edit_transitions (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                edit_id INTEGER NOT NULL,
                from_status TEXT,
                to_status TEXT NOT NULL,
                transitioned_at INTEGER NOT NULL,
                FOREIGN KEY (edit_id) REFERENCES edit_log(id)
            );

            CREATE TABLE IF NOT EXISTS settings (
                binary_hash TEXT NOT NULL,
                key TEXT NOT NULL,
                value TEXT NOT NULL,
                PRIMARY KEY (binary_hash, key)
            );

            CREATE INDEX IF NOT EXISTS idx_edit_log_binary_status
                ON edit_log(binary_hash, status);
            CREATE INDEX IF NOT EXISTS idx_edit_log_binary_applied_seq
                ON edit_log(binary_hash, applied_seq);
            CREATE INDEX IF NOT EXISTS idx_edit_log_binary_reverted_seq
                ON edit_log(binary_hash, reverted_seq);
            CREATE INDEX IF NOT EXISTS idx_edit_transitions_edit_id
                ON edit_transitions(edit_id);
            ",
        )?;
        Ok(())
    }

    /// Stage a `Proposed` edit (typically from an MCP agent) without mutating `annotations`.
    /// Something remembered about a program that is not an edit, such as its breakpoints.
    pub fn setting<T: DeserializeOwned>(
        &self,
        binary_hash: &str,
        key: &str,
    ) -> CoreResult<Option<T>> {
        let value: Option<String> = self
            .conn
            .query_row(
                "SELECT value FROM settings WHERE binary_hash = ?1 AND key = ?2",
                params![binary_hash, key],
                |row| row.get(0),
            )
            .optional()?;
        Ok(value.map(|text| serde_json::from_str(&text)).transpose()?)
    }

    pub fn set_setting<T: Serialize>(
        &self,
        binary_hash: &str,
        key: &str,
        value: &T,
    ) -> CoreResult<()> {
        self.conn.execute(
            "INSERT INTO settings (binary_hash, key, value) VALUES (?1, ?2, ?3)
             ON CONFLICT (binary_hash, key) DO UPDATE SET value = excluded.value",
            params![binary_hash, key, serde_json::to_string(value)?],
        )?;
        Ok(())
    }

    /// How the program was read last time.
    pub fn load_options(&self, binary_hash: &str) -> CoreResult<LoadOptions> {
        Ok(self.setting(binary_hash, "load")?.unwrap_or_default())
    }

    pub fn set_load_options(&self, binary_hash: &str, options: &LoadOptions) -> CoreResult<()> {
        self.set_setting(binary_hash, "load", options)
    }

    pub fn propose_edit(&mut self, req: NewEdit) -> CoreResult<EditEntry> {
        let now = now_unix_ms();
        let tx = self.conn.transaction()?;
        let previous =
            current_annotation_value(&tx, &req.binary_hash, req.address, req.kind, &req.slot)?;
        tx.execute(
            "
            INSERT INTO edit_log (
                binary_hash, address, kind, slot, source, status,
                previous_value, new_value, rationale, confidence,
                created_at, applied_seq, reverted_seq, redo_eligible
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, NULL, NULL, 0)
            ",
            params![
                req.binary_hash,
                req.address as i64,
                req.kind.as_str(),
                req.slot,
                req.source.as_str(),
                EditStatus::Proposed.as_str(),
                previous,
                req.new_value,
                req.rationale,
                req.confidence,
                now,
            ],
        )?;
        let edit_id = tx.last_insert_rowid();
        append_transition(&tx, edit_id, None, EditStatus::Proposed, now)?;
        let entry = fetch_edit_by_id(&tx, edit_id)?;
        tx.commit()?;
        Ok(entry)
    }

    /// Immediately apply an accepted human edit, invalidating any pending redo branch.
    pub fn apply_human_edit(&mut self, req: NewEdit) -> CoreResult<EditEntry> {
        let now = now_unix_ms();
        let tx = self.conn.transaction()?;
        clear_redo_eligible(&tx, &req.binary_hash)?;
        let previous =
            current_annotation_value(&tx, &req.binary_hash, req.address, req.kind, &req.slot)?;
        let seq = next_applied_seq(&tx, &req.binary_hash)?;
        tx.execute(
            "
            INSERT INTO edit_log (
                binary_hash, address, kind, slot, source, status,
                previous_value, new_value, rationale, confidence,
                created_at, applied_seq, reverted_seq, redo_eligible
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, NULL, 0)
            ",
            params![
                req.binary_hash,
                req.address as i64,
                req.kind.as_str(),
                req.slot,
                req.source.as_str(),
                EditStatus::Accepted.as_str(),
                previous,
                req.new_value,
                req.rationale,
                req.confidence,
                now,
                seq,
            ],
        )?;
        let edit_id = tx.last_insert_rowid();
        upsert_annotation(
            &tx,
            &req.binary_hash,
            req.address,
            req.kind,
            &req.slot,
            &req.new_value,
            edit_id,
        )?;
        append_transition(&tx, edit_id, None, EditStatus::Accepted, now)?;
        let entry = fetch_edit_by_id(&tx, edit_id)?;
        tx.commit()?;
        Ok(entry)
    }

    /// Accept a `Proposed` edit, re-capturing the live previous value for accurate undo.
    pub fn accept_edit(&mut self, id: i64) -> CoreResult<EditEntry> {
        let now = now_unix_ms();
        let tx = self.conn.transaction()?;
        let existing = fetch_edit_by_id(&tx, id)?;
        if existing.status != EditStatus::Proposed {
            return Err(CoreError::InvalidEditTransition {
                id,
                from: existing.status,
                to: EditStatus::Accepted,
            });
        }
        let live_previous = current_annotation_value(
            &tx,
            &existing.binary_hash,
            existing.address,
            existing.kind,
            &existing.slot,
        )?;
        clear_redo_eligible(&tx, &existing.binary_hash)?;
        let seq = next_applied_seq(&tx, &existing.binary_hash)?;
        tx.execute(
            "
            UPDATE edit_log
            SET status = ?1, previous_value = ?2, applied_seq = ?3, reverted_seq = NULL, redo_eligible = 0
            WHERE id = ?4
            ",
            params![EditStatus::Accepted.as_str(), live_previous, seq, id],
        )?;
        upsert_annotation(
            &tx,
            &existing.binary_hash,
            existing.address,
            existing.kind,
            &existing.slot,
            &existing.new_value,
            id,
        )?;
        append_transition(
            &tx,
            id,
            Some(EditStatus::Proposed),
            EditStatus::Accepted,
            now,
        )?;
        let entry = fetch_edit_by_id(&tx, id)?;
        tx.commit()?;
        Ok(entry)
    }

    /// Reject a `Proposed` edit without modifying `annotations`.
    pub fn reject_edit(&mut self, id: i64) -> CoreResult<EditEntry> {
        let now = now_unix_ms();
        let tx = self.conn.transaction()?;
        let existing = fetch_edit_by_id(&tx, id)?;
        if existing.status != EditStatus::Proposed {
            return Err(CoreError::InvalidEditTransition {
                id,
                from: existing.status,
                to: EditStatus::Rejected,
            });
        }
        tx.execute(
            "UPDATE edit_log SET status = ?1 WHERE id = ?2",
            params![EditStatus::Rejected.as_str(), id],
        )?;
        append_transition(
            &tx,
            id,
            Some(EditStatus::Proposed),
            EditStatus::Rejected,
            now,
        )?;
        let entry = fetch_edit_by_id(&tx, id)?;
        tx.commit()?;
        Ok(entry)
    }

    /// Revert the most recently applied `Accepted` edit for `binary_hash`.
    pub fn undo(&mut self, binary_hash: &str) -> CoreResult<Option<EditEntry>> {
        let now = now_unix_ms();
        let tx = self.conn.transaction()?;
        let target_id: Option<i64> = tx
            .query_row(
                "
                SELECT id FROM edit_log
                WHERE binary_hash = ?1 AND status = ?2 AND applied_seq IS NOT NULL
                ORDER BY applied_seq DESC
                LIMIT 1
                ",
                params![binary_hash, EditStatus::Accepted.as_str()],
                |row| row.get(0),
            )
            .optional()?;
        let Some(id) = target_id else {
            tx.commit()?;
            return Ok(None);
        };
        let entry = fetch_edit_by_id(&tx, id)?;
        match &entry.previous_value {
            Some(prev) => {
                upsert_annotation(
                    &tx,
                    &entry.binary_hash,
                    entry.address,
                    entry.kind,
                    &entry.slot,
                    prev,
                    id,
                )?;
            }
            None => {
                delete_annotation(
                    &tx,
                    &entry.binary_hash,
                    entry.address,
                    entry.kind,
                    &entry.slot,
                )?;
            }
        }
        let rev_seq = next_reverted_seq(&tx, binary_hash)?;
        tx.execute(
            "
            UPDATE edit_log
            SET status = ?1, applied_seq = NULL, reverted_seq = ?2, redo_eligible = 1
            WHERE id = ?3
            ",
            params![EditStatus::Reverted.as_str(), rev_seq, id],
        )?;
        append_transition(
            &tx,
            id,
            Some(EditStatus::Accepted),
            EditStatus::Reverted,
            now,
        )?;
        let updated = fetch_edit_by_id(&tx, id)?;
        tx.commit()?;
        Ok(Some(updated))
    }

    /// Re-apply the most recently undone redo-eligible edit for `binary_hash`.
    pub fn redo(&mut self, binary_hash: &str) -> CoreResult<Option<EditEntry>> {
        let now = now_unix_ms();
        let tx = self.conn.transaction()?;
        let target_id: Option<i64> = tx
            .query_row(
                "
                SELECT id FROM edit_log
                WHERE binary_hash = ?1 AND status = ?2 AND redo_eligible = 1 AND reverted_seq IS NOT NULL
                ORDER BY reverted_seq DESC
                LIMIT 1
                ",
                params![binary_hash, EditStatus::Reverted.as_str()],
                |row| row.get(0),
            )
            .optional()?;
        let Some(id) = target_id else {
            tx.commit()?;
            return Ok(None);
        };
        let entry = fetch_edit_by_id(&tx, id)?;
        upsert_annotation(
            &tx,
            &entry.binary_hash,
            entry.address,
            entry.kind,
            &entry.slot,
            &entry.new_value,
            id,
        )?;
        let app_seq = next_applied_seq(&tx, binary_hash)?;
        tx.execute(
            "
            UPDATE edit_log
            SET status = ?1, applied_seq = ?2, reverted_seq = NULL, redo_eligible = 0
            WHERE id = ?3
            ",
            params![EditStatus::Accepted.as_str(), app_seq, id],
        )?;
        append_transition(
            &tx,
            id,
            Some(EditStatus::Reverted),
            EditStatus::Accepted,
            now,
        )?;
        let updated = fetch_edit_by_id(&tx, id)?;
        tx.commit()?;
        Ok(Some(updated))
    }

    pub fn pending_proposals(&self, binary_hash: &str) -> CoreResult<Vec<EditEntry>> {
        let mut stmt = self.conn.prepare(
            "
            SELECT id, binary_hash, address, kind, slot, source, status,
                   previous_value, new_value, rationale, confidence, created_at
            FROM edit_log
            WHERE binary_hash = ?1 AND status = ?2
            ORDER BY id ASC
            ",
        )?;
        let rows = stmt.query_map(
            params![binary_hash, EditStatus::Proposed.as_str()],
            row_to_edit,
        )?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn edit_log(&self, binary_hash: &str) -> CoreResult<Vec<EditEntry>> {
        let mut stmt = self.conn.prepare(
            "
            SELECT id, binary_hash, address, kind, slot, source, status,
                   previous_value, new_value, rationale, confidence, created_at
            FROM edit_log
            WHERE binary_hash = ?1
            ORDER BY id ASC
            ",
        )?;
        let rows = stmt.query_map(params![binary_hash], row_to_edit)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn edit_transitions(
        &self,
        edit_id: i64,
    ) -> CoreResult<Vec<(Option<EditStatus>, EditStatus, i64)>> {
        let mut stmt = self.conn.prepare(
            "
            SELECT from_status, to_status, transitioned_at
            FROM edit_transitions
            WHERE edit_id = ?1
            ORDER BY id ASC
            ",
        )?;
        let rows = stmt.query_map(params![edit_id], |row| {
            let from_raw: Option<String> = row.get(0)?;
            let to_raw: String = row.get(1)?;
            let ts: i64 = row.get(2)?;
            Ok((from_raw, to_raw, ts))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (from_raw, to_raw, ts) = row?;
            let from = match from_raw {
                Some(s) => Some(EditStatus::from_str(&s)?),
                None => None,
            };
            let to = EditStatus::from_str(&to_raw)?;
            out.push((from, to, ts));
        }
        Ok(out)
    }

    pub fn annotations(&self, binary_hash: &str) -> CoreResult<ProjectAnnotations> {
        let mut stmt = self.conn.prepare(
            "
            SELECT address, kind, slot, value
            FROM annotations
            WHERE binary_hash = ?1
            ORDER BY updated_by_edit_id ASC, address ASC, kind ASC, slot ASC
            ",
        )?;
        let rows = stmt.query_map(params![binary_hash], |row| {
            let addr: i64 = row.get(0)?;
            let kind: String = row.get(1)?;
            let slot: String = row.get(2)?;
            let value: String = row.get(3)?;
            Ok((addr as u64, kind, slot, value))
        })?;

        let mut result = ProjectAnnotations::default();
        for row in rows {
            let (addr, kind_str, slot, value) = row?;
            match EditKind::from_str(&kind_str)? {
                EditKind::Rename => {
                    result.renames.insert(addr, value);
                }
                EditKind::Comment => {
                    result.comments.insert(addr, value);
                }
                EditKind::FunctionSignature => {
                    result.signatures.insert(addr, value);
                }
                EditKind::RecoveredType => {
                    result.types.entry(addr).or_default().push(RecoveredType {
                        slot,
                        type_str: value,
                    });
                }
                EditKind::LocalRename => {
                    result.locals.entry(addr).or_default().insert(slot, value);
                }
                EditKind::TypeHeader => {
                    result.headers.insert(slot, value);
                }
                EditKind::Bookmark => {
                    result.bookmarks.insert(addr, value);
                }
                EditKind::Patch => {
                    if let Some(bytes) = Pattern::parse(&value).and_then(|p| p.exact()) {
                        result.patches.push((addr, bytes));
                    }
                }
            }
        }
        Ok(result)
    }
}

fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn current_annotation_value(
    conn: &Connection,
    binary_hash: &str,
    address: Address,
    kind: EditKind,
    slot: &str,
) -> CoreResult<Option<String>> {
    let val = conn
        .query_row(
            "
            SELECT value FROM annotations
            WHERE binary_hash = ?1 AND address = ?2 AND kind = ?3 AND slot = ?4
            ",
            params![binary_hash, address as i64, kind.as_str(), slot],
            |row| row.get(0),
        )
        .optional()?;
    Ok(val)
}

fn upsert_annotation(
    conn: &Connection,
    binary_hash: &str,
    address: Address,
    kind: EditKind,
    slot: &str,
    value: &str,
    edit_id: i64,
) -> CoreResult<()> {
    // Setting an annotation to nothing removes it, and stays undoable like any other edit.
    if value.is_empty() {
        return delete_annotation(conn, binary_hash, address, kind, slot);
    }
    conn.execute(
        "
        INSERT INTO annotations (binary_hash, address, kind, slot, value, updated_by_edit_id)
        VALUES (?1, ?2, ?3, ?4, ?5, ?6)
        ON CONFLICT(binary_hash, address, kind, slot)
        DO UPDATE SET value = excluded.value, updated_by_edit_id = excluded.updated_by_edit_id
        ",
        params![
            binary_hash,
            address as i64,
            kind.as_str(),
            slot,
            value,
            edit_id,
        ],
    )?;
    Ok(())
}

fn delete_annotation(
    conn: &Connection,
    binary_hash: &str,
    address: Address,
    kind: EditKind,
    slot: &str,
) -> CoreResult<()> {
    conn.execute(
        "
        DELETE FROM annotations
        WHERE binary_hash = ?1 AND address = ?2 AND kind = ?3 AND slot = ?4
        ",
        params![binary_hash, address as i64, kind.as_str(), slot],
    )?;
    Ok(())
}

fn clear_redo_eligible(conn: &Connection, binary_hash: &str) -> CoreResult<()> {
    conn.execute(
        "UPDATE edit_log SET redo_eligible = 0 WHERE binary_hash = ?1 AND redo_eligible = 1",
        params![binary_hash],
    )?;
    Ok(())
}

fn next_applied_seq(conn: &Connection, binary_hash: &str) -> CoreResult<i64> {
    let seq: i64 = conn.query_row(
        "SELECT COALESCE(MAX(applied_seq), 0) + 1 FROM edit_log WHERE binary_hash = ?1",
        params![binary_hash],
        |row| row.get(0),
    )?;
    Ok(seq)
}

fn next_reverted_seq(conn: &Connection, binary_hash: &str) -> CoreResult<i64> {
    let seq: i64 = conn.query_row(
        "SELECT COALESCE(MAX(reverted_seq), 0) + 1 FROM edit_log WHERE binary_hash = ?1",
        params![binary_hash],
        |row| row.get(0),
    )?;
    Ok(seq)
}

fn append_transition(
    conn: &Connection,
    edit_id: i64,
    from_status: Option<EditStatus>,
    to_status: EditStatus,
    timestamp: i64,
) -> CoreResult<()> {
    conn.execute(
        "
        INSERT INTO edit_transitions (edit_id, from_status, to_status, transitioned_at)
        VALUES (?1, ?2, ?3, ?4)
        ",
        params![
            edit_id,
            from_status.map(EditStatus::as_str),
            to_status.as_str(),
            timestamp,
        ],
    )?;
    Ok(())
}

fn fetch_edit_by_id(conn: &Connection, id: i64) -> CoreResult<EditEntry> {
    let mut stmt = conn.prepare(
        "
        SELECT id, binary_hash, address, kind, slot, source, status,
               previous_value, new_value, rationale, confidence, created_at
        FROM edit_log
        WHERE id = ?1
        ",
    )?;
    stmt.query_row(params![id], row_to_edit)
        .optional()?
        .ok_or(CoreError::EditNotFound(id))
}

fn row_to_edit(row: &Row<'_>) -> rusqlite::Result<EditEntry> {
    let addr: i64 = row.get(2)?;
    let kind_raw: String = row.get(3)?;
    let source_raw: String = row.get(5)?;
    let status_raw: String = row.get(6)?;

    let kind = EditKind::from_str(&kind_raw).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(3, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let source = EditSource::from_str(&source_raw).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(5, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let status = EditStatus::from_str(&status_raw).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(6, rusqlite::types::Type::Text, Box::new(e))
    })?;

    Ok(EditEntry {
        id: row.get(0)?,
        binary_hash: row.get(1)?,
        address: addr as u64,
        kind,
        slot: row.get(4)?,
        source,
        status,
        previous_value: row.get(7)?,
        new_value: row.get(8)?,
        rationale: row.get(9)?,
        confidence: row.get(10)?,
        created_at: row.get(11)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const BIN_HASH: &str = "deadbeefcafebabe";

    fn new_edit(
        address: Address,
        kind: EditKind,
        slot: &str,
        source: EditSource,
        value: &str,
    ) -> NewEdit {
        NewEdit {
            binary_hash: BIN_HASH.to_string(),
            address,
            kind,
            slot: slot.to_string(),
            source,
            new_value: value.to_string(),
            rationale: Some("test rationale".to_string()),
            confidence: Some(0.9),
        }
    }

    #[test]
    fn agent_proposal_does_not_mutate_accepted_state() {
        let mut db = ProjectDb::open_in_memory().unwrap();
        let entry = db
            .propose_edit(new_edit(
                0x140001000,
                EditKind::Rename,
                "",
                EditSource::Agent,
                "parse_header",
            ))
            .unwrap();

        assert_eq!(entry.status, EditStatus::Proposed);
        assert_eq!(entry.source, EditSource::Agent);
        assert_eq!(entry.previous_value, None);

        let ann = db.annotations(BIN_HASH).unwrap();
        assert!(ann.renames.is_empty());

        let pending = db.pending_proposals(BIN_HASH).unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].id, entry.id);
    }

    #[test]
    fn accept_reject_and_invalid_transitions() {
        let mut db = ProjectDb::open_in_memory().unwrap();
        let p1 = db
            .propose_edit(new_edit(
                0x1000,
                EditKind::Rename,
                "",
                EditSource::Agent,
                "init_ctx",
            ))
            .unwrap();
        let p2 = db
            .propose_edit(new_edit(
                0x1000,
                EditKind::Comment,
                "",
                EditSource::Agent,
                "allocates context struct",
            ))
            .unwrap();

        // Human applies a rename before p1 is accepted so p1 must capture the live value.
        db.apply_human_edit(new_edit(
            0x1000,
            EditKind::Rename,
            "",
            EditSource::Human,
            "human_name",
        ))
        .unwrap();

        let accepted = db.accept_edit(p1.id).unwrap();
        assert_eq!(accepted.status, EditStatus::Accepted);
        assert_eq!(accepted.previous_value.as_deref(), Some("human_name"));

        let rejected = db.reject_edit(p2.id).unwrap();
        assert_eq!(rejected.status, EditStatus::Rejected);

        let ann = db.annotations(BIN_HASH).unwrap();
        assert_eq!(
            ann.renames.get(&0x1000).map(String::as_str),
            Some("init_ctx")
        );
        assert!(!ann.comments.contains_key(&0x1000));
        assert!(db.pending_proposals(BIN_HASH).unwrap().is_empty());

        // Double accept / reject after accept / accept after reject must fail.
        assert!(matches!(
            db.accept_edit(p1.id),
            Err(CoreError::InvalidEditTransition {
                from: EditStatus::Accepted,
                to: EditStatus::Accepted,
                ..
            })
        ));
        assert!(matches!(
            db.reject_edit(p1.id),
            Err(CoreError::InvalidEditTransition {
                from: EditStatus::Accepted,
                to: EditStatus::Rejected,
                ..
            })
        ));
        assert!(matches!(
            db.accept_edit(p2.id),
            Err(CoreError::InvalidEditTransition {
                from: EditStatus::Rejected,
                to: EditStatus::Accepted,
                ..
            })
        ));
    }

    #[test]
    fn multi_step_undo_redo_and_redo_invalidation_on_new_edit() {
        let mut db = ProjectDb::open_in_memory().unwrap();
        db.apply_human_edit(new_edit(
            0x2000,
            EditKind::Rename,
            "",
            EditSource::Human,
            "sum_values",
        ))
        .unwrap();
        db.apply_human_edit(new_edit(
            0x2000,
            EditKind::Comment,
            "",
            EditSource::Human,
            "accumulates inputs",
        ))
        .unwrap();
        db.apply_human_edit(new_edit(
            0x2000,
            EditKind::FunctionSignature,
            "",
            EditSource::Human,
            "int sum_values(int n, ...)",
        ))
        .unwrap();
        db.apply_human_edit(new_edit(
            0x2000,
            EditKind::RecoveredType,
            "param_2",
            EditSource::Human,
            "va_list",
        ))
        .unwrap();

        let ann = db.annotations(BIN_HASH).unwrap();
        assert_eq!(
            ann.renames.get(&0x2000).map(String::as_str),
            Some("sum_values")
        );
        assert_eq!(
            ann.comments.get(&0x2000).map(String::as_str),
            Some("accumulates inputs")
        );
        assert_eq!(
            ann.signatures.get(&0x2000).map(String::as_str),
            Some("int sum_values(int n, ...)")
        );
        assert_eq!(
            ann.types.get(&0x2000).unwrap(),
            &vec![RecoveredType {
                slot: "param_2".to_string(),
                type_str: "va_list".to_string(),
            }]
        );

        // Undo last two edits (RecoveredType and FunctionSignature).
        let u1 = db.undo(BIN_HASH).unwrap().unwrap();
        assert_eq!(u1.kind, EditKind::RecoveredType);
        let u2 = db.undo(BIN_HASH).unwrap().unwrap();
        assert_eq!(u2.kind, EditKind::FunctionSignature);

        let ann = db.annotations(BIN_HASH).unwrap();
        assert!(!ann.types.contains_key(&0x2000));
        assert!(!ann.signatures.contains_key(&0x2000));
        assert!(ann.comments.contains_key(&0x2000));

        // Redo FunctionSignature.
        let r1 = db.redo(BIN_HASH).unwrap().unwrap();
        assert_eq!(r1.kind, EditKind::FunctionSignature);
        assert_eq!(
            db.annotations(BIN_HASH)
                .unwrap()
                .signatures
                .get(&0x2000)
                .map(String::as_str),
            Some("int sum_values(int n, ...)")
        );

        // New edit invalidates the remaining redo-eligible edit (RecoveredType).
        db.apply_human_edit(new_edit(
            0x2000,
            EditKind::Rename,
            "",
            EditSource::Human,
            "sum_varargs",
        ))
        .unwrap();
        assert!(db.redo(BIN_HASH).unwrap().is_none());
        assert_eq!(
            db.annotations(BIN_HASH)
                .unwrap()
                .renames
                .get(&0x2000)
                .map(String::as_str),
            Some("sum_varargs")
        );

        // Undo new rename restores previous value "sum_values".
        db.undo(BIN_HASH).unwrap().unwrap();
        assert_eq!(
            db.annotations(BIN_HASH)
                .unwrap()
                .renames
                .get(&0x2000)
                .map(String::as_str),
            Some("sum_values")
        );
    }

    #[test]
    fn high_bit_64bit_address_roundtrip() {
        let addr: u64 = 0xffff_f800_0000_1000u64;
        let mut db = ProjectDb::open_in_memory().unwrap();
        let entry = db
            .apply_human_edit(new_edit(
                addr,
                EditKind::Rename,
                "",
                EditSource::Human,
                "nt_entry",
            ))
            .unwrap();

        assert_eq!(entry.address, addr);
        let ann = db.annotations(BIN_HASH).unwrap();
        assert_eq!(ann.renames.get(&addr).map(String::as_str), Some("nt_entry"));
        assert_eq!(db.edit_log(BIN_HASH).unwrap()[0].address, addr);
    }

    #[test]
    fn append_only_log_and_transitions_preserved() {
        let mut db = ProjectDb::open_in_memory().unwrap();
        let proposed = db
            .propose_edit(new_edit(
                0x3000,
                EditKind::Rename,
                "",
                EditSource::Agent,
                "helper_fn",
            ))
            .unwrap();
        db.accept_edit(proposed.id).unwrap();
        db.undo(BIN_HASH).unwrap().unwrap();
        db.redo(BIN_HASH).unwrap().unwrap();

        let log = db.edit_log(BIN_HASH).unwrap();
        assert_eq!(log.len(), 1);
        assert_eq!(log[0].status, EditStatus::Accepted);

        let transitions = db.edit_transitions(proposed.id).unwrap();
        let pairs: Vec<(Option<EditStatus>, EditStatus)> =
            transitions.into_iter().map(|(f, t, _)| (f, t)).collect();
        assert_eq!(
            pairs,
            vec![
                (None, EditStatus::Proposed),
                (Some(EditStatus::Proposed), EditStatus::Accepted),
                (Some(EditStatus::Accepted), EditStatus::Reverted),
                (Some(EditStatus::Reverted), EditStatus::Accepted),
            ]
        );
    }

    #[test]
    fn settings_belong_to_one_program() {
        let db = ProjectDb::open_in_memory().unwrap();
        let options = LoadOptions {
            processor: Some("z80:LE:16:default:default".into()),
            base: 0x8000,
            slice: None,
        };
        assert_eq!(db.load_options("a").unwrap(), LoadOptions::default());
        db.set_load_options("a", &LoadOptions::default()).unwrap();
        db.set_load_options("a", &options).unwrap();
        assert_eq!(db.load_options("a").unwrap(), options);
        assert_eq!(db.load_options("b").unwrap(), LoadOptions::default());
    }

    #[test]
    fn clearing_an_annotation_is_undoable() {
        let mut db = ProjectDb::open_in_memory().unwrap();
        let mut set = |value: &str| {
            db.apply_human_edit(NewEdit {
                binary_hash: "h".into(),
                address: 0x10,
                kind: EditKind::LocalRename,
                slot: "local_8".into(),
                source: EditSource::Human,
                new_value: value.into(),
                rationale: None,
                confidence: None,
            })
            .unwrap();
        };
        set("count");
        set("");
        assert!(db.annotations("h").unwrap().locals.is_empty());
        db.undo("h").unwrap();
        assert_eq!(
            db.annotations("h").unwrap().locals[&0x10]["local_8"],
            "count"
        );
    }
}
