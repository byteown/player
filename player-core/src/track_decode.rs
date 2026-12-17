use std::{io::Read, path::Path, sync::Arc, time::Duration};

use symphonia::{
    core::{
        codecs::audio::AudioDecoder,
        formats::{FormatOptions, FormatReader, SeekMode, SeekTo, Track, TrackType, probe::Hint},
        io::{MediaSource, MediaSourceStream, ReadOnlySource},
        meta::MetadataOptions,
        units::Time,
    },
    default::get_codecs,
};

use crate::error::LibError;

pub struct DecodedTrack {
    pub samples: Vec<f32>,
    pub sample_rate: u32,
    pub channels: usize,
}

pub struct PartDecoder {
    reader: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
    sample_rate: u32,
    channels: usize,
    buf: Vec<f32>,
    duration: Option<Duration>,
}

impl PartDecoder {
    pub fn open(path: &Path) -> Result<Self, LibError> {
        Self::from_format(get_format_reader(path)?)
    }

    /// Decode from an already authorized, bounded in-memory buffer so Symphonia can seek freely.
    pub fn from_bytes(bytes: Vec<u8>, extension: Option<&str>) -> Result<Self, LibError> {
        let shared: Arc<[u8]> = bytes.into();
        let reader = match extension {
            Some(ext) => probe(
                Box::new(std::io::Cursor::new(Arc::clone(&shared))),
                Some(ext),
            )
            .or_else(|_| probe(Box::new(std::io::Cursor::new(shared)), None))?,
            None => probe(Box::new(std::io::Cursor::new(shared)), None)?,
        };
        Self::from_format(reader)
    }

    /// Start decoding a bounded, seekable download before reaching EOF.
    pub fn from_progressive(
        reader: impl Read + Send + 'static,
        length: Option<u64>,
        limit: usize,
        cancelled: Arc<std::sync::atomic::AtomicBool>,
        extension: &str,
    ) -> Result<Self, LibError> {
        let source = crate::progressive::Progressive::new(reader, length, limit, cancelled)
            .map_err(LibError::FileOpen)?;
        Self::from_format(probe(Box::new(source), Some(extension))?)
    }

    /// Decode from an already authorized sequential stream. The caller sets
    /// input limits, cancellation and read timeouts for the transport.
    pub fn from_reader(
        reader: impl Read + Send + Sync + 'static,
        extension: Option<&str>,
    ) -> Result<Self, LibError> {
        let reader = probe(Box::new(ReadOnlySource::new(reader)), extension)?;
        Self::from_format(reader)
    }

    fn from_format(reader: Box<dyn FormatReader>) -> Result<Self, LibError> {
        let track = reader
            .default_track(TrackType::Audio)
            .ok_or(LibError::NoAudioTrack)?;

        let duration = get_duration(track);

        let track_codec_params = track.codec_params.as_ref().ok_or(LibError::NoCodecParams)?;

        let track_audio_codec_params = track_codec_params.audio().ok_or(LibError::NoAudio)?;

        let decoder = get_codecs()
            .make_audio_decoder(track_audio_codec_params, &Default::default())
            .map_err(LibError::CreateAudioDecoder)?;

        let track_id = track.id;

        let sample_rate = track_audio_codec_params
            .sample_rate
            .ok_or(LibError::SampleRate)?;
        let channels = track_audio_codec_params
            .channels
            .as_ref()
            .ok_or(LibError::Channels)?
            .count();

        Ok(Self {
            reader,
            decoder,
            track_id,
            sample_rate,
            channels,
            buf: vec![],
            duration,
        })
    }
    pub fn next_part(&mut self) -> Result<Option<&[f32]>, LibError> {
        loop {
            let packet = self.reader.next_packet();

            match packet {
                Ok(Some(packet)) => {
                    if packet.track_id != self.track_id {
                        continue;
                    }

                    let decoded_packet = self.decoder.decode(&packet);

                    match decoded_packet {
                        Ok(pac) => {
                            pac.copy_to_vec_interleaved(&mut self.buf);
                            return Ok(Some(&self.buf));
                        }
                        Err(_) => {
                            continue;
                        }
                    }
                }
                Ok(None) => return Ok(None),
                Err(e) => {
                    return Err(LibError::Packet(e));
                }
            }
        }
    }
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }
    pub fn channels(&self) -> usize {
        self.channels
    }
    pub fn seek(&mut self, value: std::time::Duration) -> Result<(), LibError> {
        let seconds = Time::from_millis(value.as_millis() as i64);

        let _result = self
            .reader
            .seek(
                SeekMode::Coarse,
                SeekTo::Time {
                    time: seconds,
                    track_id: Some(self.track_id),
                },
            )
            .map_err(LibError::Seek)?;

        self.decoder.reset();

        Ok(())
    }
    pub fn duration(&self) -> Option<Duration> {
        self.duration
    }
}

pub(crate) fn get_format_reader(path: &Path) -> Result<Box<dyn FormatReader>, LibError> {
    let src = std::fs::File::open(path).map_err(LibError::FileOpen)?;
    probe(Box::new(src), path.extension().and_then(|ext| ext.to_str()))
}

fn probe(
    src: Box<dyn MediaSource>,
    extension: Option<&str>,
) -> Result<Box<dyn FormatReader>, LibError> {
    let meta_opts = MetadataOptions::default();
    let fmt_opts = FormatOptions::default();

    let mss = MediaSourceStream::new(src, Default::default());

    let mut hint = Hint::new();
    if let Some(ext) = extension {
        hint.with_extension(ext);
    }

    let probe = symphonia::default::get_probe()
        .probe(&hint, mss, fmt_opts, meta_opts)
        .map_err(LibError::Probing)?;

    Ok(probe)
}

pub(crate) fn get_duration(track: &Track) -> Option<Duration> {
    let time = track
        .duration
        .zip(track.time_base)
        .and_then(|(duration, timebase)| timebase.calc_duration(duration));

    time.map(|tm| Duration::from_secs_f64(tm.as_secs_f64()))
}
