//! Persist finalized MoQ HLS segments, including rendition reconfiguration.
use anyhow::{bail, ensure, Context};
use moq_hls::export::{master, renditions::Event, Broadcaster, Kind, Rendition};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{fs, task::JoinSet};
use tokio_util::sync::CancellationToken;

pub(super) struct HlsWriter {
    // Dropping readiness probes, failed starts, or recordings also stops the driver.
    _driver: tokio_util::task::AbortOnDropHandle<()>,
    broadcaster: Arc<Broadcaster>,
    directory: PathBuf,
    after: u64,
}

struct SavedRendition {
    rendition: Arc<Rendition>,
    relative: String,
    index: usize,
    duration: Duration,
    playlist: String,
    target_duration: u64,
    first: Option<u64>,
    breaks: BTreeSet<u64>,
    media_segments: usize,
}

impl HlsWriter {
    pub async fn open(source: moq_mux::Source, directory: PathBuf) -> anyhow::Result<Self> {
        let started = Instant::now();
        let prepared = Self::prepare(source).await;
        crate::metrics::recorder::preparation_finished(started.elapsed(), prepared.is_err());
        let (broadcaster, after, driver) = prepared?;
        fs::create_dir(&directory)
            .await
            .context("Cannot create recording directory")?;
        Ok(Self {
            broadcaster,
            after,
            _driver: driver,
            directory,
        })
    }

    pub(super) async fn prepare(
        source: moq_mux::Source,
    ) -> anyhow::Result<(
        Arc<Broadcaster>,
        u64,
        tokio_util::task::AbortOnDropHandle<()>,
    )> {
        let (broadcaster, driver) = Broadcaster::new(source, Default::default());
        let driver = tokio_util::task::AbortOnDropHandle::new(tokio::spawn(driver.run()));
        tokio::time::timeout(Duration::from_secs(10), broadcaster.ready())
            .await
            .context("Timed out waiting for HLS media")?;
        ensure!(!broadcaster.is_closed(), "Recording source is closed");
        let mut renditions = broadcaster.renditions();
        let after = tokio::time::timeout(Duration::from_secs(15), async {
            while let Some(event) = renditions.next().await? {
                let Event::Added(rendition) = event else {
                    continue;
                };
                if !matches!(rendition.kind, Kind::Video) {
                    continue;
                }
                let mut segments = rendition.segments();
                while let Some(segment) = segments.next().await? {
                    if let Some(playlist) = rendition.playlist(None).await? {
                        if let Some(after) = last_segment(&playlist) {
                            return Ok(after);
                        }
                    }
                    if segment.media.is_some() {
                        return Ok(segment.segment);
                    }
                }
            }
            bail!("Recording source ended before HLS initialization became available")
        })
        .await
        .context("Timed out waiting for HLS recording readiness")??;
        Ok((Arc::new(broadcaster), after, driver))
    }

    pub async fn run(self, stop: CancellationToken) -> anyhow::Result<u64> {
        let _active = crate::metrics::recorder::ActiveRecording::start();
        let result = self.record(stop.clone()).await;
        if result.is_err() {
            crate::metrics::recorder::recording_failed();
        }
        stop.cancel();
        result
    }

