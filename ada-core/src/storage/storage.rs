//! Persistent storage backed by SQLite / SQLCipher.
//!
//! Architecture (inspired by Plex project):
//!   - Two connections: writer (mutex) + reader (mutex) — WAL mode for concurrent reads.
//!   - All key-value data stored in `kv_store` table (replaces in-memory HashMap).
//!   - Ratchet states stored encrypted with XChaCha20-Poly1305 (defense-in-depth; 192-bit nonce).
//!   - Identity encrypted with Argon2id KDF + AES-256-GCM.
//!   - Automatic schema migration (V1 -> latest).
//!
//! ## SQLCipher (production / mobile)
//!
//! When compiled with `--features sqlcipher` (enabled by default in the `mobile`
//! feature set), every database file is transparently encrypted with AES-256-CBC
//! via SQLCipher.  The 32-byte encryption key is passed to `open_encrypted()` and
//! applied as `PRAGMA key = "x'<hex>'"` before any other operation.
//!
//! On desktop / test builds the `bundled-sqlite` feature is used instead — plain
//! SQLite without file encryption (ChaCha20-Poly1305 layer for ratchet states is
//! always active regardless).  This lets `cargo check` / `cargo test` run on
//! Windows without an OpenSSL installation.

use crate::crypto::ratchet::RatchetState;
use crate::error::{ADAError, Result};
use crate::identity::{Identity, IdentityExport, PeerId, PublicBundle};
use argon2::{Argon2, Params as Argon2Params, Version as Argon2Version};
use chacha20poly1305::{
    aead::{Aead, KeyInit, Payload as AeadPayload},
    ChaCha20Poly1305, Nonce as ChaNonce, XChaCha20Poly1305, XNonce,
};
#[cfg(feature = "sqlcipher")]
use hex;
use rand::RngCore;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::{Arc, Mutex};
use zeroize::Zeroizing;

// ── Tokio runtime guard ───────────────────────────────────────────────────────

/// Runs `f` without occupying a Tokio async-executor thread slot.
///
/// When called from **inside a running Tokio multi-thread runtime** (async tasks,
/// `block_on`) `block_in_place` is used so other tasks can progress during
/// blocking I/O.  When called from a plain synchronous context (tests, CLI) it
/// falls back to a direct call to avoid a runtime panic.
///
/// This is the C2 fix: prevents SQLite `Mutex::lock()` from stalling Tokio's
/// 2-thread worker pool on mobile.
#[inline]
pub(crate) fn blocking_op<F, T>(f: F) -> T
where
    F: FnOnce() -> T,
{
    match tokio::runtime::Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(f)
        }
        _ => f(),
    }
}

// Schema migrations

const MIGRATION_V1: &str = "
    CREATE TABLE IF NOT EXISTS kv_store (
        key   TEXT NOT NULL PRIMARY KEY,
        value BLOB NOT NULL
    );
    CREATE TABLE IF NOT EXISTS ratchet_enc (
        peer_id    TEXT NOT NULL PRIMARY KEY,
        nonce      BLOB NOT NULL,
        ciphertext BLOB NOT NULL,
        updated_at INTEGER NOT NULL
    );
    PRAGMA journal_mode = WAL;
    PRAGMA synchronous = NORMAL;
";

/// V2: persistent chat messages table with delivery status machine.
/// Status ordering (cannot downgrade): queued < sent < delivered < read.
const MIGRATION_V2: &str = "
    CREATE TABLE IF NOT EXISTS chat_messages (
        message_id          TEXT NOT NULL PRIMARY KEY,
        peer_id             TEXT NOT NULL,
        is_outgoing         INTEGER NOT NULL DEFAULT 0,
        kind                TEXT NOT NULL DEFAULT 'text',
        body_text           TEXT,
        media_name          TEXT,
        media_mime          TEXT,
        media_size          INTEGER,
        media_blob          BLOB,
        status              TEXT NOT NULL DEFAULT 'queued',
        created_at          INTEGER NOT NULL,
        sent_at             INTEGER,
        delivered_at        INTEGER,
        read_at             INTEGER,
        updated_at          INTEGER NOT NULL
    );
    CREATE INDEX IF NOT EXISTS idx_chat_messages_peer ON chat_messages(peer_id, created_at);
    CREATE INDEX IF NOT EXISTS idx_chat_messages_status ON chat_messages(status);
";

/// V3: persistent call log for the in-app call history screen.
const MIGRATION_V3: &str = "
    CREATE TABLE IF NOT EXISTS call_log (
        call_id       TEXT NOT NULL PRIMARY KEY,
        peer_id       TEXT NOT NULL,
        direction     TEXT NOT NULL,
        has_video     INTEGER NOT NULL DEFAULT 0,
        duration_secs INTEGER NOT NULL DEFAULT 0,
        started_at    INTEGER NOT NULL,
        ended_at      INTEGER NOT NULL,
        reason        TEXT NOT NULL DEFAULT 'hung_up'
    );
    CREATE INDEX IF NOT EXISTS idx_call_log_ended ON call_log(ended_at DESC);
";

/// V4: persistent DTN Store-and-Forward bundles for offline radio mesh.
const MIGRATION_V4: &str = "
    CREATE TABLE IF NOT EXISTS dtn_bundles (
        bundle_id       TEXT NOT NULL PRIMARY KEY,
        recipient_id    BLOB NOT NULL,
        msg_id          INTEGER NOT NULL,
        payload         BLOB NOT NULL,
        created_at_secs INTEGER NOT NULL,
        ttl_secs        INTEGER NOT NULL,
        priority        INTEGER NOT NULL DEFAULT 1,
        retry_count     INTEGER NOT NULL DEFAULT 0
    );
    CREATE INDEX IF NOT EXISTS idx_dtn_recipient ON dtn_bundles(recipient_id);
    CREATE INDEX IF NOT EXISTS idx_dtn_expiry ON dtn_bundles(created_at_secs, ttl_secs);
";

#[cfg(feature = "sqlcipher")]
const SQLITE3_PLAIN_HEADER: &[u8; 16] = b"SQLite format 3\0";

#[cfg(feature = "sqlcipher")]
fn sibling_with_suffix(path: &Path, suffix: &str) -> std::path::PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(suffix);
    std::path::PathBuf::from(os)
}

#[cfg(feature = "sqlcipher")]
fn is_plaintext_sqlite(path: &Path) -> bool {
    use std::io::Read;
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    let mut header = [0u8; 16];
    f.read_exact(&mut header).is_ok() && &header == SQLITE3_PLAIN_HEADER
}

#[cfg(feature = "sqlcipher")]
fn secure_remove_file(path: &Path) {
    use std::io::{Seek, SeekFrom, Write};
    if let Ok(meta) = std::fs::metadata(path) {
        let len = meta.len();
        if len > 0 {
            if let Ok(mut f) = std::fs::OpenOptions::new().write(true).open(path) {
                let _ = f.seek(SeekFrom::Start(0));
                let zeros = [0u8; 8192];
                let mut rem = len;
                while rem > 0 {
                    let chunk = (rem as usize).min(zeros.len());
                    if f.write_all(&zeros[..chunk]).is_err() {
                        break;
                    }
                    rem -= chunk as u64;
                }
                let _ = f.sync_all();
            }
        }
    }
    let _ = std::fs::remove_file(path);
}

#[cfg(feature = "sqlcipher")]
fn remove_sqlite_sidecars(path: &Path) {
    secure_remove_file(&sibling_with_suffix(path, "-wal"));
    secure_remove_file(&sibling_with_suffix(path, "-shm"));
}

