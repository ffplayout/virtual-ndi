use crate::{Result, rate::Rate};
use grafton_ndi::{
    AudioFrame, AudioSource, Ndi, PixelFormat, Sender, SenderOptions, Timecode, VideoFrame,
    VideoSource,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

const WIDTH: usize = 1920;
const HEIGHT: usize = 1080;
const SAMPLE_RATE: u32 = 48_000;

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
    rate: Rate,
    duration: Option<Duration>,
    stopping: &AtomicBool,
) -> Result<()> {
    let mut video = VideoFrame::builder()
        .resolution(WIDTH as u32, HEIGHT as u32)
        .pixel_format(PixelFormat::Uyvy)
        .frame_rate(rate.sdk())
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

    // Fractional rates alternate between floor/ceil samples per video frame.
    // Allocate those two layouts once; phase is based on the absolute sample index.
    let min_samples = rate.sample(1) as u32;
    let mut audio_frames = [make_audio(min_samples)?, make_audio(min_samples + 1)?];

    let sender = Sender::new(
        ndi,
        &SenderOptions::new(name)
            .clock_video(false)
            .clock_audio(false),
    )?;
    println!("Sending {}", sender.source()?.name());
    let start = Instant::now();
    let epoch = ndi.timestamp()?.ticks();
    let mut frame_index = 0u64;
    while !stopping.load(Ordering::Relaxed) {
        let elapsed = start.elapsed();
        if duration.is_some_and(|limit| elapsed >= limit) {
            break;
        }
        let current_slot = rate.slot(elapsed);
        if current_slot < frame_index {
            let remaining = rate.deadline(frame_index).saturating_sub(elapsed);
            thread::sleep(remaining.min(Duration::from_millis(50)));
            continue;
        }

        // Skip missed slots so overload cannot cause a burst of old frames.
        let video_ticks = epoch
            .checked_add(rate.ticks(current_slot) as i64)
            .ok_or("video timecode overflow")?;
        let first_sample = rate.sample(current_slot);
        let count = rate.sample(current_slot + 1) - first_sample;
        let audio = &mut audio_frames[(count - u64::from(min_samples)) as usize];
        fill_tone(audio.data_mut(), first_sample);
        let audio_ticks = epoch
            .checked_add((u128::from(first_sample) * 10_000_000 / u128::from(SAMPLE_RATE)) as i64)
            .ok_or("audio timecode overflow")?;
        draw_clock(video.data_mut(), rate.millis(current_slot));
        video.set_timecode(Timecode::from_ticks(video_ticks));
        audio.set_timecode(Timecode::from_ticks(audio_ticks));
        sender.send_audio(audio);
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

pub fn valid_video(frame: &impl VideoSource, expected: Option<Rate>) -> bool {
    let rate = frame.frame_rate();
    frame.width() == WIDTH as u32
        && frame.height() == HEIGHT as u32
        && frame.pixel_format() == PixelFormat::Uyvy
        && expected.is_none_or(|expected| expected.matches(rate))
        && frame.timestamp().is_some()
        && frame.timecode() != Timecode::SYNTHESIZE
}

pub fn valid_audio(frame: &impl AudioSource) -> bool {
    frame.sample_rate() == SAMPLE_RATE
        && frame.num_channels() == 2
        && (1..=SAMPLE_RATE).contains(&frame.num_samples())
        && frame.timestamp().is_some()
        && frame.timecode() != Timecode::SYNTHESIZE
}

fn make_audio(samples: u32) -> Result<AudioFrame> {
    AudioFrame::builder()
        .sample_rate(SAMPLE_RATE)
        .num_channels(2)
        .num_samples(samples)
        .build()
        .map_err(|error| error.to_string().into())
}

fn fill_tone(planar: &mut [f32], first: u64) {
    let samples = planar.len() / 2;
    for i in 0..samples {
        let phase = (first + i as u64) % 48;
        let value = (std::f32::consts::TAU * phase as f32 / 48.0).sin() * 0.1;
        planar[i] = value;
        planar[samples + i] = value;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tone_phase_survives_fractional_frame_boundaries_and_skips() {
        let rate: Rate = "30000/1001".parse().unwrap();
        for frame in [0, 1, 2, 7, 10000] {
            let first = rate.sample(frame);
            let count = (rate.sample(frame + 1) - first) as usize;
            let mut samples = vec![0.0; count * 2];
            fill_tone(&mut samples, first);
            for i in 0..count {
                let expected =
                    (std::f32::consts::TAU * ((first + i as u64) % 48) as f32 / 48.0).sin() * 0.1;
                assert_eq!(samples[i], expected);
                assert_eq!(samples[count + i], expected);
            }
        }
    }
}
