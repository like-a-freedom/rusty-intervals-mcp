use super::types::IntentOutput;
use crate::metrics;
use crate::state_store::{StateStore, StateStoreError};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use sha2::{Digest, Sha256};
use std::time::Duration;
use thiserror::Error;

const MAX_GLOBAL_UNRESOLVED_OPERATIONS: i64 = 1024;
const MAX_ACTIVE_PER_TENANT: i64 = 16;
const MAX_UNKNOWN_PER_TENANT: i64 = 128;
const MAX_COMPLETED_PER_TENANT: i64 = 2048;
const DEFAULT_COMPLETED_TTL: Duration = Duration::from_hours(24);
const SCOPE_HASH_DOMAIN: &[u8] = b"intervals-icu-mcp:operation-scope:v1\0";
const TENANT_HASH_DOMAIN: &[u8] = b"intervals-icu-mcp:operation-tenant:v1\0";
const FINGERPRINT_HASH_DOMAIN: &[u8] = b"intervals-icu-mcp:operation-fingerprint:v1\0";
const OWNER_HASH_DOMAIN: &[u8] = b"intervals-icu-mcp:operation-owner:v1\0";

#[derive(Debug, Clone, Copy)]
pub(crate) enum QuotaKind {
    ActivePerTenant,
    UnknownPerTenant,
    UnresolvedGlobal,
    CompletedPerTenant,
}

impl QuotaKind {
    const fn metric_label(self) -> &'static str {
        match self {
            Self::ActivePerTenant => "active_per_tenant",
            Self::UnknownPerTenant => "unknown_per_tenant",
            Self::UnresolvedGlobal => "unresolved_global",
            Self::CompletedPerTenant => "completed_per_tenant",
        }
    }
}

#[derive(Debug, Error)]
pub(crate) enum OperationJournalError {
    #[error("operation storage failed")]
    Store(#[from] StateStoreError),
    #[error("idempotency token is unavailable")]
    OwnerMismatch,
    #[error("idempotency token was already used for a different request")]
    FingerprintMismatch,
    #[error("the previous operation has an unknown outcome")]
    UnknownOutcome,
    #[error("operation journal capacity is exhausted")]
    CapacityExhausted(QuotaKind),
    #[error("stored operation result is invalid")]
    InvalidResult,
}

#[derive(Debug)]
pub(crate) enum Reservation {
    Reserved,
    Replay(Box<IntentOutput>),
}

pub(super) struct OperationStatus {
    pub state: String,
    pub partial: Option<PartialWrite>,
}

#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) enum PartialWrite {
    Annotation(String),
    CalendarV1 {
        accepted: Vec<String>,
        unknown: Vec<String>,
        not_sent: Vec<String>,
    },
}

impl PartialWrite {
    // Schema v3 originally stored a bare activity ID. Keep its encoding unchanged.
    fn encode(&self) -> Result<Vec<u8>, OperationJournalError> {
        match self {
            Self::Annotation(id) => Ok(id.as_bytes().to_vec()),
            Self::CalendarV1 { .. } => {
                serde_json::to_vec(self).map_err(|_| OperationJournalError::InvalidResult)
            }
        }
    }

    fn decode(bytes: Vec<u8>) -> Result<Self, OperationJournalError> {
        if bytes.starts_with(b"{") {
            serde_json::from_slice(&bytes).map_err(|_| OperationJournalError::InvalidResult)
        } else {
            String::from_utf8(bytes)
                .map(Self::Annotation)
                .map_err(|_| OperationJournalError::InvalidResult)
        }
    }
}

#[derive(Clone)]
pub(crate) struct OperationJournal {
    store: StateStore,
    completed_ttl: Duration,
}

impl OperationJournal {
    pub(crate) fn new(store: StateStore) -> Self {
        Self {
            store,
            completed_ttl: DEFAULT_COMPLETED_TTL,
        }
    }

