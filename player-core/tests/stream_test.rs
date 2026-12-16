use std::io::Cursor;
use std::time::Duration;

use player_core::PartDecoder;

#[test]
fn decodes_a_sequential_wave_stream_without_an_audio_device() {
    let mut wav = Vec::new();
    wav.extend(b"RIFF");
    wav.extend(44_u32.to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16_u32.to_le_bytes());
    wav.extend(1_u16.to_le_bytes());
    wav.extend(1_u16.to_le_bytes());
    wav.extend(8_000_u32.to_le_bytes());
    wav.extend(16_000_u32.to_le_bytes());
    wav.extend(2_u16.to_le_bytes());
    wav.extend(16_u16.to_le_bytes());
    wav.extend(b"data");
    wav.extend(8_u32.to_le_bytes());
    for pcm in [0_i16, 16_384, -16_384, 0] {
        wav.extend(pcm.to_le_bytes());
    }
    let mut decoder = PartDecoder::from_reader(Cursor::new(wav), Some("wav")).unwrap();
    assert_eq!(decoder.sample_rate(), 8_000);
    assert_eq!(decoder.channels(), 1);
    assert_eq!(decoder.duration(), Some(Duration::from_micros(500)));
    let mut samples = Vec::new();
    while let Some(part) = decoder.next_part().unwrap() {
        samples.extend_from_slice(part);
    }
    assert_eq!(samples, [0.0, 0.5, -0.5, 0.0]);
}

#[test]
fn decodes_and_seeks_in_memory_wave_buffer() {
    let mut wav = Vec::new();
    wav.extend(b"RIFF");
    wav.extend(44_u32.to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16_u32.to_le_bytes());
    wav.extend(1_u16.to_le_bytes());
    wav.extend(1_u16.to_le_bytes());
    wav.extend(8_000_u32.to_le_bytes());
    wav.extend(16_000_u32.to_le_bytes());
    wav.extend(2_u16.to_le_bytes());
    wav.extend(16_u16.to_le_bytes());
    wav.extend(b"data");
    wav.extend(8_u32.to_le_bytes());
    for pcm in [0_i16, 16_384, -16_384, 0] {
        wav.extend(pcm.to_le_bytes());
    }
    let mut decoder = PartDecoder::from_bytes(wav, Some("wav")).unwrap();
    assert_eq!(decoder.sample_rate(), 8_000);
    assert_eq!(decoder.channels(), 1);
    decoder.seek(Duration::from_micros(250)).unwrap();
    let mut samples = Vec::new();
    while let Some(part) = decoder.next_part().unwrap() {
        samples.extend_from_slice(part);
    }
    assert!(!samples.is_empty());
}

#[test]
fn decodes_in_memory_buffer_even_with_mismatched_extension_hint() {
    let mut wav = Vec::new();
    wav.extend(b"RIFF");
    wav.extend(44_u32.to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16_u32.to_le_bytes());
    wav.extend(1_u16.to_le_bytes());
    wav.extend(1_u16.to_le_bytes());
    wav.extend(8_000_u32.to_le_bytes());
    wav.extend(16_000_u32.to_le_bytes());
    wav.extend(2_u16.to_le_bytes());
    wav.extend(16_u16.to_le_bytes());
    wav.extend(b"data");
    wav.extend(8_u32.to_le_bytes());
    for pcm in [0_i16, 16_384, -16_384, 0] {
        wav.extend(pcm.to_le_bytes());
    }
    let mut decoder = PartDecoder::from_bytes(wav, Some("mp3")).unwrap();
    assert_eq!(decoder.sample_rate(), 8_000);
    assert_eq!(decoder.channels(), 1);
    let mut samples = Vec::new();
    while let Some(part) = decoder.next_part().unwrap() {
        samples.extend_from_slice(part);
    }
    assert_eq!(samples, [0.0, 0.5, -0.5, 0.0]);
}
