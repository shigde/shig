//! Reproduce a live H.264 resolution change after HLS initialization.
//! Generate valid frames locally; no downloaded recording or external server is required.
use super::*;
use bytes::Bytes;
use gstreamer::prelude::*;

fn keyframe(width: u32, height: u32) -> Bytes {
    encoded_frames(width, height, 1).remove(0)
}

fn encoded_frames(width: u32, height: u32, count: usize) -> Vec<Bytes> {
    gstreamer::init().unwrap();
    let pipeline = gstreamer::parse::launch(&format!(
        "videotestsrc num-buffers={count} ! video/x-raw,width={width},height={height},framerate=30/1 \
         ! videoconvert ! video/x-raw,format=I420 \
         ! x264enc tune=zerolatency byte-stream=true key-int-max=100 bframes=0 \
         ! video/x-h264,profile=baseline,stream-format=byte-stream,alignment=au ! appsink name=encoded sync=false"
    ))
    .unwrap()
    .downcast::<gstreamer::Pipeline>()
    .unwrap();
    let sink = pipeline
        .by_name("encoded")
        .unwrap()
        .downcast::<gstreamer_app::AppSink>()
        .unwrap();
    pipeline.set_state(gstreamer::State::Playing).unwrap();
    let mut frames = Vec::new();
    for _ in 0..count {
        let sample = sink
            .try_pull_sample(gstreamer::ClockTime::from_seconds(5))
            .expect("x264 must produce the requested frames");
        let data = sample.buffer().unwrap().map_readable().unwrap();
        frames.push(Bytes::copy_from_slice(&data));
    }
    pipeline.set_state(gstreamer::State::Null).unwrap();
    frames
}

fn push(track: &mut moq_mux::import::Track, frame: &Bytes, second: u64) {
    track
        .decode(
            frame.clone(),
            Some(moq_net::Timestamp::from_micros(second * 1_000_000).unwrap()),
        )
        .unwrap();
}

fn init_dimensions(init: &[u8]) -> (u32, u32) {
    let offset = init
        .windows(4)
        .position(|bytes| bytes == b"avcC")
        .expect("recording init must contain an AVC configuration");
    let size = u32::from_be_bytes(init[offset - 4..offset].try_into().unwrap()) as usize;
    let config = moq_mux::codec::h264::config(&init[offset + 4..offset + size - 4]).unwrap();
    (config.coded_width.unwrap(), config.coded_height.unwrap())
}