    /// Do not reserve a key, revive expired results or expose another owner's operation.
    pub(super) async fn status(
        &self,
        token: &str,
        owner: Option<&str>,
    ) -> Result<Option<OperationStatus>, OperationJournalError> {
        let key = digest(SCOPE_HASH_DOMAIN, token.as_bytes());
        let owner_hash = owner.map(|v| digest(OWNER_HASH_DOMAIN, v.as_bytes()).to_vec());
        let row = self
            .store
            .run(move |db| {
                Ok(db
                    .query_row(
                        "SELECT state,annotation_nonce,annotation_ciphertext FROM idempotency_operations
                WHERE scope_hash=?1 AND owner_hash IS ?2 AND (expires_at IS NULL OR expires_at>?3)",
                        params![key.as_slice(), owner_hash, now_millis()],
                        |row| Ok((row.get::<_,String>(0)?,row.get::<_,Option<Vec<u8>>>(1)?,row.get::<_,Option<Vec<u8>>>(2)?)),
                    )
                    .optional()?)
            })
            .await
            .map_err(|error| {
                metrics::record_operation_journal_error();
                OperationJournalError::Store(error)
            })?;
        let Some((state, nonce, ciphertext)) = row else {
            return Ok(None);
        };
        let partial = match (nonce, ciphertext) {
            (Some(n), Some(c)) if state == "unknown" => {
                let plaintext = self.store.decrypt(&key, &n, &c).map_err(|error| {
                    metrics::record_operation_journal_error();
                    OperationJournalError::Store(error)
                })?;
                Some(PartialWrite::decode(plaintext).inspect_err(|_| {
                    metrics::record_operation_journal_error();
                })?)
            }
            (None, None) => None,
            _ => {
                metrics::record_operation_journal_error();
                return Err(OperationJournalError::InvalidResult);
            }
        };
        Ok(Some(OperationStatus { state, partial }))
    }

