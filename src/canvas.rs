//! Spotify's Canvas: the short looping video its app shows behind a song.
//! Full screen lyrics play it behind the words. It is decoded on a thread
//! of its own, only while it shows and the song plays, a frame or two
//! ahead of the screen, and each frame is cut to the part the window shows,
//! so the window never waits for it and uploads no more than it draws.

use std::io::Cursor;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

/// How many decoded frames wait for the screen at most.
const FRAMES_AHEAD: usize = 2;
/// The longest and the shortest a frame shows, whatever the file says, so
/// that a broken duration neither freezes the video nor races it.
const LONGEST_FRAME: Duration = Duration::from_millis(250);
const SHORTEST_FRAME: Duration = Duration::from_millis(8);
/// How far behind the video's clock the window may fall before the video
/// waits for it instead of rushing to catch up, in seconds.
const MOST_BEHIND: f64 = 0.25;
/// What comes before each NAL unit in the stream the decoder reads.
const START_CODE: [u8; 4] = [0, 0, 0, 1];

/// A decoded frame and how long it shows.
struct Frame {
    image: egui::ColorImage,
    shows_for: Duration,
}

/// A Canvas video playing for one song.
pub struct Player {
    uri: String,
    frames: mpsc::Receiver<Frame>,
    /// How many times as wide as tall the place the frames fill is, as the
    /// bits of an `f32`: the decoding thread cuts each frame to it.
    aspect: Arc<AtomicU32>,
    /// Tells the decoding thread to stop.
    stop: Arc<AtomicBool>,
    texture: Option<egui::TextureHandle>,
    /// When the frame on screen gives way to the next, on the input clock.
    next_at: Option<f64>,
}

impl Player {
    /// Starts playing `video`, an MP4 file, for the song `uri`; only its
    /// first frame when `still`, for reduced motion.
    pub fn new(uri: &str, video: Arc<[u8]>, still: bool) -> Self {
        let (sender, frames) = mpsc::sync_channel(FRAMES_AHEAD);
        let aspect = Arc::new(AtomicU32::new(0f32.to_bits()));
        let stop = Arc::new(AtomicBool::new(false));
        let (thread_aspect, thread_stop) = (aspect.clone(), stop.clone());
        let spawned = std::thread::Builder::new()
            .name("canvas".into())
            .spawn(move || {
                if let Err(error) = decode(&video, &sender, &thread_aspect, &thread_stop, still) {
                    log::info!("the Canvas video stopped: {error:#}");
                }
            });
        if let Err(error) = spawned {
            log::warn!("no thread to play the Canvas video on: {error}");
        }
        Self {
            uri: uri.to_string(),
            frames,
            aspect,
            stop,
            texture: None,
            next_at: None,
        }
    }

    /// The song it plays for.
    pub fn uri(&self) -> &str {
        &self.uri
    }

    /// Whether a frame of it shows yet.
    pub fn showing(&self) -> bool {
        self.texture.is_some()
    }

