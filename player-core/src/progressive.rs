use std::{
    io::{self, Read, Seek, SeekFrom},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};
use symphonia::core::io::MediaSource;

#[derive(Default)]
struct Buffer {
    data: Vec<u8>,
    end: Option<io::Result<()>>,
}

/// Seek within a bounded download. Only the producer thread waits on network I/O.
/// The decoder can stop even if the transport is still waiting for a response.
pub(crate) struct Progressive {
    shared: Arc<(Mutex<Buffer>, Condvar)>,
    cancelled: Arc<AtomicBool>,
    length: Option<u64>,
    pos: u64,
}

impl Progressive {
    pub fn new(
        mut input: impl Read + Send + 'static,
        length: Option<u64>,
        limit: usize,
        cancelled: Arc<AtomicBool>,
    ) -> io::Result<Self> {
        if length.is_some_and(|len| len == 0 || len > limit as u64) {
            return Err(io::Error::other("invalid audio length"));
        }
        let shared = Arc::new((Mutex::new(Buffer::default()), Condvar::new()));
        let weak = Arc::downgrade(&shared);
        let stop = cancelled.clone();
        thread::Builder::new()
            .name("audio-download".into())
            .spawn(move || {
                let mut chunk = [0; 32 * 1024];
                while !stop.load(Ordering::Acquire) {
                    let read_len = {
                        let Some(shared) = weak.upgrade() else { break };
                        let (lock, _) = &*shared;
                        let size = lock.lock().unwrap().data.len();
                        if size < 64 * 1024 {
                            8 * 1024
                        } else {
                            chunk.len()
                        }
                    };
                    let read = input.read(&mut chunk[..read_len]);
                    let Some(shared) = weak.upgrade() else { break };
                    let (lock, changed) = &*shared;
                    let mut buf = lock.lock().unwrap();
                    let size = buf.data.len();
                    match read {
                        Ok(0) if length.is_none_or(|n| n == size as u64) => buf.end = Some(Ok(())),
                        Ok(n)
                            if n > 0
                                && n <= limit - size
                                && length.is_none_or(|len| (size + n) as u64 <= len) =>
                        {
                            buf.data.extend_from_slice(&chunk[..n]);
                        }
                        Ok(_) => buf.end = Some(Err(io::Error::other("invalid audio length"))),
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                        Err(e) => buf.end = Some(Err(e)),
                    }
                    changed.notify_all();
                    if buf.end.is_some() {
                        break;
                    }
                }
            })?;
        Ok(Self {
            shared,
            cancelled,
            length,
            pos: 0,
        })
    }
}

impl Read for Progressive {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        let (lock, changed) = &*self.shared;
        let mut buf = lock.lock().unwrap();
        loop {
            if self.cancelled.load(Ordering::Acquire) {
                return Err(io::Error::other("cancelled"));
            }
            if self.pos < buf.data.len() as u64 {
                let n = (&buf.data[self.pos as usize..]).read(out)?;
                self.pos += n as u64;
                return Ok(n);
            }
            if let Some(end) = &buf.end {
                return end
                    .as_ref()
                    .map(|_| 0)
                    .map_err(|e| io::Error::new(e.kind(), "download failed"));
            }
            buf = changed
                .wait_timeout(buf, Duration::from_millis(10))
                .unwrap()
                .0;
        }
    }
}

impl Seek for Progressive {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        self.pos = match from {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::Current(n) => self.pos.checked_add_signed(n),
            SeekFrom::End(n) => self.length.and_then(|len| len.checked_add_signed(n)),
        }
        .ok_or(io::ErrorKind::InvalidInput)?;
        Ok(self.pos)
    }
}

impl MediaSource for Progressive {
    fn is_seekable(&self) -> bool {
        true
    }
    fn byte_len(&self) -> Option<u64> {
        // The initial probe seeks to the end for trailing tags if length is
        // advertised at byte zero. Expose it after reading the header, in
        // time for MP3 duration estimation and subsequent seeks.
        if self.pos == 0 { None } else { self.length }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn decodes_mp3_before_the_rest_arrives_and_can_rewind() {
        // MPEG-1 Layer III, 128 kbit/s, 44.1 kHz, silent frames.
        let mut frame = vec![0; 417];
        frame[..4].copy_from_slice(&[0xff, 0xfb, 0x90, 0x00]);
        let prefix = frame.repeat(200);
        let (tx, rx) = mpsc::channel();
        struct Tail(mpsc::Receiver<()>);
        impl Read for Tail {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                self.0
                    .recv_timeout(Duration::from_secs(3))
                    .map_err(io::Error::other)?;
                Ok(0)
            }
        }
        let stopped = Arc::new(AtomicBool::new(false));
        let input = io::Cursor::new(prefix).chain(Tail(rx));
        let mut decoder = crate::PartDecoder::from_progressive(
            input,
            Some(834000),
            834000,
            stopped.clone(),
            "mp3",
        )
        .unwrap();
        assert!(decoder.next_part().unwrap().is_some());
        assert!(decoder.duration().is_some());
        decoder.seek(Duration::ZERO).unwrap();
        assert!(decoder.next_part().unwrap().is_some());
        stopped.store(true, Ordering::Release);
        tx.send(()).unwrap();
    }

    #[test]
    fn rejects_truncation_overflow_and_cancelled_reads() {
        for (len, limit) in [(Some(8), 8), (None, 2)] {
            let mut src = Progressive::new(&b"test"[..], len, limit, Arc::default()).unwrap();
            assert!(src.read_to_end(&mut vec![]).is_err());
        }
        let mut src =
            Progressive::new(&b"test"[..], None, 8, Arc::new(AtomicBool::new(true))).unwrap();
        assert!(src.read(&mut [0]).is_err());
    }
}
