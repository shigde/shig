//! H.264 recording using MoQ's aligned timeline and public CMAF muxer.
//!
//! Resolve each group's initialization from that group's inline parameter sets,
//! never from moq-hls's live, per-rendition initialization cache. The library
//! still owns frame parsing, timestamps, duration inference, and MP4 encoding.
use super::*;
use bytes::Bytes;
use moq_mux::{
    catalog::Stream,
    container::{fmp4::Muxer, Frame},
};
use std::collections::BTreeMap;

struct Part {
    muxer: Muxer,
    init: Bytes,
    frames: Vec<Frame>,
}

struct Track {
    name: String,
    relative: String,
    video: bool,
    codec: String,
    width: Option<u32>,
    height: Option<u32>,
    bandwidth: u64,
    _broadcast: moq_net::broadcast::Consumer,
    consumer: moq_net::track::Consumer,
    // Keep a live subscription so completed groups remain fetchable while recording.
    _subscription: moq_net::track::Subscriber,
    init: Option<Bytes>,
    playlist: String,
    target_duration: u64,
    needs_discontinuity: bool,
}

pub(super) struct Prepared {
    catalog: moq_mux::catalog::hang::Catalog,
    timeline: moq_mux::timeline::Consumer,
    tracks: Vec<Track>,
}

pub(super) async fn prepare(source: &moq_mux::Source) -> anyhow::Result<Option<Prepared>> {
    let mut catalogs = source
        .catalog::<()>(Default::default())
        .await
        .context("Subscribe to recording catalog")?;
    let Some(catalog) = catalogs.next().await.context("Read recording catalog")? else {
        bail!("Recording catalog is closed");
    };
    // Other video codecs retain the existing moq-hls recording path.
    if catalog.video.renditions.len() != 1
        || !catalog.video.renditions.values().all(|v| {
            let codec = v.codec.to_string();
            codec.starts_with("avc3.") && v.description.as_ref().is_none_or(|d| d.is_empty())
        })
    {
        return Ok(None);
    }
    let archive = catalog
        .archive
        .as_ref()
        .context("Recording source has no timeline")?;
    let broadcast = source
        .broadcast()
        .await
        .context("Resolve recording timeline source")?;
    let timeline = moq_mux::timeline::Consumer::<()>::subscribe(&broadcast, archive)
        .await
        .context("Subscribe to recording timeline")?;
    let mut tracks = Vec::new();
    for (name, config) in &catalog.video.renditions {
        let broadcast = source
            .resolve(config.broadcast.as_ref())
            .await
            .context("Resolve recording video source")?;
        let consumer = broadcast.track(name)?;
        let subscription = consumer
            .subscribe(None)
            .await
            .context("Subscribe to recording video")?;
        tracks.push(Track {
            name: name.clone(),
            relative: format!("track-{}", tracks.len()),
            video: true,
            codec: config.codec.to_string(),
            width: None,
            height: None,
            bandwidth: config.bitrate.unwrap_or(2_000_000),
            _broadcast: broadcast,
            consumer,
            _subscription: subscription,
            init: None,
            playlist: String::new(),
            target_duration: 1,
            needs_discontinuity: false,
        });
    }
    for (name, config) in &catalog.audio.renditions {
        let broadcast = source
            .resolve(config.broadcast.as_ref())
            .await
            .context("Resolve recording audio source")?;
        let consumer = broadcast.track(name)?;
        let subscription = consumer
            .subscribe(None)
            .await
            .context("Subscribe to recording audio")?;
        tracks.push(Track {
            name: name.clone(),
            relative: format!("track-{}", tracks.len()),
            video: false,
            codec: config.codec.to_string(),
            width: None,
            height: None,
            bandwidth: config.bitrate.unwrap_or(128_000),
            _broadcast: broadcast,
            consumer,
            _subscription: subscription,
            init: None,
            playlist: String::new(),
            target_duration: 1,
            needs_discontinuity: false,
        });
    }
    Ok(Some(Prepared {
        catalog,
        timeline,
        tracks,
    }))
}