    async fn record(&self, stop: CancellationToken) -> anyhow::Result<u64> {
        let mut events = self.broadcaster.renditions();
        let mut workers = JoinSet::new();
        let mut saved = Vec::new();
        let mut index = 0;
        loop {
            tokio::select! { biased;
                _ = stop.cancelled() => break,
                event = events.next() => match event? {
                    Some(Event::Added(rendition)) => {
                        let relative = format!("track-{index}");
                        let directory = self.directory.join(&relative);
                        let stop = stop.clone();
                        let after = self.after;
                        let revision = index;
                        workers.spawn(async move { record_rendition(rendition, directory, relative, revision, after, stop).await });
                        index += 1;
                    }
                    // The retired rendition's cursor drains its tail. A replacement gets
                    // its own init/media files and is joined below under the same name.
                    Some(Event::Removed { .. }) => {},
                    None => break,
                    _ => {},
                },
                result = workers.join_next(), if !workers.is_empty() => {
                    saved.push(result.context("Missing HLS worker")???);
                }
            }
        }
        while let Some(result) = workers.join_next().await {
            saved.push(result??);
        }
        saved.retain(|part| part.first.is_some());
        ensure!(!saved.is_empty(), "No complete HLS segment was recorded");
        ensure!(
            saved
                .iter()
                .any(|part| matches!(part.rendition.kind, Kind::Video) && part.media_segments > 0),
            "No complete video segment was recorded"
        );
        saved.sort_by_key(|part| part.index);
        let mut tracks = BTreeMap::<(bool, String), Vec<SavedRendition>>::new();
        for part in saved {
            tracks
                .entry((
                    matches!(part.rendition.kind, Kind::Video),
                    part.rendition.name.clone(),
                ))
                .or_default()
                .push(part);
        }
        let mut breaks = BTreeSet::new();
        for parts in tracks.values() {
            for (revision, part) in parts.iter().enumerate() {
                breaks.extend(part.breaks.iter().copied());
                if revision > 0 {
                    breaks.extend(part.first);
                }
            }
        }
        let mut video = Vec::new();
        let mut audio = Vec::new();
        let mut duration = Duration::ZERO;
        for ((is_video, name), parts) in tracks {
            let first = &parts[0];
            let relative = &first.relative;
            let mut playlist = format!(
                "#EXTM3U\n#EXT-X-VERSION:6\n#EXT-X-TARGETDURATION:{}\n#EXT-X-MEDIA-SEQUENCE:{}\n",
                parts.iter().map(|p| p.target_duration).max().unwrap(),
                first.first.unwrap()
            );
            let mut track_duration = Duration::ZERO;
            let mut width = None;
            let mut height = None;
            for part in &parts {
                // Every revision owns its files; references stay valid after the live
                // library window has evicted those segments or the rendition is replaced.
                let prefix = format!("../{}/", part.relative);
                let lines: Vec<_> = part.playlist.lines().collect();
                for (i, line) in lines.iter().copied().enumerate() {
                    if line == "#EXT-X-DISCONTINUITY" {
                        continue;
                    }
                    if line.starts_with("#EXTINF:")
                        && lines
                            .get(i + 1)
                            .and_then(|line| segment_number(line))
                            .is_some_and(|number| {
                                breaks.contains(&number) && number > first.first.unwrap()
                            })
                    {
                        playlist.push_str("#EXT-X-DISCONTINUITY\n");
                    }
                    if let Some(uri) = line
                        .strip_prefix("#EXT-X-MAP:URI=\"")
                        .and_then(|v| v.strip_suffix('"'))
                    {
                        playlist.push_str(&format!("#EXT-X-MAP:URI=\"{prefix}{uri}\"\n"));
                    } else if line.ends_with(".m4s") {
                        playlist.push_str(&format!("{prefix}{line}\n"));
                    } else {
                        playlist.push_str(line);
                        playlist.push('\n');
                    }
                }
                track_duration += part.duration;
                width = width.max(part.rendition.width);
                height = height.max(part.rendition.height);
            }
            playlist.push_str("#EXT-X-PLAYLIST-TYPE:VOD\n#EXT-X-ENDLIST\n");
            write_playlist(&self.directory.join(relative).join("media.m3u8"), &playlist).await?;
            duration = duration.max(track_duration);
            let uri = format!("{relative}/media.m3u8");
            if is_video {
                video.push(master::VideoVariant {
                    uri,
                    bandwidth: first.rendition.bandwidth(),
                    width,
                    height,
                    codec: first.rendition.codec.clone(),
                });
            } else {
                audio.push(master::AudioVariant {
                    uri,
                    name,
                    bandwidth: first.rendition.bandwidth(),
                    codec: first.rendition.codec.clone(),
                });
            }
        }
        write_playlist(
            &self.directory.join("master.m3u8"),
            &master::render(&video, &audio),
        )
        .await?;
        Ok(u64::try_from(duration.as_millis())?)
    }
}

