//! The persistent session belongs to the OS user and the configured server.

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
use std::io;

pub struct SessionVault {
    #[cfg(windows)]
    target: Vec<u16>,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    key: String,
}

impl SessionVault {
    pub fn new(server: &str) -> Self {
        #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
        let _ = server;
        Self {
            #[cfg(windows)]
            target: Self::scope(server).encode_utf16().chain([0]).collect(),
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            key: {
                use sha2::{Digest, Sha256};
                hex::encode(Sha256::digest(Self::scope(server).as_bytes()))
            },
        }
    }

    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    fn scope(server: &str) -> String {
        let namespace = std::env::var("PLAYER_GUI_SESSION_NAMESPACE")
            .ok()
            .filter(|name| {
                (1..=64).contains(&name.len())
                    && name
                        .bytes()
                        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'-' | b'_'))
            });
        let namespace = namespace.as_deref().unwrap_or("default");
        format!("com.byteown.player/session-v1/{namespace}/{server}")
    }

    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    pub fn read(&self) -> io::Result<Option<Vec<u8>>> {
        Ok(None)
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    pub fn write(&self, _payload: &mut [u8]) -> io::Result<()> {
        Ok(())
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    pub fn clear(&self) -> io::Result<()> {
        Ok(())
    }
}

impl player_services::CredentialStore for SessionVault {
    fn load(&self) -> std::io::Result<Option<Vec<u8>>> {
        self.read()
    }
    fn store(&self, payload: &mut [u8]) -> std::io::Result<()> {
        self.write(payload)
    }
    fn clear(&self) -> std::io::Result<()> {
        SessionVault::clear(self)
    }
}

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;

#[cfg(windows)]
mod windows {
    use std::{io, ptr, slice};

    use windows_sys::Win32::{
        Foundation::ERROR_NOT_FOUND,
        Security::Credentials::{
            CRED_MAX_CREDENTIAL_BLOB_SIZE, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC,
            CREDENTIALW, CredDeleteW, CredFree, CredReadW, CredWriteW,
        },
    };

    use super::SessionVault;

    struct OwnedCredential(*mut CREDENTIALW);
    impl Drop for OwnedCredential {
        fn drop(&mut self) {
            // SAFETY: CredReadW allocated this buffer and gave ownership to us.
            unsafe { CredFree(self.0.cast()) };
        }
    }

    impl SessionVault {
        pub fn read(&self) -> io::Result<Option<Vec<u8>>> {
            let mut raw = ptr::null_mut();
            // SAFETY: target is NUL terminated and raw is available for the API's out pointer.
            let ok = unsafe { CredReadW(self.target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut raw) };
            if ok == 0 {
                return missing_or_error().map(|()| None);
            }
            if raw.is_null() {
                return Err(io::Error::other("Credential Manager returned no record"));
            }
            let owned = OwnedCredential(raw);
            // SAFETY: the successful call returned a valid CREDENTIALW owned by this scope.
            let record = unsafe { &*owned.0 };
            if record.CredentialBlob.is_null()
                || !(1..=CRED_MAX_CREDENTIAL_BLOB_SIZE).contains(&record.CredentialBlobSize)
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Invalid credential record",
                ));
            }
            // SAFETY: the Win32 record owns this many bytes, and we're copying before freeing it.
            Ok(Some(
                unsafe {
                    slice::from_raw_parts(record.CredentialBlob, record.CredentialBlobSize as usize)
                }
                .to_vec(),
            ))
        }

        pub fn write(&self, payload: &mut [u8]) -> io::Result<()> {
            let size = u32::try_from(payload.len())
                .ok()
                .filter(|n| (1..=CRED_MAX_CREDENTIAL_BLOB_SIZE).contains(n))
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "Invalid credential size")
                })?;
            let mut target = self.target.clone();
            let record = CREDENTIALW {
                Type: CRED_TYPE_GENERIC,
                TargetName: target.as_mut_ptr(),
                CredentialBlobSize: size,
                CredentialBlob: payload.as_mut_ptr(),
                Persist: CRED_PERSIST_LOCAL_MACHINE,
                ..Default::default()
            };
            // SAFETY: target and payload remain valid throughout the synchronous call.
            if unsafe { CredWriteW(&record, 0) } == 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        }

        pub fn clear(&self) -> io::Result<()> {
            // SAFETY: target is NUL terminated.
            if unsafe { CredDeleteW(self.target.as_ptr(), CRED_TYPE_GENERIC, 0) } == 0 {
                missing_or_error()
            } else {
                Ok(())
            }
        }
    }

    fn missing_or_error() -> io::Result<()> {
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(ERROR_NOT_FOUND as i32) {
            Ok(())
        } else {
            Err(error)
        }
    }
}
