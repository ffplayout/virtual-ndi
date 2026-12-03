use crate::Result;
use grafton_ndi::{
    AudioFrame, AudioSource, FrameRate, Ndi, PixelFormat, Sender, SenderOptions, Timecode,
    VideoFrame, VideoSource,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

const WIDTH: usize = 1920;
const HEIGHT: usize = 1080;
const FPS: u32 = 25;
const SAMPLE_RATE: u32 = 48_000;
const SAMPLES: u32 = SAMPLE_RATE / FPS;
const FRAME_PERIOD: Duration = Duration::from_millis(40);
const FRAME_TICKS: i64 = 400_000;

const BARS: [[u8; 4]; 8] = [
    [128, 180, 128, 180],
    [44, 168, 136, 168],
    [147, 145, 44, 145],
    [63, 133, 52, 133],
    [193, 63, 204, 63],
    [109, 51, 212, 51],
    [212, 28, 120, 28],
    [128, 16, 128, 16],
];

const DIGITS: [[u8; 5]; 11] = [
    [7, 5, 5, 5, 7],
    [2, 6, 2, 2, 7],
    [7, 1, 7, 4, 7],
    [7, 1, 7, 1, 7],
    [5, 5, 7, 1, 1],
    [7, 4, 7, 1, 7],
    [7, 4, 7, 5, 7],
    [7, 1, 1, 1, 1],
    [7, 5, 7, 5, 7],
    [7, 5, 7, 1, 7],
    [0, 2, 0, 2, 0],
];

pub fn send(
    ndi: &Ndi,
    name: &str,
    duration: Option<Duration>,
    stopping: &AtomicBool,
) -> Result<()> {
    let mut video = VideoFrame::builder()
        .resolution(WIDTH as u32, HEIGHT as u32)
        .pixel_format(PixelFormat::Uyvy)
        .frame_rate(FrameRate::new(FPS, 1)?)
        .build()
        .map_err(|error| error.to_string())?;
    for row in video.data_mut()[..WIDTH * HEIGHT * 2]
        .as_chunks_mut::<{ WIDTH * 2 }>()
        .0
    {
        for (pair_index, pair) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            pair.copy_from_slice(&BARS[pair_index * 2 * BARS.len() / WIDTH]);
        }
    }

    // Each block contains exactly 40 cycles, so it can be repeated without a phase jump.
    let samples: Vec<_> = (0..SAMPLES)
        .map(|index| {
            (std::f32::consts::TAU * 1_000.0 * index as f32 / SAMPLE_RATE as f32).sin() * 0.1
        })
        .collect();
    let mut audio = AudioFrame::builder()
        .sample_rate(SAMPLE_RATE)
        .num_channels(2)
        .num_samples(SAMPLES)
        .data(samples.repeat(2))
        .build()
        .map_err(|error| error.to_string())?;

    let sender = Sender::new(
        ndi,
        &SenderOptions::new(name)
            .clock_video(false)
            .clock_audio(false),
    )?;
    println!("Sending {}", sender.source()?.name());
    let start = Instant::now();
    let epoch = ndi.timestamp()?.ticks();
    let mut frame_index = 0i64;
    while !stopping.load(Ordering::Relaxed) {
        let elapsed = start.elapsed();
        if duration.is_some_and(|limit| elapsed >= limit) {
            break;
        }
        let current_slot = (elapsed.as_nanos() / FRAME_PERIOD.as_nanos()) as i64;
        if current_slot < frame_index {
            let remaining = FRAME_PERIOD
                - Duration::from_nanos((elapsed.as_nanos() % FRAME_PERIOD.as_nanos()) as u64);
            thread::sleep(remaining);
            continue;
        }

        // Skip missed slots so overload cannot cause a burst of old frames.
        let timecode = Timecode::from_ticks(epoch + current_slot * FRAME_TICKS);
        let millis = (current_slot as u64) * FRAME_PERIOD.as_millis() as u64;
        draw_clock(video.data_mut(), millis);
        video.set_timecode(timecode);
        audio.set_timecode(timecode);
        sender.send_audio(&audio);
        sender.send_video(&video)?;
        frame_index = current_slot + 1;
    }
    Ok(())
}

fn draw_clock(video: &mut [u8], millis: u64) {
    const SCALE: usize = 8;
    const PADDING: usize = 12;
    const CHAR_WIDTH: usize = 4 * SCALE;
    const BOX_WIDTH: usize = 12 * CHAR_WIDTH + PADDING * 2;
    const LEFT: usize = (WIDTH - BOX_WIDTH) / 2;
    const TOP: usize = HEIGHT * 3 / 4;

    let text = format!(
        "{:02}:{:02}:{:02}.{:03}",
        millis / 3_600_000 % 100,
        millis / 60_000 % 60,
        millis / 1_000 % 60,
        millis % 1_000
    );
    for y in TOP..TOP + 5 * SCALE + PADDING * 2 {
        let start = (y * WIDTH + LEFT) * 2;
        for pair in video[start..start + BOX_WIDTH * 2].as_chunks_mut::<4>().0 {
            pair.copy_from_slice(&[128, 16, 128, 16]);
        }
    }

    for (column, character) in text.bytes().enumerate() {
        let glyph = match character {
            b'0'..=b'9' => DIGITS[(character - b'0') as usize],
            b':' => DIGITS[10],
            _ => [0, 0, 0, 0, 2],
        };
        for (row, mask) in glyph.into_iter().enumerate() {
            for x in 0..3 {
                if mask & (4 >> x) != 0 {
                    for dy in 0..SCALE {
                        let y = TOP + PADDING + row * SCALE + dy;
                        let start =
                            (y * WIDTH + LEFT + PADDING + column * CHAR_WIDTH + x * SCALE) * 2;
                        for luma in video[start + 1..start + SCALE * 2].iter_mut().step_by(2) {
                            *luma = 235;
                        }
                    }
                }
            }
        }
    }
}

pub fn valid_video(frame: &impl VideoSource) -> bool {
    let rate = frame.frame_rate();
    frame.width() == WIDTH as u32
        && frame.height() == HEIGHT as u32
        && frame.pixel_format() == PixelFormat::Uyvy
        && u64::from(rate.numerator()) == u64::from(FPS) * u64::from(rate.denominator())
        && frame.timestamp().is_some()
        && frame.timecode() != Timecode::SYNTHESIZE
}

pub fn valid_audio(frame: &impl AudioSource) -> bool {
    frame.sample_rate() == SAMPLE_RATE
        && frame.num_channels() == 2
        && frame.num_samples() == SAMPLES
        && frame.timestamp().is_some()
        && frame.timecode() != Timecode::SYNTHESIZE
}