    pub(crate) async fn reserve(
        &self,
        token: &str,
        fingerprint: &str,
        owner: Option<&str>,
        tenant_scope: Option<&str>,
        legacy_token: Option<&str>,
    ) -> Result<Reservation, OperationJournalError> {
        let scope_hash = digest(SCOPE_HASH_DOMAIN, token.as_bytes());
        let legacy_scope_hash = legacy_token
            .map(|token| scoped_operation_token(None, None, token))
            .map(|token| digest(SCOPE_HASH_DOMAIN, token.as_bytes()))
            .filter(|legacy| *legacy != scope_hash);
        let fingerprint_hash = digest(FINGERPRINT_HASH_DOMAIN, fingerprint.as_bytes());
        let owner_hash = owner.map(|value| digest(OWNER_HASH_DOMAIN, value.as_bytes()).to_vec());
        let tenant_hash =
            tenant_scope.map(|value| digest(TENANT_HASH_DOMAIN, value.as_bytes()).to_vec());
        let now = now_millis();
        let reserved_at = now;

        let record = self
            .store
            .run(move |connection| {
                let transaction =
                    connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
                transaction.execute(
                    "DELETE FROM idempotency_operations WHERE state = 'completed' AND expires_at <= ?1",
                    params![now],
                )?;
                // Old STDIO records cannot establish which upstream or athlete owns a result.
                if let Some(legacy) = legacy_scope_hash
                    && transaction.query_row(
                        "SELECT EXISTS(SELECT 1 FROM idempotency_operations WHERE scope_hash = ?1)",
                        params![legacy.as_slice()],
                        |row| row.get::<_, bool>(0),
                    )?
                {
                    transaction.commit()?;
                    return Ok(StoredReservation::Unknown);
                }
                let record = transaction
                    .query_row(
                        "SELECT fingerprint_hash, owner_hash, state, result_nonce, result_ciphertext
                         FROM idempotency_operations WHERE scope_hash = ?1",
                        params![scope_hash.as_slice()],
                        |row| {
                            Ok((
                                row.get::<_, Vec<u8>>(0)?,
                                row.get::<_, Option<Vec<u8>>>(1)?,
                                row.get::<_, String>(2)?,
                                row.get::<_, Option<Vec<u8>>>(3)?,
                                row.get::<_, Option<Vec<u8>>>(4)?,
                            ))
                        },
                    )
                    .optional()?;

                if let Some((stored_fingerprint, stored_owner, state, nonce, ciphertext)) = record
                {
                    if stored_owner != owner_hash {
                        transaction.commit()?;
                        return Ok(StoredReservation::OwnerMismatch);
                    }
                    if stored_fingerprint != fingerprint_hash {
                        transaction.commit()?;
                        return Ok(StoredReservation::FingerprintMismatch);
                    }
                    let reservation = match state.as_str() {
                        "active" | "unknown" => StoredReservation::Unknown,
                        "completed" => StoredReservation::Replay {
                            nonce: nonce.ok_or(StateStoreError::InvalidTransition)?,
                            ciphertext: ciphertext.ok_or(StateStoreError::InvalidTransition)?,
                        },
                        _ => return Err(StateStoreError::InvalidTransition),
                    };
                    transaction.commit()?;
                    return Ok(reservation);
                }

                let tenant_hash_ref = tenant_hash.as_deref();
                let (active_count, unknown_count, completed_capacity_count): (i64, i64, i64) =
                    transaction.query_row(
                        "SELECT
                            (SELECT COUNT(*) FROM idempotency_operations
                             WHERE state = 'active' AND tenant_hash IS ?1),
                            (SELECT COUNT(*) FROM idempotency_operations
                             WHERE state = 'unknown' AND tenant_hash IS ?1),
                            (SELECT COUNT(*) FROM idempotency_operations
                             WHERE tenant_hash IS ?1 AND
                               (state = 'active' OR (state = 'completed' AND expires_at > ?2)))",
                        params![tenant_hash_ref, now],
                        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                    )?;
                if active_count >= MAX_ACTIVE_PER_TENANT {
                    transaction.commit()?;
                    return Ok(StoredReservation::CapacityExhausted(
                        QuotaKind::ActivePerTenant,
                    ));
                }
                if unknown_count.saturating_add(active_count) >= MAX_UNKNOWN_PER_TENANT {
                    transaction.commit()?;
                    return Ok(StoredReservation::CapacityExhausted(
                        QuotaKind::UnknownPerTenant,
                    ));
                }
                if completed_capacity_count >= MAX_COMPLETED_PER_TENANT {
                    transaction.commit()?;
                    return Ok(StoredReservation::CapacityExhausted(
                        QuotaKind::CompletedPerTenant,
                    ));
                }

                let unresolved_count: i64 = transaction.query_row(
                    "SELECT COUNT(*) FROM idempotency_operations WHERE state IN ('active', 'unknown')",
                    [],
                    |row| row.get(0),
                )?;
                if unresolved_count >= MAX_GLOBAL_UNRESOLVED_OPERATIONS {
                    transaction.commit()?;
                    return Ok(StoredReservation::CapacityExhausted(
                        QuotaKind::UnresolvedGlobal,
                    ));
                }

                transaction.execute(
                    "INSERT INTO idempotency_operations
                     (scope_hash, tenant_hash, fingerprint_hash, owner_hash, state, created_at, expires_at, result_nonce, result_ciphertext)
                     VALUES (?1, ?2, ?3, ?4, 'active', ?5, NULL, NULL, NULL)",
                    params![
                        scope_hash.as_slice(),
                        tenant_hash,
                        fingerprint_hash.as_slice(),
                        owner_hash,
                        reserved_at,
                    ],
                )?;
                transaction.commit()?;
                Ok(StoredReservation::Reserved)
            })
            .await
            .map_err(|error| {
                metrics::record_operation_journal_error();
                OperationJournalError::Store(error)
            })?;

        match record {
            StoredReservation::Reserved => Ok(Reservation::Reserved),
            StoredReservation::Unknown => Err(OperationJournalError::UnknownOutcome),
            StoredReservation::OwnerMismatch => Err(OperationJournalError::OwnerMismatch),
            StoredReservation::FingerprintMismatch => {
                Err(OperationJournalError::FingerprintMismatch)
            }
            StoredReservation::CapacityExhausted(kind) => {
                metrics::record_operation_journal_quota_rejected(kind.metric_label());
                Err(OperationJournalError::CapacityExhausted(kind))
            }
            StoredReservation::Replay { nonce, ciphertext } => {
                let plaintext = self
                    .store
                    .decrypt(&scope_hash, &nonce, &ciphertext)
                    .map_err(|error| {
                        metrics::record_operation_journal_error();
                        OperationJournalError::Store(error)
                    })?;
                let output = serde_json::from_slice(&plaintext).map_err(|_| {
                    metrics::record_operation_journal_error();
                    OperationJournalError::InvalidResult
                })?;
                Ok(Reservation::Replay(Box::new(output)))
            }
        }
    }