/// Cryptographically verify `db_key` against existing AEAD-encrypted records inside
/// a legacy plaintext `keys.db` before encrypting it with SQLCipher.
/// Prevents a typo'd pattern on first launch after upgrading from a dev build from
/// locking the real database under the wrong key.
#[cfg(feature = "sqlcipher")]
fn verify_plaintext_keys_db_key(conn: &Connection, db_key: &[u8; 32]) -> Result<()> {
    let candidate_ratchet_key = Zeroizing::new(derive_ratchet_key_from_secret(db_key));

    let has_ratchet_table: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='ratchet_enc')",
            [],
            |r| r.get(0),
        )
        .unwrap_or(false);
    if has_ratchet_table {
        let sample: Option<(String, Vec<u8>, Vec<u8>)> = conn
            .query_row(
                "SELECT peer_id, nonce, ciphertext FROM ratchet_enc LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(|e| ADAError::Storage(format!("verify plaintext ratchet_enc: {}", e)))?;
        if let Some((peer_id, nonce, ciphertext)) = sample {
            decrypt_chacha(&candidate_ratchet_key, &nonce, &ciphertext, peer_id.as_bytes())
                .map_err(|_| {
                    ADAError::Crypto(
                        "refusing to migrate plaintext keys.db: key does not decrypt existing ratchet state"
                            .into(),
                    )
                })?;
        }
    }

    let has_kv_table: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='kv_store')",
            [],
            |r| r.get(0),
        )
        .unwrap_or(false);
    if has_kv_table {
        let sample: Option<(String, Vec<u8>)> = conn
            .query_row(
                "SELECT key, value FROM kv_store WHERE key = 'prekeys.state.v1' OR key LIKE 'group.session.%' LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|e| ADAError::Storage(format!("verify plaintext kv secret blob: {}", e)))?;
        if let Some((key, payload)) = sample {
            if payload.len() >= 24 {
                decrypt_chacha(
                    &candidate_ratchet_key,
                    &payload[..24],
                    &payload[24..],
                    key.as_bytes(),
                )
                .map_err(|_| {
                    ADAError::Crypto(
                        "refusing to migrate plaintext keys.db: key does not decrypt existing secret blob"
                            .into(),
                    )
                })?;
            }
        }
    }

    Ok(())
}

/// Atomically migrate an existing legacy plaintext SQLite 3 database file to
/// SQLCipher AES-256-CBC encryption using `db_key`.
///
/// - No-op if `path` does not exist or is already SQLCipher-encrypted.
/// - Flushes any active WAL journal (`PRAGMA wal_checkpoint(TRUNCATE)`) first.
/// - Performs `sqlcipher_export` from a staging copy so the original file is
///   never mutated on error.
/// - Preserves `PRAGMA user_version` and runs `PRAGMA integrity_check` before
///   atomically replacing `path`.
#[cfg(feature = "sqlcipher")]
pub(crate) fn migrate_plaintext_to_sqlcipher_if_needed(
    path: &Path,
    db_key: &[u8; 32],
    verify_keys_db: bool,
    drop_virtual_tables: &[&str],
) -> Result<()> {
    if !is_plaintext_sqlite(path) {
        return Ok(());
    }

    let src_conn = Connection::open(path)
        .map_err(|e| ADAError::Storage(format!("open plaintext db for migration: {}", e)))?;
    if verify_keys_db {
        verify_plaintext_keys_db_key(&src_conn, db_key)?;
    }

    let (busy, _log, _checkpointed): (i64, i64, i64) = src_conn
        .query_row("PRAGMA wal_checkpoint(TRUNCATE);", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .map_err(|e| {
            ADAError::Storage(format!("plaintext wal_checkpoint before migration: {}", e))
        })?;
    if busy != 0 {
        return Err(ADAError::Storage(
            "plaintext database is busy during WAL checkpoint; cannot migrate safely".into(),
        ));
    }
    let user_version: u32 = src_conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap_or(0);
    drop(src_conn);

    let plain_stage = sibling_with_suffix(path, ".plain.stage.tmp");
    let enc_stage = sibling_with_suffix(path, ".sqlcipher.stage.tmp");
    remove_sqlite_sidecars(&plain_stage);
    secure_remove_file(&plain_stage);
    remove_sqlite_sidecars(&enc_stage);
    let _ = std::fs::remove_file(&enc_stage);

    std::fs::copy(path, &plain_stage)
        .map_err(|e| ADAError::Storage(format!("copy plaintext db for migration: {}", e)))?;

    let export_res: Result<()> = (|| {
        let stage_conn = Connection::open(&plain_stage)
            .map_err(|e| ADAError::Storage(format!("open plaintext staging db: {}", e)))?;

        for vt in drop_virtual_tables {
            if vt.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                stage_conn
                    .execute_batch(&format!("DROP TABLE IF EXISTS \"{}\";", vt))
                    .map_err(|e| {
                        ADAError::Storage(format!(
                            "drop virtual table {} during migration: {}",
                            vt, e
                        ))
                    })?;
            }
        }

        let enc_stage_str = enc_stage.to_str().ok_or_else(|| {
            ADAError::Storage("non-UTF-8 database path cannot be migrated to SQLCipher".into())
        })?;
        let enc_stage_escaped = enc_stage_str.replace('\'', "''");
        let key_hex: Zeroizing<String> = Zeroizing::new(hex::encode(db_key));
        let attach_sql = Zeroizing::new(format!(
            "ATTACH DATABASE '{}' AS encrypted KEY \"x'{}'\";",
            enc_stage_escaped,
            key_hex.as_str()
        ));
        stage_conn
            .execute_batch(attach_sql.as_str())
            .map_err(|e| ADAError::Storage(format!("sqlcipher ATTACH encrypted: {}", e)))?;

        {
            let mut stmt = stage_conn
                .prepare("SELECT sqlcipher_export('encrypted')")
                .map_err(|e| ADAError::Storage(format!("prepare sqlcipher_export: {}", e)))?;
            let mut rows = stmt
                .query([])
                .map_err(|e| ADAError::Storage(format!("run sqlcipher_export: {}", e)))?;
            while rows
                .next()
                .map_err(|e| ADAError::Storage(format!("step sqlcipher_export: {}", e)))?
                .is_some()
            {}
        }

        stage_conn
            .execute_batch(&format!(
                "PRAGMA encrypted.user_version = {};\nDETACH DATABASE encrypted;",
                user_version
            ))
            .map_err(|e| ADAError::Storage(format!("finalize sqlcipher_export: {}", e)))?;
        drop(stage_conn);

        if is_plaintext_sqlite(&enc_stage) {
            return Err(ADAError::Storage(
                "migration produced plaintext database instead of SQLCipher".into(),
            ));
        }

        let verify_conn = Connection::open(&enc_stage)
            .map_err(|e| ADAError::Storage(format!("open migrated SQLCipher db: {}", e)))?;
        let verify_key_sql = Zeroizing::new(format!(
            "PRAGMA key = \"x'{}'\";\nPRAGMA cipher_memory_security = ON;\n",
            key_hex.as_str()
        ));
        verify_conn
            .execute_batch(verify_key_sql.as_str())
            .map_err(|e| ADAError::Storage(format!("verify migrated PRAGMA key: {}", e)))?;
        let integrity: String = verify_conn
            .query_row("PRAGMA integrity_check;", [], |r| r.get(0))
            .map_err(|e| ADAError::Storage(format!("verify migrated integrity_check: {}", e)))?;
        if !integrity.eq_ignore_ascii_case("ok") {
            return Err(ADAError::Storage(format!(
                "migrated SQLCipher db failed integrity_check: {}",
                integrity
            )));
        }
        let migrated_ver: u32 = verify_conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .map_err(|e| ADAError::Storage(format!("verify migrated user_version: {}", e)))?;
        if migrated_ver != user_version {
            return Err(ADAError::Storage(format!(
                "migrated SQLCipher db user_version mismatch: expected {}, got {}",
                user_version, migrated_ver
            )));
        }
        drop(verify_conn);
        Ok(())
    })();

    remove_sqlite_sidecars(&plain_stage);
    secure_remove_file(&plain_stage);

    if let Err(err) = export_res {
        remove_sqlite_sidecars(&enc_stage);
        let _ = std::fs::remove_file(&enc_stage);
        return Err(err);
    }

    remove_sqlite_sidecars(&enc_stage);
    remove_sqlite_sidecars(path);

    #[cfg(unix)]
    {
        std::fs::rename(&enc_stage, path).map_err(|e| {
            let _ = std::fs::remove_file(&enc_stage);
            ADAError::Storage(format!("atomic replace plaintext db with SQLCipher: {}", e))
        })?;
    }
    #[cfg(not(unix))]
    {
        let bak_path = sibling_with_suffix(path, ".plain.bak.tmp");
        let _ = std::fs::remove_file(&bak_path);
        std::fs::rename(path, &bak_path).map_err(|e| {
            let _ = std::fs::remove_file(&enc_stage);
            ADAError::Storage(format!("backup plaintext db before replace: {}", e))
        })?;
        if let Err(e) = std::fs::rename(&enc_stage, path) {
            let _ = std::fs::rename(&bak_path, path);
            let _ = std::fs::remove_file(&enc_stage);
            return Err(ADAError::Storage(format!(
                "replace plaintext db with SQLCipher: {}",
                e
            )));
        }
        secure_remove_file(&bak_path);
    }

    tracing::info!(
        "Migrated legacy plaintext SQLite database '{}' to SQLCipher",
        path.display()
    );
    Ok(())
}