pub(super) async fn record(
    writer: &HlsWriter,
    prepared: Prepared,
    stop: CancellationToken,
) -> anyhow::Result<u64> {
    let Prepared {
        catalog,
        mut timeline,
        mut tracks,
    } = prepared;
    for track in &tracks {
        fs::create_dir_all(writer.directory.join(&track.relative).join("seg")).await?;
    }
    let mut sequence = writer
        .after
        .checked_add(1)
        .context("Recording sequence overflow")?;
    let first_sequence = sequence;
    let mut duration = Duration::ZERO;
    let mut last_end = None;
    let mut interrupted = false;
    'recording: loop {
        let event = tokio::select! { biased;
            _ = stop.cancelled() => break,
            event = timeline.next() => event.context("Read recording timeline")?,
        };
        let Some(event) = event else { break };
        let entry = match event {
            moq_mux::timeline::Event::Push { entry, .. } => entry,
            moq_mux::timeline::Event::Skip(_) => {
                interrupted = true;
                continue;
            }
            _ => continue,
        };
        if entry.segment <= writer.after {
            continue;
        }
        let started = Instant::now();
        let start = Duration::from(entry.pts);
        let end = start
            .checked_add(entry.duration)
            .context("Recording timestamp overflow")?;
        let mut parts = BTreeMap::<String, Vec<Part>>::new();
        let mut boundaries = BTreeSet::from([start, end]);
        let mut discontinuities = BTreeSet::new();
        for track in &mut tracks {
            let Some(ranges) = entry.tracks.get(&track.name) else {
                continue;
            };
            let mut count = 0u64;
            for range in ranges {
                ensure!(range.end >= range.start, "Invalid recording group range");
                count =
                    count.saturating_add(range.end.saturating_sub(range.start).saturating_add(1));
                ensure!(count <= 4096, "Recording segment has too many groups");
            }
            let consumer = &track.consumer;
            let mut previous = track.init.clone();
            for range in ranges {
                for group in range.start..=range.end {
                    let mut muxer = if track.video {
                        let mut config = catalog.video.renditions[&track.name].clone();
                        // Catalog geometry can already describe a later keyframe. Derive
                        // geometry and avcC from the fetched group's own SPS/PPS instead.
                        config.coded_width = None;
                        config.coded_height = None;
                        Muxer::video(&config)?
                    } else {
                        Muxer::audio(&catalog.audio.renditions[&track.name])?
                    };
                    let mut fetched = tokio::select! {
                        _ = stop.cancelled() => break 'recording,
                        fetched = consumer.fetch_group(group, None) => fetched.with_context(|| format!("Fetch recording track {} group {group}", track.name))?,
                    };
                    let frames = tokio::select! {
                        _ = stop.cancelled() => break 'recording,
                        frames = muxer.read(&mut fetched) => frames?,
                    };
                    if frames.is_empty() {
                        // MoQ publishes discontinuities as empty, non-keyframe
                        // groups. They are control markers, not undecodable video.
                        track.needs_discontinuity |= track.video;
                        continue;
                    }
                    if track.video {
                        // Muxer::read marks every group's first frame as a keyframe.
                        // Validate the actual length-prefixed H.264 payload instead.
                        ensure!(
                            starts_with_idr(&frames[0].payload)?,
                            "Recording video does not start with a keyframe"
                        );
                    }
                    let init = muxer
                        .init()?
                        .context("Recording group has no decoder configuration")?;
                    let group_start = Duration::from(frames[0].timestamp);
                    if track.needs_discontinuity {
                        let boundary = group_start.max(start);
                        if boundary < end {
                            boundaries.insert(boundary);
                            discontinuities.insert(boundary);
                            track.needs_discontinuity = false;
                        }
                    }
                    if track.video
                        && previous.as_ref().is_some_and(|p| p != &init)
                        && group_start > start
                        && group_start < end
                    {
                        boundaries.insert(group_start);
                    }
                    previous = Some(init.clone());
                    parts.entry(track.name.clone()).or_default().push(Part {
                        muxer,
                        init,
                        frames,
                    });
                }
            }
        }
        let boundaries: Vec<_> = boundaries.into_iter().collect();
        for span in boundaries.windows(2) {
            let span_duration = span[1] - span[0];
            let mut changed = interrupted
                || discontinuities.contains(&span[0])
                || last_end.is_some_and(|last: Duration| {
                    span[0].abs_diff(last) > Duration::from_millis(1)
                });
            // A configuration break is marked on every rendition, including audio.
            for track in &tracks {
                if let Some(part) = parts.get(&track.name).and_then(|parts| {
                    parts.iter().find(|p| {
                        p.frames.iter().any(|f| {
                            let t = Duration::from(f.timestamp);
                            t >= span[0] && t < span[1]
                        })
                    })
                }) {
                    changed |= track.init.as_ref().is_some_and(|init| init != &part.init);
                }
            }
            for track in &mut tracks {
                let mut selected = Vec::new();
                let mut muxer = None;
                let mut init = None;
                if let Some(parts) = parts.get(&track.name) {
                    for part in parts {
                        let frames: Vec<_> = part
                            .frames
                            .iter()
                            .filter(|f| {
                                let t = Duration::from(f.timestamp);
                                t >= span[0] && t < span[1]
                            })
                            .cloned()
                            .collect();
                        if frames.is_empty() {
                            continue;
                        }
                        ensure!(
                            init.as_ref().is_none_or(|i| i == &part.init),
                            "Mixed decoder configurations in one recording segment"
                        );
                        init = Some(part.init.clone());
                        selected.extend(frames);
                        muxer.get_or_insert(&part.muxer);
                    }
                }
                if changed {
                    track.playlist.push_str("#EXT-X-DISCONTINUITY\n");
                }
                if let Some(init) = init {
                    let media = muxer
                        .context("Recording segment has no muxer")?
                        .fragment(u32::try_from(sequence)?, &selected)?;
                    if track.video {
                        use moq_mux::container::fmp4::{mp4_atom::Codec, Wire};
                        let wire = Wire::from_init(&init)?;
                        let visual = match wire.trak().mdia.minf.stbl.stsd.codecs.first() {
                            Some(Codec::Avc1(codec)) => &codec.visual,
                            _ => bail!("Recording H.264 init has no AVC sample entry"),
                        };
                        track.width = Some(track.width.unwrap_or(0).max(u32::from(visual.width)));
                        track.height =
                            Some(track.height.unwrap_or(0).max(u32::from(visual.height)));
                    }
                    if track.init.as_ref() != Some(&init) {
                        let name = format!("init.{sequence}.mp4");
                        fs::write(writer.directory.join(&track.relative).join(&name), &init)
                            .await?;
                        track
                            .playlist
                            .push_str(&format!("#EXT-X-MAP:URI=\"{name}\"\n"));
                        track.init = Some(init);
                    }
                    let write_started = Instant::now();
                    if let Err(error) = fs::write(
                        writer
                            .directory
                            .join(&track.relative)
                            .join(format!("seg/{sequence}.m4s")),
                        &media,
                    )
                    .await
                    {
                        crate::metrics::recorder::segment_write_failed();
                        return Err(error).context("Cannot persist HLS media segment");
                    }
                    crate::metrics::recorder::segment_written(media.len(), write_started.elapsed());
                } else {
                    track.playlist.push_str("#EXT-X-GAP\n");
                }
                track.target_duration = track
                    .target_duration
                    .max(span_duration.as_secs_f64().ceil() as u64);
                track.playlist.push_str(&format!(
                    "#EXTINF:{:.5},\nseg/{sequence}.m4s\n",
                    span_duration.as_secs_f64()
                ));
            }
            duration += span_duration;
            sequence = sequence
                .checked_add(1)
                .context("Recording sequence overflow")?;
            last_end = Some(span[1]);
            interrupted = false;
        }
        crate::metrics::recorder::segment_processed(started.elapsed());
    }
    finish(writer, tracks, first_sequence, sequence, duration).await
}