    /// Discard only the caller's active reservation after a proven pre-dispatch failure.
    pub(super) async fn release_unsent(
        &self,
        token: &str,
        fingerprint: &str,
        owner: Option<&str>,
    ) -> Result<(), OperationJournalError> {
        let scope_hash = digest(SCOPE_HASH_DOMAIN, token.as_bytes());
        let fingerprint_hash = digest(FINGERPRINT_HASH_DOMAIN, fingerprint.as_bytes());
        let owner_hash = owner.map(|value| digest(OWNER_HASH_DOMAIN, value.as_bytes()).to_vec());
        self.store.run(move |db| {
            let removed = db.execute(
                "DELETE FROM idempotency_operations
                 WHERE scope_hash = ?1 AND fingerprint_hash = ?2 AND owner_hash IS ?3 AND state = 'active'",
                params![scope_hash.as_slice(), fingerprint_hash.as_slice(), owner_hash],
            )?;
            (removed == 1).ok_or(StateStoreError::InvalidTransition)
        }).await.map_err(|error| {
            metrics::record_operation_journal_error();
            OperationJournalError::Store(error)
        })
    }

    pub(crate) async fn mark_unknown(
        &self,
        token: &str,
        fingerprint: &str,
        owner: Option<&str>,
    ) -> Result<(), OperationJournalError> {
        self.record_uncertain(token, fingerprint, owner, None).await
    }

    pub(super) async fn record_uncertain(
        &self,
        token: &str,
        fingerprint: &str,
        owner: Option<&str>,
        partial: Option<&PartialWrite>,
    ) -> Result<(), OperationJournalError> {
        let scope_hash = digest(SCOPE_HASH_DOMAIN, token.as_bytes());
        let fingerprint_hash = digest(FINGERPRINT_HASH_DOMAIN, fingerprint.as_bytes());
        let owner_hash = owner.map(|value| digest(OWNER_HASH_DOMAIN, value.as_bytes()).to_vec());

        let (nonce, ciphertext) = partial
            .map(PartialWrite::encode)
            .transpose()
            .inspect_err(|_| {
                metrics::record_operation_journal_error();
            })?
            .map(|bytes| self.store.encrypt(&scope_hash, &bytes))
            .transpose()
            .map_err(|error| {
                metrics::record_operation_journal_error();
                OperationJournalError::Store(error)
            })?
            .unzip();
        self.store
            .run(move |connection| {
                let updated = connection.execute(
                    "UPDATE idempotency_operations SET state = 'unknown',annotation_nonce=?4,annotation_ciphertext=?5
                     WHERE scope_hash = ?1 AND fingerprint_hash = ?2 AND owner_hash IS ?3 AND state = 'active'",
                    params![scope_hash.as_slice(), fingerprint_hash.as_slice(), owner_hash,nonce,ciphertext],
                )?;
                (updated == 1).ok_or(StateStoreError::InvalidTransition)
            })
            .await
            .map_err(|error| {
                metrics::record_operation_journal_error();
                OperationJournalError::Store(error)
            })?;
        self.refresh_unknown_metrics().await;
        Ok(())
    }