/// КРИТ-6: Applies all pending schema migrations to `conn`.
///
/// Previously this block was duplicated verbatim in both `open()` and
/// `open_encrypted()`, making it easy to miss a migration when adding V4+.
/// Now there is a single authoritative implementation.
fn apply_migrations(conn: &Connection) -> Result<()> {
    let current_version: u32 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap_or(0);

    if current_version < 1 {
        conn.execute_batch(MIGRATION_V1)
            .map_err(|e| ADAError::Storage(format!("migration v1: {}", e)))?;
        conn.execute_batch("PRAGMA user_version = 1")
            .map_err(|e| ADAError::Storage(format!("set version 1: {}", e)))?;
    }
    if current_version < 2 {
        conn.execute_batch(MIGRATION_V2)
            .map_err(|e| ADAError::Storage(format!("migration v2: {}", e)))?;
        conn.execute_batch("PRAGMA user_version = 2")
            .map_err(|e| ADAError::Storage(format!("set version 2: {}", e)))?;
    }
    if current_version < 3 {
        conn.execute_batch(MIGRATION_V3)
            .map_err(|e| ADAError::Storage(format!("migration v3: {}", e)))?;
        conn.execute_batch("PRAGMA user_version = 3")
            .map_err(|e| ADAError::Storage(format!("set version 3: {}", e)))?;
    }
    if current_version < 4 {
        conn.execute_batch(MIGRATION_V4)
            .map_err(|e| ADAError::Storage(format!("migration v4: {}", e)))?;
        conn.execute_batch("PRAGMA user_version = 4")
            .map_err(|e| ADAError::Storage(format!("set version 4: {}", e)))?;
    }
    Ok(())
}

/// Thread-safe persistent key-value store backed by SQLite.
pub struct KeyValueStore {
    writer: Mutex<Connection>,
    reader: Mutex<Connection>,
    mem: parking_lot::RwLock<std::collections::HashMap<String, Vec<u8>>>,
    persistent: bool,
    ratchet_key: [u8; 32],
}

impl Drop for KeyValueStore {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.ratchet_key.zeroize();
    }
}