    /// The frame to fill `rect` with now, `None` until the first is
    /// decoded. While the song is `playing` the frames follow one another
    /// at the video's pace and the next is drawn when it is due; paused,
    /// the video holds still.
    pub fn frame(
        &mut self,
        ctx: &egui::Context,
        rect: egui::Rect,
        playing: bool,
    ) -> Option<&egui::TextureHandle> {
        if rect.height() > 0.0 {
            let aspect = rect.width() / rect.height();
            self.aspect.store(aspect.to_bits(), Ordering::Relaxed);
        }
        let now = ctx.input(|input| input.time);
        let due = self.next_at.is_none_or(|at| now >= at);
        if due && (playing || self.texture.is_none()) {
            match self.frames.try_recv() {
                Ok(frame) => {
                    match &mut self.texture {
                        Some(texture) => texture.set(frame.image, egui::TextureOptions::LINEAR),
                        None => {
                            self.texture = Some(ctx.load_texture(
                                "canvas",
                                frame.image,
                                egui::TextureOptions::LINEAR,
                            ));
                        }
                    }
                    // Keep to the video's clock, unless the window fell
                    // behind it.
                    let from = self
                        .next_at
                        .filter(|at| now - at < MOST_BEHIND)
                        .unwrap_or(now);
                    self.next_at = Some(from + frame.shows_for.as_secs_f64());
                }
                // The next frame is still being decoded.
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(10));
                }
                // The video has ended, or could not go on: its last frame
                // stays and nothing more is due, so no pass is asked for.
                Err(mpsc::TryRecvError::Disconnected) => self.next_at = None,
            }
        }
        if playing && let Some(at) = self.next_at {
            ctx.request_repaint_after(Duration::from_secs_f64((at - now).max(0.0)));
        }
        self.texture.as_ref()
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        // A thread waiting to hand over a frame learns it from the channel.
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Decodes the MP4 `video` frame by frame, over and over, and hands each
/// frame to `frames`, cut to `aspect`, until told to `stop` or nobody takes
/// them; only the first frame when `still`.
fn decode(
    video: &[u8],
    frames: &mpsc::SyncSender<Frame>,
    aspect: &AtomicU32,
    stop: &AtomicBool,
    still: bool,
) -> anyhow::Result<()> {
    use openh264::decoder::{Decoder, DecoderConfig, Flush};
    let mut reader = mp4::Mp4Reader::read_header(Cursor::new(video), video.len() as u64)?;
    let (track_id, timescale, samples, units) = {
        let track = reader
            .tracks()
            .values()
            .find(|track| matches!(track.media_type(), Ok(mp4::MediaType::H264)))
            .ok_or_else(|| anyhow::anyhow!("the Canvas has no H.264 video"))?;
        let units = Units::for_track(track)?;
        (
            track.track_id(),
            track.timescale().max(1),
            track.sample_count(),
            units,
        )
    };
    // Frames come out in the order they show, which can lag the order they
    // are stored in; what is left at the end comes out by flushing.
    let new_decoder = || {
        Decoder::with_api_config(
            openh264::OpenH264API::from_source(),
            DecoderConfig::new().flush_after_decode(Flush::NoFlush),
        )
    };
    let mut decoder = new_decoder()?;
    let mut stream = Vec::new();
    let mut rgba = Vec::new();
    let mut shows_for = SHORTEST_FRAME;
    let mut hand_over = |yuv: &openh264::decoder::DecodedYUV<'_>, shows_for: Duration| {
        use openh264::formats::YUVSource;
        let (width, height) = yuv.dimensions();
        rgba.resize(width * height * 4, 0);
        yuv.write_rgba8(&mut rgba);
        let aspect = f32::from_bits(aspect.load(Ordering::Relaxed));
        let image = cut(&rgba, [width, height], aspect);
        frames.send(Frame { image, shows_for }).is_ok() && !still
    };
    // A decoder starts at a key frame. After a frame it could not decode a
    // fresh one waits for the next: OpenH264 can refuse every frame after a
    // bad one, as it refused real Canvases' second time round, out of
    // picture buffers.
    let mut afresh = true;
    loop {
        for sample_id in 1..=samples {
            if stop.load(Ordering::Relaxed) {
                return Ok(());
            }
            let Some(sample) = reader.read_sample(track_id, sample_id)? else {
                continue;
            };
            if afresh && !sample.is_sync {
                continue;
            }
            afresh = false;
            units.annex_b(&sample.bytes, &mut stream);
            shows_for = Duration::from_secs_f64(f64::from(sample.duration) / f64::from(timescale))
                .clamp(SHORTEST_FRAME, LONGEST_FRAME);
            let failed = match decoder.decode(&stream) {
                Ok(Some(yuv)) => {
                    if !hand_over(&yuv, shows_for) {
                        return Ok(());
                    }
                    false
                }
                Ok(None) => false,
                Err(error) => {
                    log::debug!("a Canvas frame did not decode: {error}");
                    true
                }
            };
            if failed {
                decoder = new_decoder()?;
                afresh = true;
            }
        }
        for yuv in decoder.flush_remaining().unwrap_or_default() {
            if !hand_over(&yuv, shows_for) {
                return Ok(());
            }
        }
        if samples == 0 {
            return Ok(());
        }
        // A decoder that has seen the end may give nothing more: the next
        // time round starts with a fresh one.
        decoder = new_decoder()?;
        afresh = true;
        // The video loops: it starts again from its first frame, a key
        // frame that needs nothing before it.
    }
}

