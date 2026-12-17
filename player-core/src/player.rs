use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        mpsc::{self, Sender},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use cpal::{
    Device, StreamConfig,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use rtrb::RingBuffer;

use crate::{PartDecoder, error::LibError};

/// Map a normalized linear slider position `[0.0, 1.0]` to a perceptual audio gain.
pub fn volume_gain(level: f32) -> f32 {
    if !level.is_finite() || level <= 0.0 {
        0.0
    } else if level >= 1.0 {
        1.0
    } else {
        level.clamp(0.0, 1.0).powf(2.2)
    }
}

pub struct Player {
    _stream: cpal::Stream,
    running: Arc<AtomicBool>,
    finished: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    volume: Arc<AtomicU32>,
    position: Arc<AtomicU64>,
    sample_rate: u32,
    channels: usize,
    sender: Option<Sender<DecoderCommand>>,
    handle: Option<JoinHandle<()>>,
    duration: Option<Duration>,
    decoder_done: Arc<AtomicBool>,
    output_failed: Arc<AtomicBool>,
    decoder_failed: Arc<AtomicBool>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlaybackFailure {
    Output,
    Decode,
}
impl Drop for Player {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        self.sender.take();
        if let Some(handle) = self.handle.take() {
            handle.thread().unpark();
            let _ = handle.join();
        }
    }
}
impl Player {
    pub fn new() -> Result<Player, LibError> {
        let (device, config) = default_output()?;
        Self::with_output(device, config, 1.0)
    }

    pub fn from_track(path: &Path) -> Result<Player, LibError> {
        Self::from_track_with_volume(path, 1.0)
    }

    pub fn from_track_with_volume(path: &Path, volume: f32) -> Result<Player, LibError> {
        Self::from_decoder_with_volume(PartDecoder::open(path)?, volume)
    }

    pub fn from_decoder(decoder: PartDecoder) -> Result<Player, LibError> {
        Self::from_decoder_with_volume(decoder, 1.0)
    }

    pub fn from_decoder_with_volume(decoder: PartDecoder, volume: f32) -> Result<Player, LibError> {
        let (device, mut config) = default_output()?;
        config.sample_rate = decoder.sample_rate();
        if !can_map_channels(decoder.channels(), usize::from(config.channels)) {
            config.channels = u16::try_from(decoder.channels()).map_err(|_| LibError::Channels)?;
        }
        let mut player = Self::with_output(device, config, volume)?;
        player.load_decoder(decoder)?;
        Ok(player)
    }

    fn with_output(
        device: Device,
        config: StreamConfig,
        initial_volume: f32,
    ) -> Result<Player, LibError> {
        let sample_rate = config.sample_rate;
        let channels = usize::from(config.channels);
        if sample_rate == 0 {
            return Err(LibError::SampleRate);
        }
        if channels == 0 {
            return Err(LibError::Channels);
        }
        let half_second = u64::from(sample_rate) * u64::from(config.channels) / 2;
        let capacity =
            (half_second.clamp(channels as u64, 1_048_576) as usize / channels) * channels;
        let (mut producer, mut consumer) = RingBuffer::<f32>::new(capacity);

        let running = Arc::new(AtomicBool::new(true));
        let running_gen = Arc::clone(&running);

        let decoder_done = Arc::new(AtomicBool::new(false));
        let decoder_done_callback = Arc::clone(&decoder_done);
        let decoder_done_gen = Arc::clone(&decoder_done);

        let finished = Arc::new(AtomicBool::new(false));
        let finished_callback = Arc::clone(&finished);
        let finished_gen = Arc::clone(&finished);

        let paused = Arc::new(AtomicBool::new(false));
        let paused_callback = Arc::clone(&paused);

        let initial_volume = if initial_volume.is_finite() {
            initial_volume.clamp(0.0, 1.0)
        } else {
            1.0
        };
        let volume = Arc::new(AtomicU32::new(initial_volume.to_bits()));
        let volume_callback = Arc::clone(&volume);

        let clear_buf = Arc::new(AtomicBool::new(false));
        let clear_buf_gen = Arc::clone(&clear_buf);
        let clear_buf_callback = Arc::clone(&clear_buf);

        let position = Arc::new(AtomicU64::new(0));
        let position_callback = Arc::clone(&position);
        let position_gen = Arc::clone(&position);
        let output_failed = Arc::new(AtomicBool::new(false));
        let output_failed_callback = Arc::clone(&output_failed);
        let decoder_failed = Arc::new(AtomicBool::new(false));
        let decoder_failed_worker = Arc::clone(&decoder_failed);

        let stream = device
            .build_output_stream(
                config,
                move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                    let gain = volume_gain(f32::from_bits(volume_callback.load(Ordering::Relaxed)));

                    if clear_buf_callback.load(Ordering::Acquire) {
                        if let Ok(n) = consumer.read_chunk(consumer.slots()) {
                            n.commit_all();
                        }
                        clear_buf_callback.store(false, Ordering::Release);
                    }

                    if paused_callback.load(Ordering::Relaxed) {
                        data.fill(0.0);
                        return;
                    }

                    let mut samples_got = 0;

                    for sample in data {
                        match consumer.pop() {
                            Ok(value) => {
                                *sample = value * gain;

                                samples_got += 1;
                            }
                            Err(_) => {
                                *sample = 0.0;

                                if decoder_done_callback.load(Ordering::Acquire) {
                                    finished_callback.store(true, Ordering::Relaxed);
                                }
                            }
                        }
                    }

                    let value = samples_got / channels;
                    position_callback.fetch_add(value as u64, Ordering::Relaxed);
                },
                move |_| {
                    output_failed_callback.store(true, Ordering::Release);
                },
                None,
            )
            .map_err(LibError::Stream)?;

        stream.play().map_err(LibError::Stream)?;

        let (sender, receiver) = mpsc::channel::<DecoderCommand>();

        let mut decoder_gen: Option<PartDecoder> = None;

        let generator_handle = thread::spawn(move || {
            let mut delayed_cmd: Option<DecoderCommand> = None;
            let mut mapped = Vec::new();

            'next: loop {
                if let Ok(msg) = receiver.try_recv() {
                    delayed_cmd = Some(msg);
                }

                if let Some(cmd) = delayed_cmd.take() {
                    match cmd {
                        DecoderCommand::Seek(duration) if let Some(dec) = decoder_gen.as_mut() => {
                            if !clear_buffer(
                                &decoder_done_gen,
                                &clear_buf_gen,
                                &running_gen,
                                &finished_gen,
                            ) {
                                return;
                            }

                            if dec.seek(duration).is_ok() {
                                position_gen.store(
                                    (duration.as_secs_f64() * sample_rate as f64) as u64,
                                    Ordering::Relaxed,
                                );
                            }
                        }
                        DecoderCommand::Seek(_) => {}
                        DecoderCommand::Load(part_decoder) => {
                            if decoder_gen.is_some()
                                && !clear_buffer(
                                    &decoder_done_gen,
                                    &clear_buf_gen,
                                    &running_gen,
                                    &finished_gen,
                                )
                            {
                                return;
                            }
                            if decoder_gen.is_none() {
                                decoder_done_gen.store(false, Ordering::Release);
                                finished_gen.store(false, Ordering::Release);
                            }

                            decoder_gen = Some(part_decoder);
                            decoder_failed_worker.store(false, Ordering::Release);

                            position_gen.store(0, Ordering::Relaxed);
                        }
                    }
                }

                match decoder_gen.as_mut().map(|dec| {
                    let input_channels = dec.channels();
                    dec.next_part()
                        .map(|part| part.map(|part| (part, input_channels)))
                }) {
                    Some(Ok(Some((part, input_channels)))) => {
                        let part = map_channels(part, input_channels, channels, &mut mapped);
                        for &sample in part {
                            loop {
                                let result = producer.push(sample);

                                if result.is_ok() {
                                    break;
                                }

                                if let Ok(msg) = receiver.try_recv() {
                                    delayed_cmd = Some(msg);
                                    continue 'next;
                                }

                                if running_gen.load(Ordering::Relaxed) {
                                    thread::park_timeout(Duration::from_millis(2));
                                } else {
                                    return;
                                }
                            }
                        }
                    }
                    terminal => {
                        if matches!(terminal, Some(Err(_))) {
                            decoder_failed_worker.store(true, Ordering::Release);
                        }
                        decoder_done_gen.store(true, Ordering::Release);

                        loop {
                            match receiver.recv_timeout(Duration::from_millis(50)) {
                                Ok(msg) => {
                                    delayed_cmd = Some(msg);
                                    continue 'next;
                                }
                                Err(mpsc::RecvTimeoutError::Disconnected) => return,
                                Err(mpsc::RecvTimeoutError::Timeout) => {
                                    if !running_gen.load(Ordering::Relaxed) {
                                        return;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        });

        Ok(Player {
            _stream: stream,
            running,
            finished,
            paused,
            volume,
            sender: Some(sender),
            position,
            sample_rate,
            channels,
            handle: Some(generator_handle),
            duration: None,
            decoder_done,
            output_failed,
            decoder_failed,
        })
    }
    pub fn is_finished(&self) -> bool {
        self.finished.load(Ordering::Relaxed)
    }

    pub fn failure(&self) -> Option<PlaybackFailure> {
        if self.output_failed.load(Ordering::Acquire) {
            Some(PlaybackFailure::Output)
        } else if self.decoder_failed.load(Ordering::Acquire) {
            Some(PlaybackFailure::Decode)
        } else {
            None
        }
    }
    pub fn volume(&self) -> f32 {
        f32::from_bits(self.volume.load(Ordering::Relaxed))
    }
    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }
    pub fn toggle_pause(&self) {
        self.paused.fetch_xor(true, Ordering::Relaxed);
    }
    pub fn set_volume(&self, volume: f32) {
        if volume.is_nan() {
            return;
        }

        self.volume
            .store(volume.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }
    pub fn seek(&self, value: Duration) {
        if let Some(sender) = &self.sender {
            if let Some(dur) = self.duration() {
                let final_value = value.min(dur);
                let _ = sender.send(DecoderCommand::Seek(final_value));
            } else {
                let _ = sender.send(DecoderCommand::Seek(value));
            }
        }
    }
    pub fn position(&self) -> Duration {
        let result: f64 = self.position.load(Ordering::Relaxed) as f64 / (self.sample_rate as f64);

        Duration::from_secs_f64(result)
    }
    pub fn duration(&self) -> Option<Duration> {
        self.duration
    }
    pub fn load(&mut self, path: &Path) -> Result<(), LibError> {
        self.load_decoder(PartDecoder::open(path)?)
    }

    fn load_decoder(&mut self, decoder: PartDecoder) -> Result<(), LibError> {
        if self.sample_rate != decoder.sample_rate() {
            return Err(LibError::SampleRateDiff {
                expected: self.sample_rate,
                got: decoder.sample_rate(),
            });
        }

        if !can_map_channels(decoder.channels(), self.channels) {
            return Err(LibError::ChannelsDiff {
                expected: self.channels,
                got: decoder.channels(),
            });
        }

        self.duration = decoder.duration();

        self.decoder_done.store(false, Ordering::Relaxed);
        // A reused output must not publish the previous track's final position.
        self.position.store(0, Ordering::Relaxed);
        self.finished.store(false, Ordering::Relaxed);

        if let Some(sender) = &self.sender {
            let _ = sender.send(DecoderCommand::Load(decoder));
        }

        Ok(())
    }
}

fn default_output() -> Result<(Device, StreamConfig), LibError> {
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .ok_or(LibError::NoOutputDevice)?;
    let config = device
        .default_output_config()
        .map_err(LibError::NoDefaultOutputConfig)?;
    let config: StreamConfig = config.into();
    // Bound the sound server's prebuffer to two small periods. Hardware ALSA
    // devices keep their negotiated defaults.
    #[cfg(target_os = "linux")]
    let config = if host.id() == cpal::HostId::PulseAudio {
        StreamConfig {
            buffer_size: cpal::BufferSize::Fixed(1024),
            ..config
        }
    } else {
        config
    };
    Ok((device, config))
}

fn can_map_channels(input: usize, output: usize) -> bool {
    input == output || matches!((input, output), (1, 2) | (2, 1))
}

fn map_channels<'a>(
    samples: &'a [f32],
    input: usize,
    output: usize,
    mapped: &'a mut Vec<f32>,
) -> &'a [f32] {
    if input == output {
        return samples;
    }
    mapped.clear();
    if input == 1 {
        mapped.extend(samples.iter().flat_map(|&sample| [sample, sample]));
    } else {
        mapped.extend(
            samples
                .as_chunks::<2>()
                .0
                .iter()
                .map(|[left, right]| left * 0.5 + right * 0.5),
        );
    }
    mapped
}

enum DecoderCommand {
    Seek(Duration),
    Load(PartDecoder),
}

fn clear_buffer(
    decoder_done: &AtomicBool,
    clear_buf: &AtomicBool,
    running: &AtomicBool,
    finished: &AtomicBool,
) -> bool {
    decoder_done.store(false, Ordering::Relaxed);

    clear_buf.store(true, Ordering::Release);

    while clear_buf.load(Ordering::Acquire) {
        thread::park_timeout(Duration::from_millis(2));

        if !running.load(Ordering::Relaxed) {
            return false;
        }
    }

    finished.store(false, Ordering::Relaxed);

    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_mono_to_stereo_and_stereo_to_mono() {
        let mut mapped = Vec::new();
        assert_eq!(
            map_channels(&[0.25, -0.5], 1, 2, &mut mapped),
            &[0.25, 0.25, -0.5, -0.5]
        );
        assert_eq!(
            map_channels(&[0.75, 0.25, 0.25, -0.25], 2, 1, &mut mapped),
            &[0.5, 0.0]
        );
        assert_eq!(
            map_channels(&[0.75, 0.25], 2, 2, &mut mapped),
            &[0.75, 0.25]
        );
    }

    #[test]
    fn volume_gain_uses_perceptual_curve_and_clamps_bounds() {
        assert_eq!(volume_gain(0.0), 0.0);
        assert_eq!(volume_gain(-0.5), 0.0);
        assert_eq!(volume_gain(f32::NAN), 0.0);
        assert_eq!(volume_gain(f32::INFINITY), 0.0);
        assert_eq!(volume_gain(1.0), 1.0);
        assert_eq!(volume_gain(1.5), 1.0);

        let quarter = volume_gain(0.25);
        let half = volume_gain(0.5);
        let three_quarters = volume_gain(0.75);
        assert!(quarter > 0.0 && quarter < half);
        assert!(half > 0.15 && half < 0.30, "unexpected 50% gain: {half}");
        assert!(three_quarters > half && three_quarters < 1.0);
    }
}