    pub(crate) async fn refresh_unknown_metrics(&self) {
        // Process-wide gauges describe one database. Serialize reads through publication,
        // even if separate SQLite connections share that database.
        static REFRESH_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let result = self.store.run(|connection| {
            let _refresh = REFRESH_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let (count, oldest_created_at) = connection.query_row(
                "SELECT COUNT(*), MIN(created_at) FROM idempotency_operations WHERE state = 'unknown'",
                [],
                |row| {
                    let count = u64::try_from(row.get::<_, i64>(0)?).unwrap_or(0);
                    Ok((count, row.get::<_, Option<i64>>(1)?))
                },
            )?;
            metrics::publish_operation_journal_unknown_snapshot(count, oldest_created_at);
            Ok(())
        }).await;

        if result.is_err() {
            metrics::record_operation_journal_error();
            tracing::warn!("failed to refresh operation journal metrics");
        }
    }

    pub(crate) async fn complete(
        &self,
        token: &str,
        fingerprint: &str,
        owner: Option<&str>,
        output: &IntentOutput,
    ) -> Result<(), OperationJournalError> {
        let scope_hash = digest(SCOPE_HASH_DOMAIN, token.as_bytes());
        let fingerprint_hash = digest(FINGERPRINT_HASH_DOMAIN, fingerprint.as_bytes());
        let owner_hash = owner.map(|value| digest(OWNER_HASH_DOMAIN, value.as_bytes()).to_vec());
        let plaintext = serde_json::to_vec(output).map_err(|_| {
            metrics::record_operation_journal_error();
            OperationJournalError::InvalidResult
        })?;
        let (nonce, ciphertext) = self
            .store
            .encrypt(&scope_hash, &plaintext)
            .map_err(|error| {
                metrics::record_operation_journal_error();
                OperationJournalError::Store(error)
            })?;
        let completed_at = now_millis();
        let expires_at = completed_at.saturating_add(duration_millis(self.completed_ttl));

        self.store
            .run(move |connection| {
                let transaction =
                    connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
                let updated = transaction.execute(
                    "UPDATE idempotency_operations
                     SET state = 'completed', expires_at = ?1, result_nonce = ?2, result_ciphertext = ?3
                     WHERE scope_hash = ?4 AND fingerprint_hash = ?5 AND owner_hash IS ?6 AND state = 'active'",
                    params![
                        expires_at,
                        nonce,
                        ciphertext,
                        scope_hash.as_slice(),
                        fingerprint_hash.as_slice(),
                        owner_hash,
                    ],
                )?;
                if updated != 1 {
                    return Err(StateStoreError::InvalidTransition);
                }
                transaction.commit()?;
                Ok(())
            })
            .await
            .map_err(|error| {
                metrics::record_operation_journal_error();
                OperationJournalError::Store(error)
            })?;
        Ok(())
    }
}

#[derive(Debug)]
enum StoredReservation {
    Reserved,
    Unknown,
    OwnerMismatch,
    FingerprintMismatch,
    CapacityExhausted(QuotaKind),
    Replay { nonce: Vec<u8>, ciphertext: Vec<u8> },
}

pub(super) fn scoped_operation_token(
    base_url: Option<&str>,
    athlete_id: Option<&str>,
    token: &str,
) -> String {
    let scope = serde_json::json!([base_url, athlete_id, token]).to_string();
    hex::encode(Sha256::digest(scope.as_bytes()))
}

fn digest(domain: &[u8], value: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(domain);
    hasher.update(value);
    hasher.finalize().into()
}