/// The part of the RGBA picture `rgba`, `size` pixels, that shows where it
/// covers a place `aspect` times as wide as tall, as an image.
fn cut(rgba: &[u8], size: [usize; 2], aspect: f32) -> egui::ColorImage {
    let [width, _] = size;
    let [left, top, columns, rows] = shown(size, aspect);
    let mut shown = Vec::with_capacity(columns * rows * 4);
    for row in top..top + rows {
        let start = (row * width + left) * 4;
        shown.extend_from_slice(&rgba[start..start + columns * 4]);
    }
    // Every pixel is opaque, so its colour is the same premultiplied.
    egui::ColorImage::from_rgba_premultiplied([columns, rows], &shown)
}

/// Which part of a picture `size` pixels shows where it covers a place
/// `aspect` times as wide as tall, cut evenly from both sides: its left,
/// top, width and height. All of it when the place has no shape yet.
fn shown([width, height]: [usize; 2], aspect: f32) -> [usize; 4] {
    if aspect.is_nan() || aspect <= 0.0 || width == 0 || height == 0 {
        return [0, 0, width, height];
    }
    if aspect > width as f32 / height as f32 {
        let rows = ((width as f32 / aspect).round() as usize).clamp(1, height);
        [0, (height - rows) / 2, width, rows]
    } else {
        let columns = ((height as f32 * aspect).round() as usize).clamp(1, width);
        [(width - columns) / 2, 0, columns, height]
    }
}

/// Turns the samples of an MP4's H.264 track, where each NAL unit follows
/// its length, into the stream the decoder reads, where each follows a
/// start code, with the track's parameter sets before every key frame.
struct Units {
    length_size: usize,
    parameters: Vec<u8>,
}

impl Units {
    fn for_track(track: &mp4::Mp4Track) -> anyhow::Result<Self> {
        let avc = &track
            .trak
            .mdia
            .minf
            .stbl
            .stsd
            .avc1
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("the Canvas video is not H.264"))?
            .avcc;
        let mut parameters = Vec::new();
        for set in avc
            .sequence_parameter_sets
            .iter()
            .chain(&avc.picture_parameter_sets)
        {
            parameters.extend_from_slice(&START_CODE);
            parameters.extend_from_slice(&set.bytes);
        }
        Ok(Self {
            length_size: usize::from(avc.length_size_minus_one & 3) + 1,
            parameters,
        })
    }

    /// `sample` as the decoder reads it, in `out`.
    fn annex_b(&self, sample: &[u8], out: &mut Vec<u8>) {
        out.clear();
        let mut rest = sample;
        let mut key = false;
        while rest.len() > self.length_size {
            let (length, tail) = rest.split_at(self.length_size);
            let length = length
                .iter()
                .fold(0usize, |length, byte| (length << 8) | usize::from(*byte));
            let Some((unit, tail)) = tail.split_at_checked(length) else {
                break;
            };
            key |= unit.first().is_some_and(|byte| byte & 0x1f == 5);
            out.extend_from_slice(&START_CODE);
            out.extend_from_slice(unit);
            rest = tail;
        }
        if key {
            out.splice(0..0, self.parameters.iter().copied());
        }
    }
}

