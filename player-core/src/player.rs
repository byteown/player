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
    StreamConfig,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use rtrb::RingBuffer;

use crate::{PartDecoder, error::LibError};

pub struct Player {
    _stream: cpal::Stream,
    running: Arc<AtomicBool>,
    finished: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    volume: Arc<AtomicU32>,
    position: Arc<AtomicU64>,
    sample_rate: u32,
    channels: usize,
    sender: Sender<DecoderCommand>,
    handle: Option<JoinHandle<()>>,
    duration: Option<Duration>,
    decoder_done: Arc<AtomicBool>,
}
impl Drop for Player {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}
impl Player {
    pub fn new() -> Result<Player, LibError> {
        let host = cpal::default_host();

        let device = host
            .default_output_device()
            .ok_or(LibError::NoOutputDevice)?;

        let supported_config = device
            .default_output_config()
            .map_err(LibError::NoDefaultOutputConfig)?;

        let sample_rate = supported_config.sample_rate();
        let channels = supported_config.channels() as usize;

        let duration = None;

        let config: StreamConfig = supported_config.into();

        let capacity = config.sample_rate * config.channels as u32 / 2;
        let (mut producer, mut consumer) = RingBuffer::<f32>::new(capacity as usize);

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

        let volume = Arc::new(AtomicU32::new(1.0_f32.to_bits()));
        let volume_callback = Arc::clone(&volume);

        let clear_buf = Arc::new(AtomicBool::new(false));
        let clear_buf_gen = Arc::clone(&clear_buf);
        let clear_buf_callback = Arc::clone(&clear_buf);

        let position = Arc::new(AtomicU64::new(0));
        let position_callback = Arc::clone(&position);
        let position_gen = Arc::clone(&position);

        let stream = device
            .build_output_stream(
                config,
                move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                    let volume_value = f32::from_bits(volume_callback.load(Ordering::Relaxed));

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
                                *sample = value * volume_value;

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
                    // TODO
                },
                None,
            )
            .map_err(LibError::Stream)?;

        stream.play().map_err(LibError::Stream)?;

        let (sender, receiver) = mpsc::channel::<DecoderCommand>();

        let mut decoder_gen: Option<PartDecoder> = None;

        let generator_handle = thread::spawn(move || {
            let mut delayed_cmd: Option<DecoderCommand> = None;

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

                            let _ = dec.seek(duration);

                            position_gen.store(
                                (duration.as_secs_f64() * sample_rate as f64) as u64,
                                Ordering::Relaxed,
                            );
                        }
                        DecoderCommand::Seek(_) => {}
                        DecoderCommand::Load(part_decoder) => {
                            if !clear_buffer(
                                &decoder_done_gen,
                                &clear_buf_gen,
                                &running_gen,
                                &finished_gen,
                            ) {
                                return;
                            }

                            decoder_gen = Some(part_decoder);

                            position_gen.store(0, Ordering::Relaxed);
                        }
                    }
                }

                match decoder_gen.as_mut().map(|dec| dec.next_part()) {
                    Some(Ok(Some(part))) => {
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
                    Some(Ok(None) | Err(_)) | None => {
                        decoder_done_gen.store(true, Ordering::Release);

                        loop {
                            if let Ok(msg) = receiver.recv_timeout(Duration::from_millis(50)) {
                                delayed_cmd = Some(msg);
                                continue 'next;
                            }

                            if !running_gen.load(Ordering::Relaxed) {
                                return;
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
            sender,
            position,
            sample_rate,
            channels,
            handle: Some(generator_handle),
            duration,
            decoder_done,
        })
    }
    pub fn is_finished(&self) -> bool {
        self.finished.load(Ordering::Relaxed)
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
        if let Some(dur) = self.duration() {
            let final_value = value.min(dur);

            let _ = self.sender.send(DecoderCommand::Seek(final_value));
        } else {
            let _ = self.sender.send(DecoderCommand::Seek(value));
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
        let decoder = PartDecoder::open(path)?;

        if self.sample_rate != decoder.sample_rate() {
            return Err(LibError::SampleRateDiff {
                expected: self.sample_rate,
                got: decoder.sample_rate(),
            });
        }

        if self.channels != decoder.channels() {
            return Err(LibError::ChannelsDiff {
                expected: self.channels,
                got: decoder.channels(),
            });
        }

        self.duration = decoder.duration();

        self.decoder_done.store(false, Ordering::Relaxed);
        self.finished.store(false, Ordering::Relaxed);

        let _ = self.sender.send(DecoderCommand::Load(decoder));

        Ok(())
    }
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
