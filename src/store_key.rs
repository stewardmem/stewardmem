use std::path::Path;

use rusqlite::Connection;

use crate::audit::{self, ChainKeyError};

pub fn load_key_beside(store: &Path) -> Result<(), ChainKeyError> {
    let folder = store.parent().unwrap_or_else(|| Path::new("."));
    let named = ["BRAIN_AUDIT_CHAIN_KEY", "BRAIN_AUDIT_CHAIN_KEY_FILE"]
        .iter()
        .any(|name| std::env::var(name).is_ok_and(|value| !value.trim().is_empty()));
    if named || folder.join("audit-chain.key").is_file() {
        audit::init_chain_key(folder)
    } else {
        Ok(())
    }
}

pub fn chain_lacks_its_key(conn: &Connection) -> bool {
    audit::chain_key().is_none()
        && conn
            .query_row(
                "SELECT value FROM schema_meta WHERE key = ?1",
                [audit::EPOCH_META_KEY],
                |row| row.get::<_, String>(0),
            )
            .is_ok_and(|epoch| epoch == audit::EPOCH_HMAC)
}