impl KeyValueStore {
    pub fn in_memory() -> Self {
        let mem_conn = || Connection::open_in_memory().expect("in-memory sqlite");
        // S5 fix: use a random key even for in-memory stores — prevents accidental
        // production use with a well-known all-zeros key.
        let mut ratchet_key = [0u8; 32];
        rand::rngs::OsRng.fill_bytes(&mut ratchet_key);
        KeyValueStore {
            writer: Mutex::new(mem_conn()),
            reader: Mutex::new(mem_conn()),
            mem: parking_lot::RwLock::new(std::collections::HashMap::new()),
            persistent: false,
            ratchet_key,
        }
    }

    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| ADAError::Storage(format!("mkdir: {}", e)))?;
            }
        }
        let path_str = path.to_string_lossy().to_string();
        // S1 fix: load or generate a random per-instance ratchet encryption key
        // stored in a sidecar file — avoids deriving from the public file path.
        let rk_path = format!("{}.rk", path_str);
        let ratchet_key: [u8; 32] =
            match std::fs::read(&rk_path).ok().and_then(|v| v.try_into().ok()) {
                Some(k) => k,
                None => {
                    let mut k = [0u8; 32];
                    rand::rngs::OsRng.fill_bytes(&mut k);
                    // S1-fix: propagate write error — if the sidecar is not persisted
                    // the next open() will generate a different key, making all stored
                    // ratchet states permanently unreadable (silent data loss).
                    std::fs::write(&rk_path, k).map_err(|e| {
                        ADAError::Storage(format!("persist ratchet key '{}': {}", rk_path, e))
                    })?;
                    k
                }
            };
        let open_conn = |p: &str| -> Result<Connection> {
            let conn = Connection::open(p)
                .map_err(|e| ADAError::Storage(format!("sqlite open: {}", e)))?;
            let _ = conn.execute_batch("PRAGMA secure_delete = ON;");
            // КРИТ-6: single call to the shared migration helper
            apply_migrations(&conn)?;
            Ok(conn)
        };
        Ok(KeyValueStore {
            writer: Mutex::new(open_conn(&path_str)?),
            reader: Mutex::new(open_conn(&path_str)?),
            mem: parking_lot::RwLock::new(std::collections::HashMap::new()),
            persistent: true,
            ratchet_key,
        })
    }

    /// Open a SQLCipher-encrypted database.
    ///
    /// `db_key` is a 32-byte key used for AES-256-CBC full-file encryption
    /// by SQLCipher.  When built without the `sqlcipher` feature this falls
    /// back to a plain SQLite file (the key is ignored) — the ChaCha20-Poly1305
    /// in-row encryption layer for ratchet states is still active.
    ///
    /// # SQLCipher key format
    /// The key is passed as `PRAGMA key = "x'<64-char-hex>'"` which is the raw
    /// binary key form (not a passphrase).  This must be the very first statement
    /// executed on the connection, before any schema access.
    pub fn open_encrypted(path: impl AsRef<Path>, db_key: &[u8; 32]) -> Result<Self> {
        // Stage 2.3: Fail-closed in release builds if compiled without SQLCipher.
        #[cfg(all(not(debug_assertions), not(feature = "sqlcipher")))]
        {
            let _ = (path, db_key);
            return Err(ADAError::Storage(
                "Refusing to open keys.db unencrypted in release build without 'sqlcipher' feature"
                    .into(),
            ));
        }

        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| ADAError::Storage(format!("mkdir: {}", e)))?;
            }
        }
        let path_str = path.to_string_lossy().to_string();
        // C1 fix: derive ratchet key from db_key (Argon2id output),
        // not from the public file path. This means ratchet-state encryption
        // is tied to the user's pattern, not to a predictable constant.
        let ratchet_key = derive_ratchet_key_from_secret(db_key);

        // Copy the key wrapped in Zeroizing so the closure wipes it on drop.
        let _db_key = Zeroizing::new(*db_key);

        // One-time atomic upgrade: if an older dev build left keys.db in plaintext SQLite 3,
        // verify the key against existing AEAD records and encrypt the database into SQLCipher.
        #[cfg(feature = "sqlcipher")]
        migrate_plaintext_to_sqlcipher_if_needed(path, &_db_key, true, &[])?;

        let open_conn = |p: &str| -> Result<Connection> {
            let conn = Connection::open(p)
                .map_err(|e| ADAError::Storage(format!("sqlite open: {}", e)))?;

            // SQLCipher: PRAGMA key must be the very first statement.
            #[cfg(feature = "sqlcipher")]
            {
                let key_hex: Zeroizing<String> = Zeroizing::new(hex::encode(&*_db_key));
                let pragma = Zeroizing::new(format!(
                    "PRAGMA key = \"x'{}'\";\nPRAGMA cipher_memory_security = ON;\n",
                    key_hex.as_str()
                ));
                conn.execute_batch(pragma.as_str())
                    .map_err(|e| ADAError::Storage(format!("sqlcipher PRAGMA key: {}", e)))?;
            }
            conn.execute_batch(
                "PRAGMA secure_delete = ON;\nPRAGMA journal_mode = WAL;\nPRAGMA synchronous = NORMAL;",
            )
                .map_err(|e| ADAError::Storage(format!("PRAGMA secure_delete/WAL: {}", e)))?;

            // КРИТ-6: single call to the shared migration helper
            apply_migrations(&conn)?;
            Ok(conn)
        };
        Ok(KeyValueStore {
            writer: Mutex::new(open_conn(&path_str)?),
            reader: Mutex::new(open_conn(&path_str)?),
            mem: parking_lot::RwLock::new(std::collections::HashMap::new()),
            persistent: true,
            ratchet_key,
        })
    }

    /// Flush WAL frames back into the main database file and truncate the WAL
    /// (required before reading raw DB files for encrypted Recovery Bundle export).
    pub fn checkpoint_truncate(&self) -> Result<()> {
        if !self.persistent {
            return Ok(());
        }
        blocking_op(|| {
            let conn = self.writer.lock().unwrap_or_else(|e| e.into_inner());
            conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
                .map_err(|e| ADAError::Storage(format!("keys.db wal_checkpoint: {}", e)))
        })
    }

    /// Prune KV entries whose key starts with `prefix` and whose 8-byte little-endian
    /// Unix-second timestamp value is older than `cutoff_secs` (or legacy non-8B marker).
    pub fn prune_prefix_older_than(&self, prefix: &str, cutoff_secs: i64) -> usize {
        let like_pattern = format!("{}%", prefix);
        if self.persistent {
            blocking_op(|| {
                let conn = self.writer.lock().unwrap_or_else(|e| e.into_inner());
                let mut stmt = match conn.prepare("SELECT key, value FROM kv_store WHERE key LIKE ?1") {
                    Ok(s) => s,
                    Err(_) => return 0,
                };
                let candidates: Vec<(String, Vec<u8>)> = stmt
                    .query_map([&like_pattern], |row| {
                        Ok((row.get::<_, String>(0)?, row.get::<_, Vec<u8>>(1)?))
                    })
                    .ok()
                    .map(|rows| rows.filter_map(|r| r.ok()).collect())
                    .unwrap_or_default();
                drop(stmt);
                let mut deleted = 0usize;
                for (key, val) in candidates {
                    let is_stale = if val.len() == 8 {
                        let ts = i64::from_le_bytes(val.as_slice().try_into().unwrap_or([0; 8]));
                        ts < cutoff_secs
                    } else {
                        // Legacy marker ("1") with no timestamp — prune after migration
                        true
                    };
                    if is_stale && conn.execute("DELETE FROM kv_store WHERE key = ?1", [&key]).is_ok() {
                        deleted += 1;
                    }
                }
                deleted
            })
        } else {
            let mut mem = self.mem.write();
            let before = mem.len();
            mem.retain(|k, v| {
                if !k.starts_with(prefix) {
                    return true;
                }
                if v.len() == 8 {
                    let ts = i64::from_le_bytes(v.as_slice().try_into().unwrap_or([0; 8]));
                    ts >= cutoff_secs
                } else {
                    false
                }
            });
            before.saturating_sub(mem.len())
        }
    }

    pub fn set(&self, key: &str, value: Vec<u8>) -> Result<()> {
        if self.persistent {
            blocking_op(|| {
                let conn = self.writer.lock().unwrap_or_else(|e| e.into_inner());
                conn.execute(
                    "INSERT INTO kv_store (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    params![key, &value],
                ).map_err(|e| ADAError::Storage(e.to_string()))?;
                Ok(())
            })
        } else {
            self.mem.write().insert(key.to_string(), value);
            Ok(())
        }
    }

    pub fn get(&self, key: &str) -> Option<Vec<u8>> {
        if self.persistent {
            blocking_op(|| {
                let conn = self.reader.lock().unwrap_or_else(|e| e.into_inner());
                conn.query_row("SELECT value FROM kv_store WHERE key = ?1", [key], |row| {
                    row.get::<_, Vec<u8>>(0)
                })
                .optional()
                .ok()
                .flatten()
            })
        } else {
            self.mem.read().get(key).cloned()
        }
    }

    pub fn delete(&self, key: &str) {
        if self.persistent {
            blocking_op(|| {
                // СРЕД-7: propagate / log errors instead of silently discarding them.
                // A failed DELETE on a ratchet key or OPK could lead to key reuse.
                match self.writer.lock() {
                    Ok(conn) => {
                        if let Err(e) = conn.execute("DELETE FROM kv_store WHERE key = ?1", [key]) {
                            tracing::error!("[storage] DELETE failed for key '{}': {}", key, e);
                        }
                    }
                    Err(e) => {
                        tracing::error!("[storage] writer lock poisoned on DELETE for key '{}': {}", key, e);
                    }
                }
            })
        } else {
            self.mem.write().remove(key);
        }
    }

    pub fn set_json<T: Serialize>(&self, key: &str, value: &T) -> Result<()> {
        let bytes = serde_json::to_vec(value).map_err(ADAError::Json)?;
        self.set(key, bytes)
    }

    pub fn get_json<T: for<'de> Deserialize<'de>>(&self, key: &str) -> Result<Option<T>> {
        match self.get(key) {
            Some(bytes) => Ok(Some(
                serde_json::from_slice(&bytes).map_err(ADAError::Json)?,
            )),
            None => Ok(None),
        }
    }

    /// Return all keys that start with the given prefix.
    /// Append a finished call to the persistent call log.
    ///
    /// Parameters match the `call_log` table columns.  The method is a no-op on
    /// in-memory stores (tests) — they don't run migrations so the table doesn't
    /// exist and the call would error.
    pub fn save_call_log_entry(
        &self,
        call_id: &str,
        peer_id: &str,
        direction: &str,
        has_video: bool,
        duration_secs: i64,
        started_at: i64,
        ended_at: i64,
        reason: &str,
    ) {
        if !self.persistent {
            return;
        }
        blocking_op(|| {
            if let Ok(conn) = self.writer.lock() {
                let _ = conn.execute(
                    "INSERT OR IGNORE INTO call_log \
                     (call_id, peer_id, direction, has_video, duration_secs, \
                      started_at, ended_at, reason) \
                     VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
                    params![
                        call_id,
                        peer_id,
                        direction,
                        if has_video { 1i64 } else { 0i64 },
                        duration_secs,
                        started_at,
                        ended_at,
                        reason,
                    ],
                );
            }
        });
    }

    /// Return up to `limit` most-recent call log entries as a JSON array.
    ///
    /// Schema: `[{"call_id":"HEX","peer_id":"B64","direction":"outgoing"|"incoming",
    ///           "has_video":bool,"duration_secs":N,"started_at":N,"ended_at":N,
    ///           "reason":"..."}]`
    pub fn get_call_history_json(&self, limit: usize) -> String {
        if !self.persistent {
            return "[]".to_string();
        }
        blocking_op(|| {
            let conn = match self.reader.lock() {
                Ok(c) => c,
                Err(_) => return "[]".to_string(),
            };
            let mut stmt = match conn.prepare(
                "SELECT call_id, peer_id, direction, has_video, duration_secs, \
                        started_at, ended_at, reason \
                 FROM call_log ORDER BY ended_at DESC LIMIT ?1",
            ) {
                Ok(s) => s,
                Err(_) => return "[]".to_string(),
            };
            let rows = stmt.query_map([limit as i64], |row| {
                Ok(serde_json::json!({
                    "call_id":       row.get::<_, String>(0)?,
                    "peer_id":       row.get::<_, String>(1)?,
                    "direction":     row.get::<_, String>(2)?,
                    "has_video":     row.get::<_, i64>(3)? != 0,
                    "duration_secs": row.get::<_, i64>(4)?,
                    "started_at":    row.get::<_, i64>(5)?,
                    "ended_at":      row.get::<_, i64>(6)?,
                    "reason":        row.get::<_, String>(7)?,
                }))
            });
            match rows {
                Ok(iter) => {
                    let arr: Vec<serde_json::Value> = iter.filter_map(|r| r.ok()).collect();
                    serde_json::to_string(&arr).unwrap_or_else(|_| "[]".to_string())
                }
                Err(_) => "[]".to_string(),
            }
        })
    }

    /// Persist a DTN Store-and-Forward bundle in the encrypted database.
    pub fn save_dtn_bundle(
        &self,
        bundle_id: &str,
        recipient_id: &[u8; 32],
        msg_id: u16,
        payload: &[u8],
        created_at_secs: u64,
        ttl_secs: u64,
        priority: i32,
    ) -> Result<()> {
        if !self.persistent {
            return Ok(());
        }
        blocking_op(|| {
            let conn = self
                .writer
                .lock()
                .map_err(|_| ADAError::Storage("writer lock".into()))?;
            conn.execute(
                "INSERT OR REPLACE INTO dtn_bundles \
                 (bundle_id, recipient_id, msg_id, payload, created_at_secs, ttl_secs, priority, retry_count) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0)",
                params![
                    bundle_id,
                    recipient_id.as_slice(),
                    msg_id as i64,
                    payload,
                    created_at_secs as i64,
                    ttl_secs as i64,
                    priority,
                ],
            )
            .map_err(|e| ADAError::Storage(format!("save_dtn_bundle: {e}")))?;
            Ok(())
        })
    }
}