/// The public CMAF muxer normalizes Annex-B H.264 to four-byte NAL lengths.
/// AUD/SEI can precede the slice, but the first actual slice must be an IDR.
fn starts_with_idr(mut payload: &[u8]) -> anyhow::Result<bool> {
    while !payload.is_empty() {
        ensure!(payload.len() >= 4, "Truncated recording H.264 NAL length");
        let length = u32::from_be_bytes(payload[..4].try_into().unwrap()) as usize;
        payload = &payload[4..];
        ensure!(
            length > 0 && length <= payload.len(),
            "Invalid recording H.264 NAL length"
        );
        match payload[0] & 31 {
            1..=5 => return Ok(payload[0] & 31 == 5),
            _ => payload = &payload[length..],
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::starts_with_idr;

    #[test]
    fn actual_non_idr_video_still_cannot_start_a_recording_group() {
        assert!(starts_with_idr(&[0, 0, 0, 1, 0x65]).unwrap());
        assert!(!starts_with_idr(&[0, 0, 0, 1, 0x61]).unwrap());
        assert!(!starts_with_idr(&[0, 0, 0, 1, 0x09, 0, 0, 0, 1, 0x61]).unwrap());
        assert!(starts_with_idr(&[0, 0, 0, 1, 0x09, 0, 0, 0, 1, 0x65]).unwrap());
        assert!(starts_with_idr(&[0, 0, 0, 2, 0x65]).is_err());
    }
}

async fn finish(
    writer: &HlsWriter,
    tracks: Vec<Track>,
    first: u64,
    next: u64,
    duration: Duration,
) -> anyhow::Result<u64> {
    ensure!(next > first, "No complete HLS segment was recorded");
    let mut video = Vec::new();
    let mut audio = Vec::new();
    for track in tracks {
        ensure!(track.init.is_some(), "Recording track has no media");
        let playlist = format!("#EXTM3U\n#EXT-X-VERSION:6\n#EXT-X-TARGETDURATION:{}\n#EXT-X-MEDIA-SEQUENCE:{first}\n{}#EXT-X-PLAYLIST-TYPE:VOD\n#EXT-X-ENDLIST\n", track.target_duration, track.playlist);
        write_playlist(
            &writer.directory.join(&track.relative).join("media.m3u8"),
            &playlist,
        )
        .await?;
        let uri = format!("{}/media.m3u8", track.relative);
        if track.video {
            video.push(master::VideoVariant {
                uri,
                bandwidth: track.bandwidth,
                width: track.width,
                height: track.height,
                codec: track.codec,
            });
        } else {
            audio.push(master::AudioVariant {
                uri,
                name: track.name,
                bandwidth: track.bandwidth,
                codec: track.codec,
            });
        }
    }
    write_playlist(
        &writer.directory.join("master.m3u8"),
        &master::render(&video, &audio),
    )
    .await?;
    Ok(u64::try_from(duration.as_millis())?)
}
