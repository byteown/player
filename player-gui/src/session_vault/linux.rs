//! Secret Service is accessed through libsecret's noninteractive CLI.
//! Secrets travel only through pipes. Command arguments contain a scoped digest.
use super::SessionVault;
use std::{
    io::{self, Write},
    process::{Command, Output, Stdio},
};

fn result(output: Output) -> io::Result<Option<Vec<u8>>> {
    if output.status.success() {
        return Ok(Some(output.stdout));
    }
    // libsecret reports a missing item as exit 1 without a diagnostic.
    if output.status.code() == Some(1) && output.stderr.is_empty() && output.stdout.is_empty() {
        return Ok(None);
    }
    Err(io::Error::other("Secret Service unavailable"))
}

impl SessionVault {
    fn command(&self, action: &str) -> Command {
        let mut cmd = Command::new("secret-tool");
        cmd.arg(action);
        if action == "store" {
            cmd.arg("--label=Player");
        }
        cmd.args(["application", "com.byteown.player", "scope", &self.key])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cmd
    }

    pub fn read(&self) -> io::Result<Option<Vec<u8>>> {
        let Some(bytes) = result(self.command("lookup").output()?)? else {
            return Ok(None);
        };
        let payload =
            hex::decode(bytes).map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
        if payload.is_empty() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(Some(payload))
    }

    pub fn write(&self, payload: &mut [u8]) -> io::Result<()> {
        if payload.is_empty() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut child = self.command("store").stdin(Stdio::piped()).spawn()?;
        let sent = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("Missing secret pipe"))
            .and_then(|mut pipe| pipe.write_all(hex::encode(payload).as_bytes()));
        let status = child.wait_with_output()?.status;
        sent?;
        if !status.success() {
            return Err(io::Error::other("Could not save credential"));
        }
        Ok(())
    }

    pub fn clear(&self) -> io::Result<()> {
        result(self.command("clear").output()?)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "needs an isolated Secret Service session"]
    fn binary_credentials_survive_reopen_and_are_scoped() {
        let scope = format!("test/{}/alice", std::process::id());
        let a = SessionVault::new(&scope);
        let b = SessionVault::new(&format!("{scope}/other"));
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
