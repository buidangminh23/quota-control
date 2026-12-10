use uuid::Uuid;

use crate::{AccountError, AccountStore, Result, protection, storage};

const FILE: &str = "local-api-token";

impl AccountStore {
    pub fn rotate_api_token(&self) -> Result<String> {
        let _lock = storage::lock(self.directory())?;
        let token = Uuid::new_v4().simple().to_string();
        let protected = protection::protect(token.as_bytes(), FILE.as_bytes())?;
        storage::write_atomic(&self.directory().join(FILE), &protected)?;
        Ok(token)
    }

    pub fn api_token(&self) -> Result<String> {
        let protected = storage::read(&self.directory().join(FILE), 8192)?
            .ok_or(AccountError::CredentialsUnavailable)?;
        let bytes = protection::unprotect(&protected, FILE.as_bytes())?;
        let token = String::from_utf8(bytes).map_err(|_| AccountError::CredentialsUnavailable)?;
        if token.len() != 32 || !token.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(AccountError::CredentialsUnavailable);
        }
        Ok(token)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_current_listener_token_is_readable() {
        let directory = tempfile::tempdir().unwrap();
        let store = AccountStore::new(directory.path().join("accounts"));
        assert!(store.api_token().is_err());
        let first = store.rotate_api_token().unwrap();
        assert_eq!(store.api_token().unwrap(), first);
        let second = store.rotate_api_token().unwrap();
        assert_ne!(second, first);
        assert_eq!(store.api_token().unwrap(), second);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let file = std::fs::metadata(store.directory().join(FILE)).unwrap();
            assert_eq!(file.permissions().mode() & 0o777, 0o600);
        }
        #[cfg(windows)]
        assert_ne!(
            std::fs::read(store.directory().join(FILE)).unwrap(),
            second.as_bytes()
        );
    }
}