async fn record_rendition(
    rendition: Arc<Rendition>,
    directory: PathBuf,
    relative: String,
    index: usize,
    after: u64,
    stop: CancellationToken,
) -> anyhow::Result<SavedRendition> {
    let mut cursor = rendition.segments();
    let mut result = SavedRendition {
        rendition: rendition.clone(),
        relative,
        index,
        duration: Duration::ZERO,
        playlist: String::new(),
        target_duration: 1,
        first: None,
        breaks: BTreeSet::new(),
        media_segments: 0,
    };
    let mut previous_discontinuity = None;
    let mut init = None;
    fs::create_dir(&directory).await?;
    fs::create_dir(directory.join("seg")).await?;
    loop {
        let segment = tokio::select! { biased;
            _ = stop.cancelled() => break,
            segment = cursor.next() => segment?,
        };
        let Some(segment) = segment else { break };
        if segment.segment <= after {
            continue;
        }
        let started = Instant::now();
        let media = segment.media;
        let current_init = cursor
            .init()
            .await?
            .context("Missing HLS initialization segment")?;
        if previous_discontinuity.is_some_and(|previous| previous != segment.discontinuity) {
            result.breaks.insert(segment.segment);
        }
        previous_discontinuity = Some(segment.discontinuity);
        if init.as_ref() != Some(&current_init) {
            let name = format!("init.{}.mp4", segment.segment);
            fs::write(directory.join(&name), &current_init).await?;
            result
                .playlist
                .push_str(&format!("#EXT-X-MAP:URI=\"{name}\"\n"));
            init = Some(current_init);
        }
        if let Some(media) = media {
            result.media_segments += 1;
            let write_started = Instant::now();
            if let Err(error) = fs::write(
                directory.join(format!("seg/{}.m4s", segment.segment)),
                &media,
            )
            .await
            {
                crate::metrics::recorder::segment_write_failed();
                return Err(error).context("Cannot persist HLS media segment");
            }
            crate::metrics::recorder::segment_written(media.len(), write_started.elapsed());
        } else {
            result.playlist.push_str("#EXT-X-GAP\n");
            if let Some(next) = segment.segment.checked_add(1) {
                result.breaks.insert(next);
            }
        }
        crate::metrics::recorder::segment_processed(started.elapsed());
        result.first.get_or_insert(segment.segment);
        result.duration += segment.duration;
        result.target_duration = result
            .target_duration
            .max(segment.duration.as_secs_f64().ceil() as u64);
        result.playlist.push_str(&format!(
            "#EXTINF:{:.5},\nseg/{}.m4s\n",
            segment.duration.as_secs_f64(),
            segment.segment
        ));
    }
    Ok(result)
}

fn segment_number(uri: &str) -> Option<u64> {
    uri.strip_prefix("seg/")?
        .strip_suffix(".m4s")?
        .rsplit('.')
        .next()?
        .parse()
        .ok()
}

fn last_segment(playlist: &str) -> Option<u64> {
    playlist.lines().filter_map(segment_number).max()
}

async fn write_playlist(path: &Path, contents: &str) -> anyhow::Result<()> {
    let temporary = path.with_extension("m3u8.tmp");
    fs::write(&temporary, contents).await?;
    fs::rename(temporary, path).await?;
    Ok(())
}