/// An MP4 video `frames` frames long, `width` by `height` pixels, 40
/// milliseconds a frame, as a Canvas is made: H.264 in an MP4 file. `paint`
/// paints each frame, given its number and its pixels.
#[cfg(any(test, feature = "demo"))]
pub fn made_video(
    width: usize,
    height: usize,
    frames: usize,
    paint: impl Fn(usize, &mut [[u8; 3]]),
) -> anyhow::Result<Vec<u8>> {
    let mut encoder = openh264::encoder::Encoder::new()?;
    let mut rgb = vec![[0u8; 3]; width * height];
    let (mut sps, mut pps, mut samples) = (Vec::new(), Vec::new(), Vec::new());
    for index in 0..frames {
        paint(index, &mut rgb);
        let source = openh264::formats::RgbSliceU8::new(rgb.as_flattened(), (width, height));
        let picture = openh264::formats::YUVBuffer::from_rgb_source(source);
        let stream = encoder.encode(&picture)?.to_vec();
        let mut sample = Vec::new();
        for unit in openh264::nal_units(&stream) {
            let zeros = unit.iter().take_while(|byte| **byte == 0).count();
            let unit = &unit[zeros + 1..];
            match unit[0] & 0x1f {
                7 => sps = unit.to_vec(),
                8 => pps = unit.to_vec(),
                _ => {
                    sample.extend(u32::try_from(unit.len())?.to_be_bytes());
                    sample.extend_from_slice(unit);
                }
            }
        }
        samples.push(sample);
    }
    let config = mp4::Mp4Config {
        major_brand: "isom".parse()?,
        minor_version: 512,
        compatible_brands: vec!["isom".parse()?, "avc1".parse()?],
        timescale: 1000,
    };
    let mut writer = mp4::Mp4Writer::write_start(Cursor::new(Vec::new()), &config)?;
    writer.add_track(&mp4::TrackConfig {
        track_type: mp4::TrackType::Video,
        timescale: 1000,
        language: "und".into(),
        media_conf: mp4::MediaConfig::AvcConfig(mp4::AvcConfig {
            width: u16::try_from(width)?,
            height: u16::try_from(height)?,
            seq_param_set: sps,
            pic_param_set: pps,
        }),
    })?;
    for (index, sample) in samples.into_iter().enumerate() {
        writer.write_sample(
            1,
            &mp4::Mp4Sample {
                start_time: index as u64 * 40,
                duration: 40,
                rendering_offset: 0,
                is_sync: index == 0,
                bytes: mp4::Bytes::from(sample),
            },
        )?;
    }
    writer.write_end()?;
    Ok(writer.into_writer().into_inner())
}

