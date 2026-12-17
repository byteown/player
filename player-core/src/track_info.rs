use std::path::Path;

use symphonia::{core::formats::TrackType, default::get_codecs};

use crate::{
    error::LibError,
    track_decode::{get_duration, get_format_reader},
};

#[derive(Debug)]
pub struct TrackInfo {
    pub codec: Option<String>,
    pub sample_rate: Option<u32>,
    pub channels: Option<usize>,
    pub length_seconds: Option<f64>,
}

pub fn get_track_info(path: &Path) -> Result<TrackInfo, LibError> {
    let reader = get_format_reader(path)?;

    let track = reader
        .default_track(TrackType::Audio)
        .ok_or(LibError::NoAudioTrack)?;

    let duration = get_duration(track);

    let track_codec_params = track.codec_params.as_ref().ok_or(LibError::NoCodecParams)?;

    let track_audio_codec_params = track_codec_params.audio().ok_or(LibError::NoAudio)?;

    let channels = &track_audio_codec_params.channels;

    let registered_audio_decoder = get_codecs().get_audio_decoder(track_audio_codec_params.codec);

    let info = TrackInfo {
        codec: registered_audio_decoder
            .map(|audio_decoder| audio_decoder.codec.info.long_name.to_string()),
        sample_rate: track_audio_codec_params.sample_rate,
        channels: channels.as_ref().map(|ch| ch.count()),
        length_seconds: duration.map(|dur| dur.as_secs_f64()),
    };

    Ok(info)
}

/// Only return bounded inline artwork. Ignore linked pictures, SVG and untrusted MIME labels.
pub fn embedded_cover(path: &Path) -> Option<(&'static str, Vec<u8>)> {
    use symphonia::core::meta::StandardVisualKey;
    let mut reader = get_format_reader(path).ok()?;
    let mut metadata = reader.metadata();
    let mut fallback = None;
    while let Some(revision) = metadata.current() {
        let visuals = revision.media.visuals.iter().chain(
            revision
                .per_track
                .iter()
                .flat_map(|t| t.metadata.visuals.iter()),
        );
        for visual in visuals {
            let bytes = &visual.data;
            if bytes.len() > 2 * 1024 * 1024 {
                continue;
            }
            let mime = if bytes.starts_with(b"\xff\xd8\xff") {
                "image/jpeg"
            } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
                "image/png"
            } else {
                continue;
            };
            if visual.usage == Some(StandardVisualKey::FrontCover) {
                return Some((mime, bytes.to_vec()));
            }
            fallback.get_or_insert_with(|| (mime, bytes.to_vec()));
        }
        if metadata.pop().is_none() {
            break;
        }
    }
    fallback
}