fn now_millis() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn duration_millis(duration: Duration) -> i64 {
    i64::try_from(duration.as_millis()).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;

    #[test]
    fn reservation_does_not_embed_completed_output() {
        assert!(size_of::<Reservation>() < size_of::<IntentOutput>());
    }

    #[tokio::test]
    async fn only_an_exact_active_reservation_can_be_released() {
        let directory = tempfile::tempdir().unwrap();
        let store = StateStore::open(directory.path().join("operations.sqlite3"), [3; 32]).unwrap();
        let journal = OperationJournal::new(store);
        let reserve = || journal.reserve("key", "body", Some("alice"), Some("tenant"), None);
        reserve().await.unwrap();
        for (fingerprint, owner) in [
            ("other", Some("alice")),
            ("body", None),
            ("body", Some("bob")),
        ] {
            assert!(
                journal
                    .release_unsent("key", fingerprint, owner)
                    .await
                    .is_err()
            );
        }
        journal
            .release_unsent("key", "body", Some("alice"))
            .await
            .unwrap();
        assert!(matches!(reserve().await, Ok(Reservation::Reserved)));
        journal
            .mark_unknown("key", "body", Some("alice"))
            .await
            .unwrap();
        assert!(
            journal
                .release_unsent("key", "body", Some("alice"))
                .await
                .is_err()
        );
        assert!(matches!(
            reserve().await,
            Err(OperationJournalError::UnknownOutcome)
        ));
    }

    #[tokio::test]
    async fn partial_annotation_is_private_to_the_original_owner() {
        let directory = tempfile::tempdir().unwrap();
        let store = StateStore::open(directory.path().join("operations.sqlite3"), [3; 32]).unwrap();
        let journal = OperationJournal::new(store.clone());
        journal
            .reserve("key", "body", Some("alice"), Some("tenant"), None)
            .await
            .unwrap();
        journal
            .record_uncertain(
                "key",
                "body",
                Some("alice"),
                Some(&PartialWrite::Annotation("i7001".into())),
            )
            .await
            .unwrap();
        for other in [None, Some("bob")] {
            assert!(journal.status("key", other).await.unwrap().is_none());
        }
        let status = journal.status("key", Some("alice")).await.unwrap().unwrap();
        assert_eq!(
            status.partial,
            Some(PartialWrite::Annotation("i7001".into()))
        );
        assert_eq!(status.state, "unknown");
        store
            .run(|db| {
                let data: Vec<u8> = db.query_row(
                    "SELECT annotation_ciphertext FROM idempotency_operations",
                    [],
                    |r| r.get(0),
                )?;
                assert_ne!(data, b"i7001");
                Ok(())
            })
            .await
            .unwrap();
    }

    #[test]
    fn status_decrypt_failure_records_journal_error_metric() {
        let recorder = metrics_exporter_prometheus::PrometheusBuilder::new()
            .set_buckets(&[1.0])
            .unwrap()
            .build_recorder();
        let handle = recorder.handle();
        ::metrics::with_local_recorder(&recorder, || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let directory = tempfile::tempdir().unwrap();
                    let store =
                        StateStore::open(directory.path().join("operations.sqlite3"), [3; 32])
                            .unwrap();
                    let journal = OperationJournal::new(store.clone());
                    journal
                        .reserve("key", "body", Some("alice"), Some("tenant"), None)
                        .await
                        .unwrap();
                    journal
                        .record_uncertain(
                            "key",
                            "body",
                            Some("alice"),
                            Some(&PartialWrite::Annotation("i7001".into())),
                        )
                        .await
                        .unwrap();
                    store
                        .run(|db| {
                            db.execute(
                                "UPDATE idempotency_operations SET annotation_ciphertext = X'00'",
                                [],
                            )?;
                            Ok(())
                        })
                        .await
                        .unwrap();
                    assert!(journal.status("key", Some("alice")).await.is_err());
                })
        });
        let rendered = handle.render();
        assert!(
            rendered
                .lines()
                .any(|line| line == "intervals_icu_mcp_operation_journal_errors_total 1"),
            "corrupt journal read must be counted: {rendered}"
        );
    }

    #[tokio::test]
    async fn completed_operation_replays_until_expired_then_can_be_reserved_again() {
        let directory = tempfile::tempdir().unwrap();
        let store = StateStore::open(directory.path().join("operations.sqlite3"), [3; 32]).unwrap();
        let journal = OperationJournal::new(store.clone());
        let reserve = || journal.reserve("token", "fingerprint", None, Some("tenant"), None);
        std::assert_matches!(reserve().await.unwrap(), Reservation::Reserved);
        journal
            .complete(
                "token",
                "fingerprint",
                None,
                &IntentOutput::markdown("saved"),
            )
            .await
            .unwrap();
        std::assert_matches!(reserve().await.unwrap(), Reservation::Replay(_));

        store
            .run(|connection| {
                connection.execute("UPDATE idempotency_operations SET expires_at = 0", [])?;
                Ok(())
            })
            .await
            .unwrap();
        std::assert_matches!(reserve().await.unwrap(), Reservation::Reserved);
    }

    #[tokio::test]
    async fn global_unresolved_limit_counts_legacy_rows_without_tenant_hash() {
        let directory = tempfile::tempdir().unwrap();
        let store = StateStore::open(directory.path().join("operations.sqlite3"), [3; 32]).unwrap();
        let seed_store = store.clone();
        seed_store
            .run(|connection| {
                let transaction = connection.transaction()?;
                for index in 0..MAX_GLOBAL_UNRESOLVED_OPERATIONS {
                    let mut scope_hash = [0u8; 32];
                    scope_hash[..8].copy_from_slice(&(index as u64).to_be_bytes());
                    transaction.execute(
                        "INSERT INTO idempotency_operations
                         (scope_hash, fingerprint_hash, state, created_at)
                         VALUES (?1, ?2, 'unknown', 0)",
                        params![scope_hash.as_slice(), [0u8; 32].as_slice()],
                    )?;
                }
                transaction.commit()?;
                Ok(())
            })
            .await
            .unwrap();

        let journal = OperationJournal::new(store);
        let result = journal
            .reserve(
                "new-operation",
                "fingerprint",
                None,
                Some("new-tenant"),
                None,
            )
            .await;

        std::assert_matches!(
            result,
            Err(OperationJournalError::CapacityExhausted(
                QuotaKind::UnresolvedGlobal
            ))
        );
    }

    #[tokio::test]
    async fn active_reservations_preserve_per_tenant_unknown_capacity() {
        let directory = tempfile::tempdir().unwrap();
        let store = StateStore::open(directory.path().join("operations.sqlite3"), [4; 32]).unwrap();
        let tenant_hash = digest(TENANT_HASH_DOMAIN, b"tenant-a");
        let seed_store = store.clone();
        seed_store
            .run(move |connection| {
                let transaction = connection.transaction()?;
                for index in 0..(MAX_UNKNOWN_PER_TENANT - 1) {
                    let mut scope_hash = [0u8; 32];
                    scope_hash[..8].copy_from_slice(&(index + 1).to_be_bytes());
                    transaction.execute(
                        "INSERT INTO idempotency_operations
                         (scope_hash, tenant_hash, fingerprint_hash, state, created_at)
                         VALUES (?1, ?2, ?3, 'unknown', 0)",
                        params![
                            scope_hash.as_slice(),
                            tenant_hash.as_slice(),
                            [0u8; 32].as_slice()
                        ],
                    )?;
                }
                transaction.commit()?;
                Ok(())
            })
            .await
            .unwrap();

        let journal = OperationJournal::new(store.clone());
        std::assert_matches!(
            journal
                .reserve("active-1", "fingerprint", None, Some("tenant-a"), None)
                .await,
            Ok(Reservation::Reserved)
        );
        std::assert_matches!(
            journal
                .reserve("active-2", "fingerprint", None, Some("tenant-a"), None)
                .await,
            Err(OperationJournalError::CapacityExhausted(
                QuotaKind::UnknownPerTenant
            ))
        );

        journal
            .mark_unknown("active-1", "fingerprint", None)
            .await
            .unwrap();
        let unknown_count = store
            .run(move |connection| {
                connection
                    .query_row(
                        "SELECT COUNT(*) FROM idempotency_operations
                         WHERE tenant_hash = ?1 AND state = 'unknown'",
                        params![tenant_hash.as_slice()],
                        |row| row.get::<_, i64>(0),
                    )
                    .map_err(Into::into)
            })
            .await
            .unwrap();

        assert_eq!(unknown_count, MAX_UNKNOWN_PER_TENANT);
    }
}