/// A persisted DTN (Delay-Tolerant Networking) bundle stored in SQLite.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistedDtnBundle {
    pub bundle_id: String,
    pub recipient_id: [u8; 32],
    pub msg_id: u16,
    pub payload: Vec<u8>,
    pub created_at_secs: u64,
    pub ttl_secs: u64,
    pub priority: i32,
    pub retry_count: i32,
}

impl KeyValueStore {
    /// Load all persisted DTN bundles waiting for a specific recipient.
    pub fn load_dtn_bundles_for_recipient(
        &self,
        recipient_id: &[u8; 32],
    ) -> Result<Vec<PersistedDtnBundle>> {
        if !self.persistent {
            return Ok(Vec::new());
        }
        blocking_op(|| {
            let conn = self
                .reader
                .lock()
                .map_err(|_| ADAError::Storage("reader lock".into()))?;
            let mut stmt = conn
                .prepare(
                    "SELECT bundle_id, recipient_id, msg_id, payload, created_at_secs, ttl_secs, priority, retry_count \
                     FROM dtn_bundles WHERE recipient_id = ?1 ORDER BY priority DESC, created_at_secs ASC",
                )
                .map_err(|e| ADAError::Storage(format!("load_dtn_bundles: {e}")))?;

            let rows = stmt
                .query_map([recipient_id.as_slice()], |row| {
                    let rec_vec: Vec<u8> = row.get(1)?;
                    let mut rec_bytes = [0u8; 32];
                    if rec_vec.len() == 32 {
                        rec_bytes.copy_from_slice(&rec_vec);
                    }
                    Ok(PersistedDtnBundle {
                        bundle_id: row.get(0)?,
                        recipient_id: rec_bytes,
                        msg_id: row.get::<_, i64>(2)? as u16,
                        payload: row.get(3)?,
                        created_at_secs: row.get::<_, i64>(4)? as u64,
                        ttl_secs: row.get::<_, i64>(5)? as u64,
                        priority: row.get(6)?,
                        retry_count: row.get(7)?,
                    })
                })
                .map_err(|e| ADAError::Storage(format!("query_map: {e}")))?;

            let mut out = Vec::new();
            for r in rows {
                if let Ok(b) = r {
                    out.push(b);
                }
            }
            Ok(out)
        })
    }

    /// Delete a drained DTN bundle from persistent storage.
    pub fn delete_dtn_bundle(&self, bundle_id: &str) -> Result<()> {
        if !self.persistent {
            return Ok(());
        }
        blocking_op(|| {
            let conn = self
                .writer
                .lock()
                .map_err(|_| ADAError::Storage("writer lock".into()))?;
            conn.execute(
                "DELETE FROM dtn_bundles WHERE bundle_id = ?1",
                params![bundle_id],
            )
            .map_err(|e| ADAError::Storage(format!("delete_dtn_bundle: {e}")))?;
            Ok(())
        })
    }

    /// Delete all persisted DTN bundles matching `(recipient_id, msg_id)` after link-layer ACK.
    pub fn delete_dtn_bundles_for_recipient_msg(
        &self,
        recipient_id: &[u8; 32],
        msg_id: u16,
    ) -> Result<usize> {
        if !self.persistent {
            return Ok(0);
        }
        blocking_op(|| {
            let conn = self
                .writer
                .lock()
                .map_err(|_| ADAError::Storage("writer lock".into()))?;
            let count = conn
                .execute(
                    "DELETE FROM dtn_bundles WHERE recipient_id = ?1 AND msg_id = ?2",
                    params![recipient_id.as_slice(), msg_id as i64],
                )
                .map_err(|e| ADAError::Storage(format!("delete_dtn_bundles_for_recipient_msg: {e}")))?;
            Ok(count)
        })
    }

    /// Purge expired DTN bundles whose created_at_secs + ttl_secs < now_secs.
    pub fn purge_expired_dtn_bundles(&self, now_secs: u64) -> Result<usize> {
        if !self.persistent {
            return Ok(0);
        }
        blocking_op(|| {
            let conn = self
                .writer
                .lock()
                .map_err(|_| ADAError::Storage("writer lock".into()))?;
            let count = conn
                .execute(
                    "DELETE FROM dtn_bundles WHERE (created_at_secs + ttl_secs) < ?1",
                    params![now_secs as i64],
                )
                .map_err(|e| ADAError::Storage(format!("purge_expired_dtn: {e}")))?;
            Ok(count)
        })
    }

    pub fn keys_with_prefix(&self, prefix: &str) -> Vec<String> {
        if self.persistent {
            let prefix_escaped = prefix
                .replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_");
            let pattern = format!("{}%", prefix_escaped);
            blocking_op(|| {
                let conn = self.reader.lock().unwrap_or_else(|e| e.into_inner());
                let result: Vec<String> =
                    match conn.prepare("SELECT key FROM kv_store WHERE key LIKE ?1 ESCAPE '\\'") {
                        Err(_) => vec![],
                        Ok(mut stmt) => match stmt
                            .query_map([pattern.as_str()], |row| row.get::<_, String>(0))
                        {
                            Ok(rows) => rows.filter_map(|r| r.ok()).collect(),
                            Err(_) => vec![],
                        },
                    };
                result
            })
        } else {
            self.mem
                .read()
                .keys()
                .filter(|k| k.starts_with(prefix))
                .cloned()
                .collect()
        }
    }

    pub fn delete_ratchet_enc(&self, peer_id: &str) -> Result<()> {
        if self.persistent {
            blocking_op(|| {
                let conn = self.writer.lock().unwrap_or_else(|e| e.into_inner());
                conn.execute(
                    "DELETE FROM ratchet_enc WHERE peer_id = ?1",
                    params![peer_id],
                )
                .map_err(|e| ADAError::Storage(e.to_string()))
                .map(|_| ())
            })
        } else {
            self.mem.write().remove(&format!("ratchet_enc.{}", peer_id));
            Ok(())
        }
    }

