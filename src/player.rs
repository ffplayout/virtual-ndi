use crate::{MAX_MEDIA_GAP, RECONNECT_INTERVAL, Result, retry_receiver};
use grafton_ndi::{
    Finder, FinderOptions, FrameSync, FrameSyncAudioRequest, Ndi, PixelFormat, Receiver,
    ReceiverColorFormat, ReceiverOptions, ScanType, Source, VideoSource,
    audio_conversion::AudioConverter,
};
use sdl3::{
    AudioSubsystem,
    audio::{AudioFormat, AudioSpec, AudioStreamOwner},
    event::Event,
    keyboard::Keycode,
    pixels::{Color, PixelFormat as SdlPixelFormat},
    render::{BlendMode, FPoint, FRect, Texture, TextureCreator, WindowCanvas, create_renderer},
    video::WindowContext,
};
use std::{
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

const VIDEO_INTERVAL: Duration = Duration::from_nanos(1_000_000_000 / 60);
const STATUS_INTERVAL: Duration = Duration::from_millis(100);
const AUDIO_RATE: u32 = 48_000;
const AUDIO_CHANNELS: u32 = 2;
const AUDIO_SAMPLES: usize = 480;
const AUDIO_VALUES: usize = AUDIO_SAMPLES * AUDIO_CHANNELS as usize;
const AUDIO_BLOCK_BYTES: i32 = (AUDIO_VALUES * size_of::<f32>()) as i32;
const AUDIO_QUEUE_LIMIT: i32 = 6 * AUDIO_BLOCK_BYTES;

pub fn play(ndi: &Ndi, source: &Source, mute: bool, stopping: &AtomicBool) -> Result<()> {
    let source_name = source.name();
    let finder = Finder::new(ndi, &FinderOptions::new().show_local_sources(true))?;
    let receiver = Receiver::new(
        ndi,
        &ReceiverOptions::new(source.clone()).color_format(ReceiverColorFormat::BgrxBgra),
    )?;
    let sync = FrameSync::new(receiver).map_err(grafton_ndi::Error::from)?;

    let sdl = sdl3::init()?;
    let video = sdl.video()?;
    let window = video
        .window(
            &format!("virtual-ndi — {source_name} — Waiting for signal"),
            960,
            540,
        )
        .position_centered()
        .resizable()
        .high_pixel_density()
        .build()?;
    let mut canvas = create_renderer(window, None)?;
    let textures = canvas.texture_creator();
    let mut picture = None;
    let mut events = sdl.event_pump()?;
    let audio_subsystem = if mute {
        None
    } else {
        Some(sdl.audio().map_err(|error| {
            format!("cannot initialize SDL audio: {error}. Use --mute for video only")
        })?)
    };
    let mut audio = audio_subsystem
        .as_ref()
        .map(|subsystem| AudioPlayback::open(ndi, subsystem))
        .transpose()?;

    let mut video_activity = Activity::default();
    let mut audio_activity = Activity::default();
    let mut next_retry = Instant::now() + MAX_MEDIA_GAP;
    let mut next_status = Instant::now();
    let mut next_video = Instant::now();
    let mut status = Status::Waiting;
    let mut source_selected = true;
    println!("Waiting for signal from {source_name}");

    while !stopping.load(Ordering::Relaxed) {
        for event in events.poll_iter() {
            if matches!(
                event,
                Event::Quit { .. }
                    | Event::Window {
                        win_event: sdl3::event::WindowEvent::CloseRequested,
                        ..
                    }
                    | Event::KeyDown {
                        keycode: Some(Keycode::Escape),
                        ..
                    }
            ) {
                return Ok(());
            }
        }

        let now = Instant::now();
        if now >= next_status {
            let stats = sync.receiver().connection_stats()?;
            let connected = source_selected && stats.connections() > 0;
            video_activity.update(stats.video_frames_received(), connected, now);
            audio_activity.update(stats.audio_frames_received(), connected, now);
            next_status = now + STATUS_INTERVAL;
        }

        let has_video = video_activity.active(now);
        let has_audio = audio_activity.active(now);
        let updated_status = match (has_video || has_audio, status) {
            (true, _) => Status::Playing,
            (false, Status::Playing) => Status::Interrupted,
            (false, previous) => previous,
        };
        if updated_status != status {
            status = updated_status;
            if status == Status::Interrupted {
                sync.receiver().disconnect();
                source_selected = false;
                next_retry = now + MAX_MEDIA_GAP;
            }
            let label = status.label();
            canvas
                .window()
                .set_title(&format!("virtual-ndi — {source_name} — {label}"))?;
            println!("{label}: {source_name}");
        }
        if !has_video && !has_audio && now >= next_retry {
            source_selected = retry_receiver(sync.receiver(), &finder, source_name)?;
            next_retry = Instant::now() + RECONNECT_INTERVAL;
        }

        if let Some(output) = &mut audio {
            output.update(&sync, has_audio)?;
        }

        if now >= next_video {
            if has_video {
                if let Some(frame) = sync.capture_video_ref(ScanType::Progressive)? {
                    let first_frame = picture.is_none();
                    upload_video(&textures, &mut picture, &frame)?;
                    if first_frame {
                        println!("Video: {}x{}", frame.width(), frame.height());
                    }
                }
            } else {
                picture = None;
            }

            let fallback = match (has_video, has_audio) {
                (true, _) => "Waiting for video",
                (false, true) => "Audio only",
                (false, false) => status.label(),
            };
            render(&mut canvas, picture.as_ref(), fallback)?;
            next_video = now + VIDEO_INTERVAL;
        }

        thread::sleep(
            Duration::from_millis(4).min(next_video.saturating_duration_since(Instant::now())),
        );
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Status {
    Waiting,
    Playing,
    Interrupted,
}

impl Status {
    fn label(self) -> &'static str {
        match self {
            Self::Waiting => "Waiting for signal",
            Self::Playing => "Playing",
            Self::Interrupted => "Signal interrupted",
        }
    }
}

#[derive(Default)]
struct Activity {
    count: u64,
    last_received: Option<Instant>,
}

impl Activity {
    fn update(&mut self, count: u64, connected: bool, now: Instant) {
        // FrameSync can return repeated video or silence, so use incoming frame counters.
        if !connected || count == 0 {
            self.last_received = None;
        } else if count != self.count {
            self.last_received = Some(now);
        }
        self.count = count;
    }

    fn active(&self, now: Instant) -> bool {
        self.last_received
            .is_some_and(|last| now.duration_since(last) < MAX_MEDIA_GAP)
    }
}

struct AudioPlayback {
    stream: AudioStreamOwner,
    converter: AudioConverter,
    request: FrameSyncAudioRequest,
    samples: [f32; AUDIO_VALUES],
    active: bool,
}

impl AudioPlayback {
    fn open(ndi: &Ndi, subsystem: &AudioSubsystem) -> Result<Self> {
        let spec = AudioSpec {
            freq: Some(AUDIO_RATE as i32),
            channels: Some(AUDIO_CHANNELS as i32),
            format: Some(AudioFormat::f32_sys()),
        };
        let device = subsystem.open_playback_device(&spec).map_err(|error| {
            format!("cannot open the SDL audio device: {error}. Use --mute for video only")
        })?;
        let stream = device.open_device_stream(Some(&spec))?;
        stream.resume()?;
        Ok(Self {
            stream,
            converter: AudioConverter::new(ndi)?,
            request: FrameSyncAudioRequest::capture_at(
                AUDIO_RATE,
                AUDIO_CHANNELS,
                AUDIO_SAMPLES as u32,
            )?,
            samples: [0.0; AUDIO_VALUES],
            active: false,
        })
    }

    fn update(&mut self, sync: &FrameSync, active: bool) -> Result<()> {
        if !active {
            if self.active {
                self.stream.clear()?;
                self.active = false;
            }
            return Ok(());
        }

        // Refill according to device consumption, with at most 60 ms queued in SDL.
        let queued = self.stream.queued_bytes()?;
        let blocks = (AUDIO_QUEUE_LIMIT - queued).max(0) / AUDIO_BLOCK_BYTES;
        for _ in 0..blocks {
            let frame = sync.capture_audio_ref(self.request)?;
            let written = self
                .converter
                .to_interleaved_f32(&frame, &mut self.samples)?;
            self.stream.put_data_f32(&self.samples[..written])?;
            if !self.active {
                println!("Audio: {AUDIO_RATE} Hz, {AUDIO_CHANNELS} channels");
                self.active = true;
            }
        }
        Ok(())
    }
}

struct Picture<'texture> {
    texture: Texture<'texture>,
    size: (u32, u32),
    format: PixelFormat,
    aspect_ratio: f32,
}

fn upload_video<'texture>(
    textures: &'texture TextureCreator<WindowContext>,
    picture: &mut Option<Picture<'texture>>,
    frame: &impl VideoSource,
) -> Result<()> {
    let format = frame.pixel_format();
    let blend = match format {
        PixelFormat::Bgrx => BlendMode::None,
        PixelFormat::Bgra => BlendMode::Blend,
        _ => return Err(format!("unexpected NDI playback pixel format: {format:?}").into()),
    };
    let size = (frame.width(), frame.height());
    let aspect_ratio = match frame.picture_aspect_ratio().get() {
        0.0 => size.0 as f32 / size.1 as f32,
        ratio => ratio,
    };
    if picture
        .as_ref()
        .is_none_or(|current| current.size != size || current.format != format)
    {
        let mut texture =
            textures.create_texture_streaming(SdlPixelFormat::BGRA32, size.0, size.1)?;
        texture.set_blend_mode(blend);
        *picture = Some(Picture {
            texture,
            size,
            format,
            aspect_ratio,
        });
    }
    let picture = picture.as_mut().expect("texture created above");
    picture.aspect_ratio = aspect_ratio;

    // NDI exposes the initialized pixels of each row, independently of its padding.
    let plane = frame.plane(0).ok_or("missing NDI video plane")?;
    picture.texture.with_lock(None, |out, pitch| {
        for (destination, source) in out.chunks_exact_mut(pitch).zip(plane.rows()) {
            destination[..source.len()].copy_from_slice(source);
        }
    })?;
    Ok(())
}