async fn record_after_initialization(
    initial_size: (u32, u32),
    changes: bool,
    stop_live: bool,
    discontinuities: &[u64],
) -> anyhow::Result<()> {
    let initial = keyframe(initial_size.0, initial_size.1);
    let hd = keyframe(1280, 720);
    let small = keyframe(960, 540);
    let delta = if discontinuities.is_empty() {
        None
    } else {
        Some(encoded_frames(1280, 720, 2).remove(1))
    };
    let root = std::env::temp_dir().join(format!("shig-resolution-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&root).await.unwrap();
    let result = async {
        let origin = moq_tokio::origin::spawn();
        let route = origin.route("resolution-test", Default::default()).unwrap();
        let mut broadcast = route.broadcast().clone();
        let mut catalog =
            moq_mux::catalog::Producer::<()>::new(&mut broadcast, Default::default()).unwrap();
        let reservation = catalog.reserve();
        let mut track = moq_mux::import::Track::video(
            broadcast.reserve_track("video").unwrap(),
            catalog.reserve(),
            moq_mux::import::VideoInit::new(moq_mux::import::VideoFormat::H264, Bytes::new()),
        )
        .unwrap();
        let opus_head = moq_mux::codec::opus::Config::new(48_000, 2)
            .encode()
            .unwrap();
        let mut audio = moq_mux::import::Track::audio(
            broadcast.reserve_track("audio").unwrap(),
            catalog.reserve(),
            moq_mux::import::AudioInit::new(moq_mux::import::AudioFormat::Opus, opus_head),
        )
        .unwrap();
        drop(reservation);
        let audio_second = |audio: &mut moq_mux::import::Track, second: u64| {
            for packet in 0..50 {
                audio
                    .decode(
                        Bytes::from_static(&[0xf8, 0xff, 0xfe]),
                        Some(
                            moq_net::Timestamp::from_micros(second * 1_000_000 + packet * 20_000)
                                .unwrap(),
                        ),
                    )
                    .unwrap();
                audio.cut(None).unwrap();
            }
        };
        for second in 0..6 {
            push(&mut track, &initial, second);
            audio_second(&mut audio, second);
        }
        let source = moq_mux::Source::new(
            origin.consume(),
            origin
                .consume()
                .request("resolution-test", None)
                .await
                .unwrap(),
        );
        let writer = HlsWriter::open(source, root.join("recording"))
            .await
            .context("Open test HLS recording")?;
        // Force HLS to resolve and cache the old SPS/PPS before HD frames arrive.
        let mut renditions = writer.broadcaster.renditions();
        let rendition = loop {
            if let Some(Event::Added(rendition)) = renditions.next().await? {
                if matches!(rendition.kind, Kind::Video) {
                    break rendition;
                }
            }
        };
        let before = rendition
            .segments()
            .init()
            .await?
            .expect("initialized HLS video");
        anyhow::ensure!(
            init_dimensions(&before) == initial_size,
            "invalid test setup"
        );
        let stop = CancellationToken::new();
        let task = tokio::spawn(writer.run(stop.clone()));
        for second in 6..34 {
            if discontinuities.contains(&second) {
                // End the previous keyframe group with an actual delta frame at
                // the segment boundary. The following empty marker is then the
                // new range's first group (keyframe=false), followed by an IDR.
                push(&mut track, delta.as_ref().unwrap(), second);
                track
                    .cut(Some(
                        moq_net::Timestamp::from_micros(second * 1_000_000).unwrap(),
                    ))
                    .unwrap();
                track.discontinuity().unwrap();
            }
            let frame = if changes && (14..22).contains(&second) {
                &small
            } else {
                &hd
            };
            push(&mut track, frame, second);
            audio_second(&mut audio, second);
            tokio::task::yield_now().await;
        }
        if stop_live {
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let mut folders = fs::read_dir(root.join("recording")).await.unwrap();
                    let mut inits = 0;
                    while let Some(folder) = folders.next_entry().await.unwrap() {
                        if !folder.file_type().await.unwrap().is_dir() {
                            continue;
                        }
                        let mut files = fs::read_dir(folder.path()).await.unwrap();
                        while let Some(file) = files.next_entry().await.unwrap() {
                            if file.file_name().to_string_lossy().starts_with("init.") {
                                let init = fs::read(file.path()).await.unwrap();
                                if init.windows(4).any(|w| w == b"avcC") {
                                    inits += 1;
                                }
                            }
                        }
                    }
                    if inits >= 3 {
                        break;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            stop.cancel();
        } else {
            let _video_finished = track.finish().unwrap();
            let _audio_finished = audio.finish().unwrap();
            catalog.finish().unwrap();
            broadcast.close();
        }
        tokio::time::timeout(Duration::from_secs(5), task)
            .await??
            .context("Run test HLS recording")?;
        if stop_live {
            assert!(
                !broadcast.consume().is_closed(),
                "recording stop closed the live stream"
            );
        }
        let master = fs::read_to_string(root.join("recording/master.m3u8")).await?;
        let playlist = fs::read_to_string(root.join("recording/track-0/media.m3u8")).await?;
        let mut sizes = Vec::new();
        let mut init = Vec::new();
        let mut gap = false;
        for line in playlist.lines() {
            if line == "#EXT-X-GAP" {
                gap = true;
            }
            if let Some(name) = line
                .strip_prefix("#EXT-X-MAP:URI=\"")
                .and_then(|line| line.strip_suffix('"'))
            {
                init = fs::read(root.join("recording/track-0").join(name)).await?;
                sizes.push(init_dimensions(&init));
            } else if line.ends_with(".m4s") {
                if std::mem::take(&mut gap) {
                    continue;
                }
                let media = fs::read(root.join("recording/track-0").join(line)).await?;
                decode_segment(&init, &media, init_dimensions(&init));
            }
        }
        // The last group opened before Record can complete afterward and is
        // correctly retained with its original SPS, rather than relabelled HD.
        let expected = if changes {
            vec![(1280, 720), (960, 540), (1280, 720)]
        } else if initial_size != (1280, 720) {
            vec![initial_size, (1280, 720)]
        } else {
            vec![(1280, 720)]
        };
        assert_eq!(sizes, expected, "wrong SPS sequence; playlist: {playlist}");
        if !discontinuities.is_empty() {
            assert_eq!(
                playlist.matches("#EXT-X-DISCONTINUITY\n").count(),
                3,
                "the control marker and both resolution changes must be preserved"
            );
        }
        let audio_playlist = fs::read_to_string(root.join("recording/track-1/media.m3u8")).await?;
        assert_eq!(
            playlist.matches("#EXT-X-DISCONTINUITY\n").count(),
            audio_playlist.matches("#EXT-X-DISCONTINUITY\n").count()
        );
        assert_eq!(
            playlist
                .lines()
                .filter(|l| l.starts_with("#EXTINF:"))
                .collect::<Vec<_>>(),
            audio_playlist
                .lines()
                .filter(|l| l.starts_with("#EXTINF:"))
                .collect::<Vec<_>>()
        );
        assert!(master.contains("track-0/media.m3u8"));
        assert!(master.contains("RESOLUTION=1280x720"));
        let video_scale = init_timescale(&init);
        let audio_init_name = audio_playlist
            .lines()
            .find_map(|line| line.strip_prefix("#EXT-X-MAP:URI=\"")?.strip_suffix('"'))
            .unwrap();
        let audio_init = fs::read(root.join("recording/track-1").join(audio_init_name)).await?;
        let audio_scale = init_timescale(&audio_init);
        let mut previous = None;
        let gap_uris: BTreeSet<_> = {
            let mut gap = false;
            playlist
                .lines()
                .filter_map(|line| {
                    if line == "#EXT-X-GAP" {
                        gap = true;
                    }
                    if line.ends_with(".m4s") && std::mem::take(&mut gap) {
                        Some(line)
                    } else {
                        None
                    }
                })
                .collect()
        };
        let audio_uris: Vec<_> = audio_playlist
            .lines()
            .filter(|line| line.ends_with(".m4s"))
            .collect();
        for (uri, audio_uri) in playlist
            .lines()
            .filter(|line| line.ends_with(".m4s"))
            .zip(audio_uris)
        {
            if gap_uris.contains(uri) {
                continue;
            }
            let video = fs::read(root.join("recording/track-0").join(uri)).await?;
            let audio = fs::read(root.join("recording/track-1").join(audio_uri)).await?;
            let video_start = fragment_start(&video, video_scale);
            let audio_start = fragment_start(&audio, audio_scale);
            assert!(
                video_start.abs_diff(audio_start) <= Duration::from_millis(20),
                "A/V timestamps diverged at {uri}: video={video_start:?}, audio={audio_start:?}"
            );
            assert!(
                previous.is_none_or(|last| video_start > last),
                "timestamps reset at {uri}"
            );
            previous = Some(video_start);
        }
        Ok::<(), anyhow::Error>(())
    }
    .await;
    if result.is_ok() {
        fs::remove_dir_all(&root).await.unwrap();
    } else {
        eprintln!("HLS fixture retained at {}", root.display());
    }
    result
}

#[tokio::test]
async fn hd_recording_keeps_matching_decoder_dimensions() {
    record_after_initialization((1280, 720), false, false, &[])
        .await
        .unwrap();
}

#[tokio::test]
async fn hd_recording_uses_current_sps_after_smaller_initialization() {
    record_after_initialization((960, 540), false, false, &[])
        .await
        .unwrap();
}

#[tokio::test]
async fn recording_survives_720_to_540_to_720_with_aligned_audio() {
    record_after_initialization((1280, 720), true, false, &[])
        .await
        .unwrap();
}

#[tokio::test]
async fn adaptive_recording_can_stop_while_the_stream_remains_live() {
    record_after_initialization((1280, 720), true, true, &[])
        .await
        .unwrap();
}

#[tokio::test]
async fn empty_discontinuity_markers_before_keyframes_do_not_abort_recording() {
    record_after_initialization((1280, 720), true, false, &[8])
        .await
        .unwrap();
}

fn decode_segment(init: &[u8], media: &[u8], expected: (u32, u32)) {
    let pipeline = gstreamer::parse::launch(
        "appsrc name=input ! qtdemux ! h264parse ! avdec_h264 max-errors=0 output-corrupt=false ! appsink name=decoded sync=false"
    ).unwrap().downcast::<gstreamer::Pipeline>().unwrap();
    let source = pipeline
        .by_name("input")
        .unwrap()
        .downcast::<gstreamer_app::AppSrc>()
        .unwrap();
    let sink = pipeline
        .by_name("decoded")
        .unwrap()
        .downcast::<gstreamer_app::AppSink>()
        .unwrap();
    pipeline.set_state(gstreamer::State::Playing).unwrap();
    let bytes = [init, media].concat();
    source
        .push_buffer(gstreamer::Buffer::from_slice(bytes))
        .unwrap();
    source.end_of_stream().unwrap();
    let mut decoded = 0;
    while let Some(sample) = sink.try_pull_sample(gstreamer::ClockTime::from_seconds(5)) {
        let caps = sample.caps().unwrap().structure(0).unwrap();
        assert_eq!(
            (
                caps.get::<i32>("width").unwrap() as u32,
                caps.get::<i32>("height").unwrap() as u32
            ),
            expected
        );
        decoded += 1;
    }
    assert!(
        sink.is_eos(),
        "decoder stalled before the end of the segment"
    );
    let error = pipeline
        .bus()
        .unwrap()
        .pop_filtered(&[gstreamer::MessageType::Error]);
    pipeline.set_state(gstreamer::State::Null).unwrap();
    assert!(error.is_none(), "segment decoder error: {error:?}");
    assert!(
        decoded > 0,
        "each segment must decode with its own initialization"
    );
}

fn fragment_start(media: &[u8], timescale: u32) -> Duration {
    use mp4_atom::{Any, DecodeMaybe};
    let mut cursor = std::io::Cursor::new(media);
    while let Some(atom) = Any::decode_maybe(&mut cursor).unwrap() {
        if let Any::Moof(moof) = atom {
            let ticks = moof.traf[0].tfdt.as_ref().unwrap().base_media_decode_time;
            return Duration::from_secs_f64(ticks as f64 / f64::from(timescale));
        }
    }
    panic!("segment has no MP4 decode timestamp");
}

fn init_timescale(init: &[u8]) -> u32 {
    use mp4_atom::{Any, DecodeMaybe};
    let mut cursor = std::io::Cursor::new(init);
    while let Some(atom) = Any::decode_maybe(&mut cursor).unwrap() {
        if let Any::Moov(moov) = atom {
            return moov.trak[0].mdia.mdhd.timescale;
        }
    }
    panic!("initialization has no media timescale");
}