    pub fn save_ratchet_enc(&self, peer_id: &str, state_bytes: &[u8]) -> Result<()> {
        let (nonce, ciphertext) =
            encrypt_chacha(&self.ratchet_key, state_bytes, peer_id.as_bytes())?;
        let now = unix_now();
        if self.persistent {
            blocking_op(|| {
                let conn = self.writer.lock().unwrap_or_else(|e| e.into_inner());
                conn.execute(
                    "INSERT INTO ratchet_enc (peer_id, nonce, ciphertext, updated_at) VALUES (?1, ?2, ?3, ?4) ON CONFLICT(peer_id) DO UPDATE SET nonce = excluded.nonce, ciphertext = excluded.ciphertext, updated_at = excluded.updated_at",
                    params![peer_id, &nonce[..], &ciphertext[..], now],
                ).map_err(|e| ADAError::Storage(e.to_string())).map(|_| ())
            })
        } else {
            self.mem
                .write()
                .insert(format!("ratchet_enc.{}", peer_id), state_bytes.to_vec());
            Ok(())
        }
    }

    pub fn load_ratchet_enc(&self, peer_id: &str) -> Result<Option<Vec<u8>>> {
        if !self.persistent {
            return Ok(self
                .mem
                .read()
                .get(&format!("ratchet_enc.{}", peer_id))
                .cloned());
        }
        let row: Option<(Vec<u8>, Vec<u8>)> = blocking_op(|| {
            let conn = self.reader.lock().unwrap_or_else(|e| e.into_inner());
            conn.query_row(
                "SELECT nonce, ciphertext FROM ratchet_enc WHERE peer_id = ?1",
                [peer_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(|e| ADAError::Storage(e.to_string()))
        })?;
        match row {
            None => Ok(None),
            Some((nonce, ciphertext)) => {
                let plain =
                    decrypt_chacha(&self.ratchet_key, &nonce, &ciphertext, peer_id.as_bytes())?;
                Ok(Some(plain))
            }
        }
    }

    /// Encrypt and persist an arbitrary sensitive state blob under `key` using
    /// XChaCha20-Poly1305 keyed by `self.ratchet_key` (with `key` as AAD).
    pub fn save_secret_blob(&self, key: &str, plaintext: &[u8]) -> Result<()> {
        let (nonce, ciphertext) = encrypt_chacha(&self.ratchet_key, plaintext, key.as_bytes())?;
        let mut payload = Vec::with_capacity(nonce.len() + ciphertext.len());
        payload.extend_from_slice(&nonce);
        payload.extend_from_slice(&ciphertext);
        self.set(key, payload)
    }

    /// Load and decrypt a sensitive state blob previously stored with [`Self::save_secret_blob`].
    pub fn load_secret_blob(&self, key: &str) -> Result<Option<zeroize::Zeroizing<Vec<u8>>>> {
        let Some(payload) = self.get(key) else {
            return Ok(None);
        };
        if payload.len() < 24 {
            return Err(ADAError::Storage(format!(
                "corrupt secret blob for key '{}': truncated nonce",
                key
            )));
        }
        let plain = decrypt_chacha(
            &self.ratchet_key,
            &payload[..24],
            &payload[24..],
            key.as_bytes(),
        )?;
        Ok(Some(zeroize::Zeroizing::new(plain)))
    }

    /// Return all peer base64 IDs that have a persisted ratchet state.
    /// Used at startup to load sessions for peers who sent us messages
    /// but whose PublicBundle was never saved (no QR scan).
    pub fn list_ratchet_peer_ids(&self) -> Vec<String> {
        if !self.persistent {
            return self
                .mem
                .read()
                .keys()
                .filter_map(|k| k.strip_prefix("ratchet_enc.").map(|s| s.to_string()))
                .collect();
        }
        blocking_op(|| {
            let conn = self.reader.lock().unwrap_or_else(|e| e.into_inner());
            let mut stmt = match conn.prepare("SELECT peer_id FROM ratchet_enc") {
                Ok(s) => s,
                Err(_) => return vec![],
            };
            stmt.query_map([], |r| r.get::<_, String>(0))
                .map(|rows| rows.filter_map(|r| r.ok()).collect())
                .unwrap_or_default()
        })
    }
}

/// Encrypt with XChaCha20-Poly1305 (192-bit random nonce — negligible collision probability).
fn encrypt_chacha(key: &[u8; 32], plaintext: &[u8], aad: &[u8]) -> Result<([u8; 24], Vec<u8>)> {
    let cipher = XChaCha20Poly1305::new(key.into());
    use rand::Rng;
    let nonce_bytes: [u8; 24] = rand::rngs::OsRng.gen();
    let nonce = XNonce::from_slice(&nonce_bytes);
    let ciphertext = cipher
        .encrypt(
            nonce,
            AeadPayload {
                msg: plaintext,
                aad,
            },
        )
        .map_err(|_| ADAError::Crypto("XChaCha20 encrypt failed".into()))?;
    Ok((nonce_bytes, ciphertext))
}

/// Decrypt ratchet state — handles both legacy 12-byte (ChaCha20) and current
/// 24-byte (XChaCha20) nonces so existing records migrate transparently on
/// the next save.
fn decrypt_chacha(key: &[u8; 32], nonce: &[u8], ciphertext: &[u8], aad: &[u8]) -> Result<Vec<u8>> {
    match nonce.len() {
        12 => {
            // Legacy ChaCha20-Poly1305 record — decrypted and re-encrypted as
            // XChaCha20-Poly1305 on the next save_ratchet_enc call.
            let cipher = ChaCha20Poly1305::new(key.into());
            let n = ChaNonce::from_slice(nonce);
            cipher
                .decrypt(
                    n,
                    AeadPayload {
                        msg: ciphertext,
                        aad,
                    },
                )
                .map_err(|_| ADAError::Crypto("ChaCha20 decrypt failed (tampered?)".into()))
        }
        24 => {
            let cipher = XChaCha20Poly1305::new(key.into());
            let n = XNonce::from_slice(nonce);
            cipher
                .decrypt(
                    n,
                    AeadPayload {
                        msg: ciphertext,
                        aad,
                    },
                )
                .map_err(|_| ADAError::Crypto("XChaCha20 decrypt failed (tampered?)".into()))
        }
        n => Err(ADAError::Crypto(format!("bad nonce len: {}", n))),
    }
}

/// C1 fix: derive ratchet-encryption key from a secret (the SQLCipher db_key).
/// The db_key is Argon2id output — high entropy, tied to the user's pattern.
fn derive_ratchet_key_from_secret(secret: &[u8; 32]) -> [u8; 32] {
    use hkdf::Hkdf;
    use sha2::Sha256;
    // secret as HKDF IKM (high-entropy key material), no salt needed.
    let hk = Hkdf::<Sha256>::new(None, secret);
    let mut key = [0u8; 32];
    // 32 bytes is always within HKDF-SHA256's output limit (8160 bytes), so expand() is infallible.
    let _ = hk.expand(b"ada/ratchet-enc/v1", &mut key);
    key
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

pub struct IdentityStore {
    kv: Arc<KeyValueStore>,
}

const ARGON2_MEM_KIB: u32 = 64 * 1024; // H-NEW-2 fix: align with pattern_auth.rs (was 32 MiB / t=2)
const ARGON2_ITERS: u32 = 3;
const ARGON2_PARALLEL: u32 = 1;

impl IdentityStore {
    pub fn new(kv: Arc<KeyValueStore>) -> Self {
        IdentityStore { kv }
    }

    /// Access the underlying key-value store for low-level byte storage.
    pub(crate) fn kv(&self) -> &Arc<KeyValueStore> {
        &self.kv
    }

    pub fn save_identity(&self, identity: &Identity, passphrase: &[u8]) -> Result<()> {
        let export = identity.export_secret();
        let plaintext = Zeroizing::new(bincode::serialize(&export).map_err(ADAError::Serialization)?);
        let salt = self.load_or_create_identity_salt()?;
        let key = Zeroizing::new(derive_key_from_passphrase_with_salt(passphrase, &salt)?);
        let encrypted =
            crate::crypto::symmetric::encrypt(key.as_slice(), &plaintext, Some(b"identity"))?;
        self.kv.set_json("identity.enc", &encrypted)?;
        self.kv
            .set_json("identity.peer_id", &identity.peer_id.to_base64())?;
        Ok(())
    }

    pub fn load_identity(&self, passphrase: &[u8]) -> Result<Identity> {
        let encrypted: crate::crypto::symmetric::EncryptedData = self
            .kv
            .get_json("identity.enc")?
            .ok_or(ADAError::Identity("No identity stored".into()))?;
        let salt = self
            .kv
            .get("identity.kdf_salt")
            .ok_or(ADAError::Identity("No identity KDF salt stored".into()))?;
        let salt_arr: [u8; 32] = salt
            .try_into()
            .map_err(|_| ADAError::Identity("Identity KDF salt has wrong length".into()))?;
        let key = Zeroizing::new(derive_key_from_passphrase_with_salt(passphrase, &salt_arr)?);
        let plaintext = Zeroizing::new(crate::crypto::symmetric::decrypt(
            key.as_slice(),
            &encrypted,
            Some(b"identity"),
        )?);
        let export: IdentityExport =
            bincode::deserialize(&plaintext).map_err(ADAError::Serialization)?;
        Identity::import_secret(export)
    }

    /// Load existing KDF salt or generate + store a fresh one.
    fn load_or_create_identity_salt(&self) -> Result<[u8; 32]> {
        if let Some(existing) = self.kv.get("identity.kdf_salt") {
            if let Ok(arr) = existing.as_slice().try_into() {
                return Ok(arr);
            }
        }
        use rand::Rng;
        let salt: [u8; 32] = rand::rngs::OsRng.gen();
        self.kv.set("identity.kdf_salt", salt.to_vec())?;
        Ok(salt)
    }

    pub fn has_identity(&self) -> bool {
        self.kv.get("identity.enc").is_some()
    }

    pub fn save_peer_bundle(&self, bundle: &PublicBundle) -> Result<()> {
        let key = format!("peer.{}", bundle.peer_id.to_base64());
        self.kv.set_json(&key, bundle)
    }

    pub fn load_peer_bundle(&self, peer_id: &PeerId) -> Result<Option<PublicBundle>> {
        let key = format!("peer.{}", peer_id.to_base64());
        self.kv.get_json(&key)
    }

    /// Return all stored peer bundles (used on startup to rebuild the conversation list).
    pub fn list_peer_bundles(&self) -> Vec<PublicBundle> {
        self.kv
            .keys_with_prefix("peer.")
            .into_iter()
            .filter_map(|key| self.kv.get_json::<PublicBundle>(&key).ok().flatten())
            .collect()
    }

    /// List all peer IDs that have a saved ratchet state (even without a bundle).
    pub fn list_ratchet_peer_ids(&self) -> Vec<String> {
        self.kv.list_ratchet_peer_ids()
    }

    pub fn save_ratchet_state(&self, peer_id: &PeerId, state: &RatchetState) -> Result<()> {
        // H-NEW-1 fix: wrap serialized bytes in Zeroizing so key material is wiped on drop.
        let bytes =
            zeroize::Zeroizing::new(bincode::serialize(state).map_err(ADAError::Serialization)?);
        self.kv.save_ratchet_enc(&peer_id.to_base64(), &bytes)
    }

    pub fn delete_ratchet_state(&self, peer_id: &PeerId) -> Result<()> {
        self.kv.delete_ratchet_enc(&peer_id.to_base64())
    }

    pub fn load_ratchet_state(&self, peer_id: &PeerId) -> Result<Option<RatchetState>> {
        match self.kv.load_ratchet_enc(&peer_id.to_base64())? {
            None => Ok(None),
            Some(bytes) => {
                let bytes = Zeroizing::new(bytes);
                let state = bincode::deserialize(&bytes).map_err(ADAError::Serialization)?;
                Ok(Some(state))
            }
        }
    }
}

/// H5 fix: per-user salt variant — replaces the static-salt version.
fn derive_key_from_passphrase_with_salt(passphrase: &[u8], salt: &[u8; 32]) -> Result<[u8; 32]> {
    let params = Argon2Params::new(ARGON2_MEM_KIB, ARGON2_ITERS, ARGON2_PARALLEL, Some(32))
        .map_err(|e| ADAError::Crypto(format!("Argon2 params: {}", e)))?;
    let argon2 = Argon2::new(argon2::Algorithm::Argon2id, Argon2Version::V0x13, params);
    let mut output = [0u8; 32];
    argon2
        .hash_password_into(passphrase, salt, &mut output)
        .map_err(|e| ADAError::Crypto(format!("Argon2id: {}", e)))?;
    Ok(output)
}

// ── Chat Messages ─────────────────────────────────────────────────────────────

/// Delivery / read status for a chat message.
///
/// Status can only advance forward in this order:
/// `queued` → `sent` → `delivered` → `read`
///
/// UPSERT logic will never downgrade a status (e.g., won't overwrite `read` with `sent`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum ChatStatus {
    Queued,
    Sent,
    Delivered,
    Read,
    /// Terminal failure — max retries exhausted.
    Failed,
}

impl ChatStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            ChatStatus::Queued => "queued",
            ChatStatus::Sent => "sent",
            ChatStatus::Delivered => "delivered",
            ChatStatus::Read => "read",
            ChatStatus::Failed => "failed",
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s {
            "sent" => ChatStatus::Sent,
            "delivered" => ChatStatus::Delivered,
            "read" => ChatStatus::Read,
            "failed" => ChatStatus::Failed,
            _ => ChatStatus::Queued,
        }
    }
}