fn render(canvas: &mut WindowCanvas, picture: Option<&Picture<'_>>, fallback: &str) -> Result<()> {
    let (width, height) = canvas.output_size()?;
    if width == 0 || height == 0 {
        return Ok(());
    }

    let (width, height) = (width as f32, height as f32);
    canvas.set_draw_color(Color::BLACK);
    canvas.clear();
    if let Some(picture) = picture {
        let target_height = height.min(width / picture.aspect_ratio);
        let target_width = (target_height * picture.aspect_ratio).min(width);
        let target = FRect::new(
            (width - target_width) / 2.0,
            (height - target_height) / 2.0,
            target_width,
            target_height,
        );
        canvas.copy(&picture.texture, None, target)?;
    } else {
        let scale = (height / 270.0).clamp(1.0, 4.0);
        canvas.set_scale(scale, scale)?;
        canvas.set_draw_color(Color::WHITE);
        canvas.draw_debug_text(
            fallback,
            FPoint::new(
                ((width / scale - 8.0 * fallback.len() as f32) / 2.0).max(0.0),
                (height / scale - 8.0) / 2.0,
            ),
        )?;
        canvas.set_scale(1.0, 1.0)?;
    }
    if !canvas.present() {
        return Err(sdl3::get_error().into());
    }
    Ok(())
}
