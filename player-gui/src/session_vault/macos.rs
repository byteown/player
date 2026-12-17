//! macOS Keychain backend for persistent scoped credentials.

use std::io;

use security_framework::passwords::{
    delete_generic_password, get_generic_password, set_generic_password,
};

use super::SessionVault;

const SERVICE: &str = "com.byteown.player";
const ERR_SEC_ITEM_NOT_FOUND: i32 = -25300;

impl SessionVault {
    pub fn read(&self) -> io::Result<Option<Vec<u8>>> {
        match get_generic_password(SERVICE, &self.key) {
            Ok(bytes) if bytes.is_empty() => Err(io::ErrorKind::InvalidData.into()),
            Ok(bytes) => Ok(Some(bytes)),
            Err(err) if err.code() == ERR_SEC_ITEM_NOT_FOUND => Ok(None),
            Err(_) => Err(io::Error::other("Keychain unavailable")),
        }
    }

    pub fn write(&self, payload: &mut [u8]) -> io::Result<()> {
        if payload.is_empty() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        set_generic_password(SERVICE, &self.key, payload)
            .map_err(|_| io::Error::other("Could not save credential"))
    }

    pub fn clear(&self) -> io::Result<()> {
        match delete_generic_password(SERVICE, &self.key) {
            Ok(()) => Ok(()),
            Err(err) if err.code() == ERR_SEC_ITEM_NOT_FOUND => Ok(()),
            Err(_) => Err(io::Error::other("Keychain unavailable")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Cleanup(SessionVault);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = self.0.clear();
        }
    }

    #[test]
    fn binary_credentials_survive_reopen_and_are_scoped() {
        let stamp = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let scope = format!("test/{}/{stamp}/alice", std::process::id());
        let other = format!("{scope}/other");
        let a = SessionVault::new(&scope);
        let b = SessionVault::new(&other);
        let _cleanup_a = Cleanup(SessionVault::new(&scope));
        let _cleanup_b = Cleanup(SessionVault::new(&other));

        assert_eq!(
            a.write(&mut []).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );

        let mut value = [0, 255, 10, 42];
        a.write(&mut value).unwrap();
        assert_eq!(
            SessionVault::new(&scope).read().unwrap().as_deref(),
            Some(value.as_slice())
        );
        assert!(b.read().unwrap().is_none());

        a.write(&mut [3, 4]).unwrap();
        assert_eq!(a.read().unwrap(), Some(vec![3, 4]));

        a.clear().unwrap();
        a.clear().unwrap();
        assert!(a.read().unwrap().is_none());
    }
}