/// A single chat message record.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    /// Globally unique message ID (hex-encoded [u8;16])
    pub message_id: String,
    /// Remote peer ID (base64-encoded)
    pub peer_id: String,
    pub is_outgoing: bool,
    /// "text" | "image" | "audio" | "video" | "file" | "call_event"
    pub kind: String,
    pub body_text: Option<String>,
    pub media_name: Option<String>,
    pub media_mime: Option<String>,
    pub media_size: Option<i64>,
    /// Inline media blob (stored only when size ≤ INLINE_MEDIA_MAX_BYTES)
    pub media_blob: Option<Vec<u8>>,
    pub status: ChatStatus,
    pub created_at: i64,
    pub sent_at: Option<i64>,
    pub delivered_at: Option<i64>,
    pub read_at: Option<i64>,
}

/// Max size for inline media blob. Larger files must be chunked separately.
const INLINE_MEDIA_MAX_BYTES: usize = 256 * 1024;

impl KeyValueStore {
    /// Upsert a chat message.
    ///
    /// Status is protected by a state machine:
    /// - `read` is never overwritten.
    /// - `delivered` is not overwritten by `queued` or `sent`.
    /// - `sent` is not overwritten by `queued`.
    /// This mirrors the SQL `CASE` logic in Plex's `upsert_chat_message`.
    pub fn upsert_chat_message(&self, msg: &ChatMessage) -> Result<()> {
        if msg.message_id.trim().is_empty() {
            return Err(ADAError::Storage(
                "chat message_id must not be empty".into(),
            ));
        }
        if msg.peer_id.trim().is_empty() {
            return Err(ADAError::Storage("chat peer_id must not be empty".into()));
        }

        // Inline only if blob fits the threshold
        let inline_blob = msg
            .media_blob
            .as_ref()
            .filter(|b| b.len() <= INLINE_MEDIA_MAX_BYTES)
            .cloned();

        let now = unix_now();
        let status_str = msg.status.as_str();

        if self.persistent {
            blocking_op(|| {
                let conn = self.writer.lock().unwrap_or_else(|e| e.into_inner());
                conn.execute(
                "INSERT INTO chat_messages
                 (message_id, peer_id, is_outgoing, kind, body_text,
                  media_name, media_mime, media_size, media_blob,
                  status, created_at, sent_at, delivered_at, read_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
                 ON CONFLICT(message_id) DO UPDATE SET
                    peer_id      = excluded.peer_id,
                    is_outgoing  = excluded.is_outgoing,
                    kind         = excluded.kind,
                    body_text    = excluded.body_text,
                    media_name   = excluded.media_name,
                    media_mime   = excluded.media_mime,
                    media_size   = excluded.media_size,
                    media_blob   = COALESCE(excluded.media_blob, chat_messages.media_blob),
                    status = CASE
                        WHEN chat_messages.status = 'read'                                          THEN chat_messages.status
                        WHEN chat_messages.status = 'delivered' AND excluded.status IN ('queued','sent') THEN chat_messages.status
                        WHEN chat_messages.status = 'sent'      AND excluded.status = 'queued'      THEN chat_messages.status
                        ELSE excluded.status
                    END,
                    sent_at      = COALESCE(excluded.sent_at,      chat_messages.sent_at),
                    delivered_at = COALESCE(excluded.delivered_at, chat_messages.delivered_at),
                    read_at      = COALESCE(excluded.read_at,      chat_messages.read_at),
                    updated_at   = excluded.updated_at",
                params![
                    &msg.message_id,
                    &msg.peer_id,
                    if msg.is_outgoing { 1i32 } else { 0i32 },
                    &msg.kind,
                    &msg.body_text,
                    &msg.media_name,
                    &msg.media_mime,
                    msg.media_size,
                    inline_blob,
                    status_str,
                    msg.created_at,
                    msg.sent_at,
                    msg.delivered_at,
                    msg.read_at,
                    now,
                ],
            ).map_err(|e| ADAError::Storage(format!("upsert_chat_message: {}", e)))
            })?;
        } else {
            // In-memory fallback: directly overwrite in kv (no status protection)
            let bytes = serde_json::to_vec(msg).map_err(ADAError::Json)?;
            self.mem
                .write()
                .insert(format!("chat.{}", msg.message_id), bytes);
        }
        Ok(())
    }

    /// Load all messages for a conversation with a peer, ordered oldest-first.
    pub fn load_chat_messages(&self, peer_id: &str, limit: usize) -> Result<Vec<ChatMessage>> {
        if !self.persistent {
            let map = self.mem.read();
            let prefix = "chat.".to_string();
            let mut msgs: Vec<ChatMessage> = map
                .iter()
                .filter(|(k, _)| k.starts_with(&prefix))
                .filter_map(|(_, v)| serde_json::from_slice(v).ok())
                .filter(|m: &ChatMessage| m.peer_id == peer_id)
                .collect();
            msgs.sort_by_key(|m| m.created_at);
            msgs.truncate(limit);
            return Ok(msgs);
        }

        blocking_op(|| {
            let conn = self.reader.lock().unwrap_or_else(|e| e.into_inner());
            let mut stmt = conn
                .prepare(
                    "SELECT message_id, peer_id, is_outgoing, kind, body_text,
                        media_name, media_mime, media_size, media_blob,
                        status, created_at, sent_at, delivered_at, read_at
                 FROM chat_messages
                 WHERE peer_id = ?1
                 ORDER BY created_at ASC
                 LIMIT ?2",
                )
                .map_err(|e| ADAError::Storage(e.to_string()))?;

            let rows = stmt
                .query_map(params![peer_id, limit as i64], |row| {
                    Ok(ChatMessage {
                        message_id: row.get(0)?,
                        peer_id: row.get(1)?,
                        is_outgoing: row.get::<_, i32>(2)? != 0,
                        kind: row.get(3)?,
                        body_text: row.get(4)?,
                        media_name: row.get(5)?,
                        media_mime: row.get(6)?,
                        media_size: row.get(7)?,
                        media_blob: row.get(8)?,
                        status: ChatStatus::from_str(&row.get::<_, String>(9)?),
                        created_at: row.get(10)?,
                        sent_at: row.get(11)?,
                        delivered_at: row.get(12)?,
                        read_at: row.get(13)?,
                    })
                })
                .map_err(|e| ADAError::Storage(e.to_string()))?;

            rows.collect::<std::result::Result<Vec<_>, _>>()
                .map_err(|e| ADAError::Storage(e.to_string()))
        })
    }

    /// Mark all unread messages from a peer as read (bulk).
    pub fn mark_messages_read(&self, peer_id: &str) -> Result<usize> {
        if !self.persistent {
            return Ok(0);
        }
        let now = unix_now();
        blocking_op(|| {
            let conn = self.writer.lock().unwrap_or_else(|e| e.into_inner());
            let changed = conn
                .execute(
                    "UPDATE chat_messages
                 SET status = 'read', read_at = ?1, updated_at = ?1
                 WHERE peer_id = ?2
                   AND status != 'read'
                   AND is_outgoing = 0",
                    params![now, peer_id],
                )
                .map_err(|e| ADAError::Storage(e.to_string()))?;
            Ok(changed)
        })
    }
}

#[cfg(all(test, feature = "sqlcipher"))]
mod sqlcipher_migration_tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn migrates_legacy_plaintext_keys_db_and_rejects_wrong_key() {
        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("keys.db");
        let right_key = [0x42u8; 32];
        let wrong_key = [0x99u8; 32];
        let ratchet_key = derive_ratchet_key_from_secret(&right_key);