/// A Canvas for demo mode: bands of colour drifting down a picture shaped
/// like a phone's screen, as Canvas videos are.
#[cfg(feature = "demo")]
pub fn demo_video() -> anyhow::Result<Vec<u8>> {
    let (width, height) = (360, 640);
    made_video(width, height, 48, |frame, rgb| {
        for (index, pixel) in rgb.iter_mut().enumerate() {
            let (x, y) = (index % width, index / width);
            let wave = ((x / 2 + y + frame * 8) % 256) as u8;
            *pixel = [wave, 255 - wave / 2, 90 + wave / 3];
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A green video `frames` frames long, 64 by 48 pixels.
    fn sample_video(frames: usize) -> Vec<u8> {
        made_video(64, 48, frames, |_, rgb| rgb.fill([0, 200, 0])).unwrap()
    }

    /// A Canvas plays its frames in turn, cut to the window, at its own
    /// pace, and starts again when it ends; reduced motion gets one frame.
    #[test]
    fn a_canvas_plays_its_frames_cut_to_the_window_and_loops() {
        let video = sample_video(3);
        let aspect = AtomicU32::new(2f32.to_bits());
        let stop = AtomicBool::new(false);
        let (sender, frames) = mpsc::sync_channel(8);
        std::thread::scope(|scope| {
            scope.spawn(|| decode(&video, &sender, &aspect, &stop, false).unwrap());
            let played: Vec<Frame> = (0..5)
                .map(|_| frames.recv_timeout(Duration::from_secs(20)).unwrap())
                .collect();
            stop.store(true, Ordering::Relaxed);
            drop(frames);
            for frame in played {
                assert_eq!(
                    frame.image.resolution(),
                    [64, 32],
                    "the middle rows of 64 by 48"
                );
                assert_eq!(frame.shows_for, Duration::from_millis(40));
                let pixel = frame.image.pixels()[0];
                assert!(pixel.g() > pixel.r() && pixel.g() > pixel.b(), "{pixel:?}");
                assert_eq!(pixel.a(), 255, "opaque");
            }
        });
        let (sender, frames) = mpsc::sync_channel(8);
        decode(&video, &sender, &AtomicU32::new(0), &stop_not(), true).unwrap();
        assert_eq!(frames.try_iter().count(), 1, "one still frame");
    }

    /// A video that has ended, as a still one does after its first frame,
    /// holds that frame and asks for no more passes, where it asked for
    /// one after another without end.
    #[test]
    fn a_canvas_that_has_ended_asks_for_no_more_passes() {
        let ctx = egui::Context::default();
        let mut player = Player::new("spotify:track:x", sample_video(3).into(), true);
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(64.0, 32.0));
        let (mut shown, mut delay) = (false, Duration::ZERO);
        for pass in 0..400 {
            let input = egui::RawInput {
                time: Some(f64::from(pass) * 0.05),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                shown |= player.frame(ui.ctx(), rect, true).is_some();
            });
            output.textures_delta.clear();
            delay = output.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
            if shown && delay == Duration::MAX {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(shown, "the still frame shows");
        assert_eq!(delay, Duration::MAX, "nothing more is due");
    }

    fn stop_not() -> AtomicBool {
        AtomicBool::new(false)
    }

    /// A picture covering a place keeps its middle, cut evenly from the
    /// sides that do not fit.
    #[test]
    fn a_frame_keeps_the_part_that_covers_the_window() {
        assert_eq!(shown([720, 1280], 16.0 / 9.0), [0, 437, 720, 405]);
        assert_eq!(shown([1280, 720], 9.0 / 16.0), [437, 0, 405, 720]);
        assert_eq!(shown([720, 1280], 720.0 / 1280.0), [0, 0, 720, 1280]);
        assert_eq!(shown([720, 1280], 0.0), [0, 0, 720, 1280]);
        let rgba: Vec<u8> = (0..4 * 3).flat_map(|i| [i as u8, 0, 0, 255]).collect();
        let image = cut(&rgba, [4, 3], 4.0);
        assert_eq!(image.resolution(), [4, 1]);
        assert_eq!(image.pixels()[0].r(), 4, "the middle row");
    }

    /// Each unit of a sample follows a start code instead of its length,
    /// and a key frame brings the parameter sets along.
    #[test]
    fn samples_become_the_stream_the_decoder_reads() {
        let units = Units {
            length_size: 4,
            parameters: vec![0, 0, 0, 1, 0x67, 1, 0, 0, 0, 1, 0x68, 2],
        };
        let mut out = Vec::new();
        units.annex_b(&[0, 0, 0, 2, 0x41, 9, 0, 0, 0, 1, 0x41], &mut out);
        assert_eq!(out, [0, 0, 0, 1, 0x41, 9, 0, 0, 0, 1, 0x41]);
        units.annex_b(&[0, 0, 0, 2, 0x65, 7], &mut out);
        assert_eq!(
            out,
            [
                0, 0, 0, 1, 0x67, 1, 0, 0, 0, 1, 0x68, 2, 0, 0, 0, 1, 0x65, 7
            ]
        );
        units.annex_b(&[0, 0, 0, 9, 0x41], &mut out);
        assert!(out.is_empty(), "a cut-off unit is dropped");
    }
}