#[cfg(test)]
#[path = "hls_writer_resolution_test.rs"]
mod resolution_tests;

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn waits_for_initial_video_media_without_creating_a_recording_directory() {
        let origin = moq_tokio::origin::spawn();
        let route = origin.route("live/preparing", Default::default()).unwrap();
        let mut broadcast = route.broadcast().clone();
        let catalog =
            moq_mux::catalog::Producer::<()>::new(&mut broadcast, Default::default()).unwrap();
        let mut track = moq_mux::import::Track::video(
            broadcast.reserve_track("video").unwrap(),
            catalog.reserve(),
            moq_mux::import::VideoInit::new(moq_mux::import::VideoFormat::Vp8, bytes::Bytes::new()),
        )
        .unwrap();
        let source = moq_mux::Source::new(
            origin.consume(),
            origin
                .consume()
                .request("live/preparing", None)
                .await
                .unwrap(),
        );
        let mut preparing = tokio::spawn(HlsWriter::prepare(source));
        assert!(
            tokio::time::timeout(Duration::from_millis(100), &mut preparing)
                .await
                .is_err()
        );
        for second in 0..6 {
            track
                .decode(
                    bytes::Bytes::from_static(&[
                        0x10, 0, 0, 0x9d, 0x01, 0x2a, 0x40, 0x01, 0xf0, 0x00,
                    ]),
                    Some(moq_net::Timestamp::from_micros(second * 1_000_000).unwrap()),
                )
                .unwrap();
            tokio::task::yield_now().await;
        }
        let (broadcaster, _, _driver) = tokio::time::timeout(Duration::from_secs(5), preparing)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(!broadcaster.is_closed());
        assert!(!broadcast.consume().is_closed());
    }

    #[tokio::test]
    async fn writes_library_segments_and_stops_without_closing_the_live_broadcast() {
        let root = std::env::temp_dir().join(format!("shig-hls-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).await.unwrap();
        let origin = moq_tokio::origin::spawn();
        let route = origin.route("live/test", Default::default()).unwrap();
        let mut broadcast = route.broadcast().clone();
        let mut catalog =
            moq_mux::catalog::Producer::<()>::new(&mut broadcast, Default::default()).unwrap();
        let mut track = moq_mux::import::Track::video(
            broadcast.reserve_track("video").unwrap(),
            catalog.reserve(),
            moq_mux::import::VideoInit::new(moq_mux::import::VideoFormat::Vp8, bytes::Bytes::new()),
        )
        .unwrap();
        let push = |track: &mut moq_mux::import::Track, seconds: u64| {
            track
                .decode(
                    bytes::Bytes::from_static(&[
                        0x10, 0, 0, 0x9d, 0x01, 0x2a, 0x40, 0x01, 0xf0, 0x00,
                    ]),
                    Some(moq_net::Timestamp::from_micros(seconds * 1_000_000).unwrap()),
                )
                .unwrap();
        };
        for second in 0..6 {
            push(&mut track, second);
        }
        let writer = HlsWriter::open(
            moq_mux::Source::new(
                origin.consume(),
                origin.consume().request("live/test", None).await.unwrap(),
            ),
            root.join("first"),
        )
        .await
        .unwrap();
        let stop = CancellationToken::new();
        let task = tokio::spawn(writer.run(stop.clone()));
        for second in 6..14 {
            push(&mut track, second);
            tokio::task::yield_now().await;
        }
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(mut entries) = fs::read_dir(root.join("first/track-0/seg")).await {
                    if entries.next_entry().await.unwrap().is_some() {
                        break;
                    }
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        stop.cancel();
        let duration = tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(duration > 0);
        assert!(
            !broadcast.consume().is_closed(),
            "stopping a recording must not stop live viewing"
        );
        let master = fs::read_to_string(root.join("first/master.m3u8"))
            .await
            .unwrap();
        assert!(master.contains("track-0/media.m3u8"));
        let playlist = fs::read_to_string(root.join("first/track-0/media.m3u8"))
            .await
            .unwrap();
        assert!(playlist.ends_with("#EXT-X-ENDLIST\n"));
        for uri in playlist
            .lines()
            .filter(|line| !line.starts_with('#') && !line.is_empty())
        {
            let media = fs::read(root.join("first/track-0").join(uri))
                .await
                .unwrap();
            assert_eq!(&media[4..8], b"moof");
        }
        // Another recording uses the same live source and completes on source shutdown.
        let second = HlsWriter::open(
            moq_mux::Source::new(
                origin.consume(),
                origin.consume().request("live/test", None).await.unwrap(),
            ),
            root.join("second"),
        )
        .await
        .unwrap();
        let second = tokio::spawn(second.run(CancellationToken::new()));
        for second in 14..22 {
            push(&mut track, second);
            tokio::task::yield_now().await;
        }
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(mut entries) = fs::read_dir(root.join("second/track-0/seg")).await {
                    if entries.next_entry().await.unwrap().is_some() {
                        break;
                    }
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let _finished = track.finish().unwrap();
        catalog.finish().unwrap();
        broadcast.close();
        assert!(
            tokio::time::timeout(Duration::from_secs(5), second)
                .await
                .unwrap()
                .unwrap()
                .unwrap()
                > 0
        );
        assert!(fs::read_to_string(root.join("second/track-0/media.m3u8"))
            .await
            .unwrap()
            .ends_with("#EXT-X-ENDLIST\n"));
        fs::remove_dir_all(root).await.unwrap();
    }
}