        // Simulate a legacy v0.5.0 plaintext SQLite keys.db (user_version = 3, WAL mode active)
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(MIGRATION_V1).unwrap();
            conn.execute_batch(MIGRATION_V2).unwrap();
            conn.execute_batch(MIGRATION_V3).unwrap();
            conn.execute_batch("PRAGMA user_version = 3;").unwrap();

            conn.execute(
                "INSERT INTO kv_store (key, value) VALUES (?1, ?2)",
                params!["peer.alice", b"bundle-bytes".as_slice()],
            )
            .unwrap();

            let (nonce, ct) =
                encrypt_chacha(&ratchet_key, b"secret-ratchet-state", b"alice_peer").unwrap();
            conn.execute(
                "INSERT INTO ratchet_enc (peer_id, nonce, ciphertext, updated_at) VALUES (?1, ?2, ?3, ?4)",
                params!["alice_peer", nonce.as_slice(), ct.as_slice(), 1700000000i64],
            )
            .unwrap();

            conn.execute(
                "INSERT INTO chat_messages (message_id, peer_id, is_outgoing, kind, body_text, status, created_at, updated_at)
                 VALUES ('m1', 'alice_peer', 1, 'text', 'hello from 0.5.0', 'delivered', 1700000001, 1700000001)",
                [],
            )
            .unwrap();
        }

        assert!(is_plaintext_sqlite(&db_path));

        // 1. Wrong pattern key must be rejected WITHOUT encrypting/corrupting the plaintext DB.
        let wrong_err = KeyValueStore::open_encrypted(&db_path, &wrong_key);
        assert!(wrong_err.is_err(), "wrong key must not migrate plaintext keys.db");
        assert!(
            is_plaintext_sqlite(&db_path),
            "plaintext keys.db must remain untouched after wrong-key attempt"
        );

        // 2. Correct key migrates atomically to SQLCipher and preserves all rows + runs V4 migration.
        {
            let kv = KeyValueStore::open_encrypted(&db_path, &right_key)
                .expect("valid key should migrate plaintext keys.db to SQLCipher");
            assert!(
                !is_plaintext_sqlite(&db_path),
                "migrated keys.db must no longer have plaintext SQLite header"
            );
            assert_eq!(kv.get("peer.alice").as_deref(), Some(b"bundle-bytes".as_slice()));
            assert_eq!(
                kv.load_ratchet_enc("alice_peer").unwrap().as_deref(),
                Some(b"secret-ratchet-state".as_slice())
            );
            let msgs = kv.load_chat_messages("alice_peer", 10).unwrap();
            assert_eq!(msgs.len(), 1);
            assert_eq!(msgs[0].body_text.as_deref(), Some("hello from 0.5.0"));
        }

        // 3. Subsequent re-open works via fast path, and wrong key is rejected by SQLCipher.
        let kv2 = KeyValueStore::open_encrypted(&db_path, &right_key).unwrap();
        assert_eq!(kv2.get("peer.alice").as_deref(), Some(b"bundle-bytes".as_slice()));
        drop(kv2);
        assert!(KeyValueStore::open_encrypted(&db_path, &wrong_key).is_err());
    }
}
