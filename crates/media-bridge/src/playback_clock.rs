// Adapted from moq-dev/moq, rs/moq-webrtc/src/session.rs, IngestClock.
// See UPSTREAM.md and licenses/moq/ for provenance and license notices.

use std::{collections::HashMap, num::NonZeroU32, time::Instant};

use rtcp::sender_report::SenderReport;

use crate::{MediaTime, SenderClock};

/// How far a sender-clock correction may lead continuous playback before it is a step.
const STEP_US: u64 = 20_000;

/// Maps a fixed set of related RTP streams onto a shared playback timeline.
///
/// Initially uses the first packet arrival of each stream as its anchor, then
/// follows RTP deltas. Once all configured streams have media and valid sender
/// reports, their common sender clock becomes the reference. Senders must share
/// a clock. Use a fresh instance when the stream set or clock domains change.
#[derive(Debug)]
pub struct PlaybackClock {
    arrival_epoch: Option<Instant>,
    sender_epoch_us: Option<i128>,
    tracks: HashMap<u32, TrackClock>,
}

#[derive(Debug)]
struct TrackClock {
    clock_rate: NonZeroU32,
    sender: SenderClock,
    arrival_offset_us: Option<i128>,
    last_media: Option<MediaTime>,
    last_output_us: Option<u64>,
}

/// Timestamp and transition information; this does not create or close groups.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MappedTime {
    /// Nonnegative playback time in microseconds relative to the session origin.
    pub timestamp_us: u64,
    /// A forward correction exceeding 20 ms was applied at an allowed boundary.
    pub stepped: bool,
    /// A forward correction was deferred until a caller-provided group boundary.
    pub deferred: bool,
    /// Read-only inputs and decisions for application diagnostics, before time clamping.
    pub diagnostics: MappingDiagnostics,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MappingDiagnostics {
    pub initial_anchor: bool,
    pub arrival_offset_us: i128,
    pub fallback_us: u64,
    pub previous_us: Option<u64>,
    pub continued_us: Option<u64>,
    pub sender_epoch_us: Option<i128>,
    /// Signed sender-based target, BEFORE nonnegative and monotonic clamping.
    pub sender_target_us: Option<i128>,
    pub clamped: bool,
}

impl PlaybackClock {
    /// Configures every participating SSRC and its negotiated clock rate.
    ///
    /// An inactive configured track prevents switching to sender-clock time;
    /// arrival-based playback continues. One-track playback needs only rebasing
    /// and stays on the arrival-anchored RTP timeline, matching upstream.
    pub fn new(streams: impl IntoIterator<Item = (u32, NonZeroU32)>) -> Self {
        let tracks = streams
            .into_iter()
            .map(|(ssrc, clock_rate)| {
                (
                    ssrc,
                    TrackClock {
                        clock_rate,
                        sender: SenderClock::new(ssrc, clock_rate),
                        arrival_offset_us: None,
                        last_media: None,
                        last_output_us: None,
                    },
                )
            })
            .collect();
        Self {
            arrival_epoch: None,
            sender_epoch_us: None,
            tracks,
        }
    }

    /// Supplies a report and a nearby extended RTP time for the same stream.
    ///
    /// Invalid reports and unknown SSRCs leave the mapping unchanged.
    pub fn observe(&mut self, report: &SenderReport, reference: MediaTime) -> bool {
        let Some(track) = self.tracks.get_mut(&report.ssrc) else {
            return false;
        };
        if !track.sender.observe(report, reference) {
            return false;
        }
        self.establish_sender_epoch();
        true
    }

    /// Read-only sender-time projection, independent of the playback epoch or clamping.
    pub fn sender_time(&self, ssrc: u32, media: MediaTime) -> Option<crate::SenderTime> {
        self.tracks.get(&ssrc)?.sender.map(media)
    }

    /// Maps one frame using its earliest packet arrival and extended media time.
    ///
    /// The caller must mark boundaries at which a timeline step is allowed using
    /// `opens_group` (for example a video keyframe). This returns flags only;
    /// handling discontinuities and opening groups remains the caller's task.
    /// Unknown SSRCs, clock-rate mismatches and unrepresentable media microseconds
    /// return `None` before changing state.
    pub fn map(
        &mut self,
        ssrc: u32,
        arrival: Instant,
        media: MediaTime,
        opens_group: bool,
    ) -> Option<MappedTime> {
        let track = self.tracks.get(&ssrc)?;
        if track.clock_rate != media.clock_rate {
            return None;
        }
        let media_us = to_media_us(media)?;
        let epoch = *self.arrival_epoch.get_or_insert(arrival);
        let track = self.tracks.get_mut(&ssrc).expect("configured track");
        let initial_anchor = track.arrival_offset_us.is_none();
        let offset = *track.arrival_offset_us.get_or_insert_with(|| {
            let wall_us = if arrival >= epoch {
                arrival.duration_since(epoch).as_micros() as i128
            } else {
                -(epoch.duration_since(arrival).as_micros() as i128)
            };
            wall_us - media_us as i128
        });
        let fallback = to_u64(media_us as i128 + offset);
        let previous = track.last_output_us;
        let continued = previous.zip(track.last_media).map(|(output, last_media)| {
            let next = output as i128 + media_us as i128
                - to_media_us(last_media).expect("previous media was representable") as i128;
            to_u64(next.max(output as i128 + 1))
        });
        track.last_media = Some(media);
        track.last_output_us = Some(fallback);

        self.establish_sender_epoch();
        let sender_target_us = self
            .sender_epoch_us
            .zip(self.tracks.get(&ssrc)?.sender.map(media))
            .map(|(epoch, sender)| sender.micros - epoch);
        let mapped = sender_target_us.map(to_u64);
        // Clamp both sender-based and fallback output against already published time.
        let output = mapped
            .unwrap_or(fallback)
            .max(previous.map_or(0, |last| last.saturating_add(1)));
        let step = continued.is_some_and(|continued| output > continued.saturating_add(STEP_US));
        let (timestamp_us, stepped, deferred) = match continued {
            Some(continued) if step && !opens_group => (continued, false, true),
            _ => (output, step, false),
        };
        self.tracks
            .get_mut(&ssrc)
            .expect("configured track")
            .last_output_us = Some(timestamp_us);
        Some(MappedTime {
            timestamp_us,
            stepped,
            deferred,
            diagnostics: MappingDiagnostics {
                initial_anchor, arrival_offset_us: offset, fallback_us: fallback,
                previous_us: previous, continued_us: continued,
                sender_epoch_us: self.sender_epoch_us, sender_target_us,
                clamped: output != mapped.unwrap_or(fallback)
                    || sender_target_us.is_some_and(|target| target < 0 || target > u64::MAX as i128),
            },
        })
    }

    fn establish_sender_epoch(&mut self) {
        if self.sender_epoch_us.is_some() || self.tracks.len() < 2 {
            return;
        }
        let mut epoch = i128::MAX;
        for track in self.tracks.values() {
            let (Some(media), Some(output)) = (track.last_media, track.last_output_us) else {
                return;
            };
            let Some(sender) = track.sender.map(media) else {
                return;
            };
            epoch = epoch.min(sender.micros - output as i128);
        }
        self.sender_epoch_us = Some(epoch);
    }
}

fn to_media_us(media: MediaTime) -> Option<u64> {
    u64::try_from(media.ticks as u128 * 1_000_000 / media.clock_rate.get() as u128).ok()
}

fn to_u64(value: i128) -> u64 {
    value.clamp(0, u64::MAX as i128) as u64
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn rate() -> NonZeroU32 {
        NonZeroU32::new(1_000_000).unwrap()
    }
    fn media(ticks: u64) -> MediaTime {
        MediaTime {
            ticks,
            clock_rate: rate(),
        }
    }
    fn clock() -> PlaybackClock {
        PlaybackClock::new([(1, rate()), (2, rate())])
    }
    fn report(ssrc: u32, seconds: u32, ticks: u32) -> SenderReport {
        SenderReport {
            ssrc,
            ntp_time: (seconds as u64) << 32,
            rtp_time: ticks,
            ..Default::default()
        }
    }
    fn mapped(clock: &mut PlaybackClock, ssrc: u32, arrival: Instant, ticks: u64) -> u64 {
        clock
            .map(ssrc, arrival, media(ticks), true)
            .unwrap()
            .timestamp_us
    }

    #[test]
    fn startup_rebases_random_rtp_origins_and_follows_media_not_jitter() {
        let mut clock = clock();
        let base = Instant::now();
        assert_eq!(mapped(&mut clock, 1, base, 1_000_000), 0);
        assert_eq!(
            mapped(&mut clock, 2, base + Duration::from_millis(5), 8_000_000),
            5_000
        );
        assert_eq!(
            mapped(&mut clock, 2, base + Duration::from_millis(80), 8_033_000),
            38_000
        );
        assert!(clock.sender_epoch_us.is_none());
    }

    #[test]
    fn earlier_network_arrival_is_preserved_despite_later_dequeue() {
        let mut clock = clock();
        let base = Instant::now();
        assert_eq!(mapped(&mut clock, 1, base, 1_000_000), 0);
        assert_eq!(
            mapped(&mut clock, 2, base - Duration::from_millis(5), 8_000_000),
            0
        );
        assert_eq!(mapped(&mut clock, 2, base, 8_033_000), 28_000);
    }

    #[test]
    fn all_configured_tracks_need_media_and_reports_before_transition() {
        let mut clock = clock();
        let base = Instant::now();
        assert!(clock.observe(&report(1, 100, 1_000_000), media(1_000_000)));
        assert!(clock.observe(&report(2, 100, 8_000_000), media(8_000_000)));
        mapped(&mut clock, 1, base, 1_000_000);
        assert!(clock.sender_epoch_us.is_none());
        mapped(&mut clock, 2, base + Duration::from_millis(50), 8_000_000);
        assert!(clock.sender_epoch_us.is_some());
    }

    fn anchored_clock(base: Instant) -> PlaybackClock {
        let mut clock = clock();
        mapped(&mut clock, 1, base, 1_000_000);
        mapped(&mut clock, 2, base + Duration::from_millis(50), 8_000_000);
        assert!(clock.observe(&report(1, 101, 2_000_000), media(2_000_000)));
        assert!(clock.sender_epoch_us.is_none());
        assert!(clock.observe(&report(2, 101, 9_000_000), media(9_000_000)));
        clock
    }

    #[test]
    fn common_sender_time_corrects_arrival_skew_without_rewinding() {
        let base = Instant::now();
        let mut clock = anchored_clock(base);
        let audio = clock.map(1, base, media(2_000_000), true).unwrap();
        let video = clock.map(2, base, media(9_000_000), true).unwrap();
        assert_eq!(audio.timestamp_us, 1_050_000);
        assert_eq!(audio.timestamp_us, video.timestamp_us);
        assert!(audio.stepped);
        assert!(!video.stepped);
    }

    #[test]
    fn sender_reports_and_next_keyframe_correct_1200ms_arrival_skew() {
        // Check both delay directions and both orders of receiving the reports.
        // Audio and video have independent RTP origins and real codec clock rates.
        for delayed_video in [true, false] {
            for report_order in [[1, 2], [2, 1]] {
                let base = Instant::now();
                let audio_rate = NonZeroU32::new(48_000).unwrap();
                let video_rate = NonZeroU32::new(90_000).unwrap();
                let mut clock = PlaybackClock::new([(1, audio_rate), (2, video_rate)]);
                let media_at = |ssrc, capture_ms: u64| {
                    let (origin, clock_rate) = if ssrc == 1 {
                        (3_000_000, audio_rate)
                    } else {
                        (700_000_000, video_rate)
                    };
                    MediaTime {
                        ticks: origin + capture_ms * u64::from(clock_rate.get()) / 1000,
                        clock_rate,
                    }
                };
                let mut audio = Vec::new();
                let mut video = Vec::new();
                let mut video_deferred = false;
                let mut video_stepped = false;
                let mut audio_stepped = false;

                // Feed in actual arrival order, with a persistent 1200 ms delay
                // on one track. Advance a virtual clock only: no sleeping or I/O.
                for arrival_ms in (0..=6000u64).step_by(20) {
                    for ssrc in [1, 2] {
                        let delayed = (ssrc == 2) == delayed_video;
                        let Some(capture_ms) = arrival_ms.checked_sub(if delayed { 1200 } else { 0 }) else {
                            continue;
                        };
                        // The first post-report video keyframe is at capture 3.6 s.
                        let opens_group = ssrc == 1 || capture_ms == 0 || capture_ms == 3600;
                        let mapped = clock.map(
                            ssrc, base + Duration::from_millis(arrival_ms),
                            media_at(ssrc, capture_ms), opens_group,
                        ).unwrap();
                        if ssrc == 1 {
                            audio_stepped |= mapped.stepped;
                            audio.push(mapped.timestamp_us);
                        } else {
                            video_deferred |= mapped.deferred;
                            video_stepped |= mapped.stepped;
                            if capture_ms >= 3600 { assert!(!mapped.deferred); }
                            video.push(mapped.timestamp_us);
                        }
                    }

                    if arrival_ms == 2400 {
                        // Both reports say capture 1 s corresponds to sender NTP
                        // 101 s. Their different RTP numbers represent the same time.
                        for (index, ssrc) in report_order.into_iter().enumerate() {
                            let delayed = (ssrc == 2) == delayed_video;
                            let reference = media_at(ssrc, arrival_ms - if delayed { 1200 } else { 0 });
                            let sender_report = report(ssrc, 101, media_at(ssrc, 1000).ticks as u32);
                            assert!(clock.observe(&sender_report, reference));
                            assert_eq!(clock.sender_epoch_us.is_some(), index == 1);
                        }
                    }
                }

                // These entries represent the SAME capture instant, not frames
                // that merely happen to be delivered at the same local instant.
                assert_eq!(audio[0].abs_diff(video[0]), 1_200_000);
                let keyframe_index = 3600 / 20;
                let last_common_index = audio.len().min(video.len()) - 1;
                for index in keyframe_index..=last_common_index {
                    assert_eq!(audio[index], video[index],
                        "capture_ms={}, delayed_video={delayed_video}, report_order={report_order:?}", index * 20);
                    assert_eq!(audio[index], index as u64 * 20_000 + 1_200_000);
                }
                // Synchronization must neither rewind a track nor stall its clock.
                assert!(audio.windows(2).all(|pair| pair[1] > pair[0]));
                assert!(video.windows(2).all(|pair| pair[1] > pair[0]));
                for output in [&audio, &video] {
                    assert!(output[keyframe_index..].windows(2)
                        .all(|pair| pair[1] - pair[0] == 20_000));
                }
                assert_eq!(video_deferred, !delayed_video);
                assert_eq!(video_stepped, !delayed_video);
                assert_eq!(audio_stepped, delayed_video);
            }
        }
    }

    #[test]
    fn large_correction_waits_for_caller_provided_group_boundary() {
        let base = Instant::now();
        let mut clock = anchored_clock(base);
        let first = clock.map(1, base, media(2_000_000), false).unwrap();
        assert_eq!(first.timestamp_us, 1_000_000);
        assert!(first.deferred && !first.stepped);
        let next = clock.map(1, base, media(2_020_000), false).unwrap();
        assert_eq!(next.timestamp_us, 1_020_000);
        assert!(next.deferred);
        let boundary = clock.map(1, base, media(2_040_000), true).unwrap();
        assert_eq!(boundary.timestamp_us, 1_090_000);
        assert!(boundary.stepped && !boundary.deferred);
    }

    #[test]
    fn newer_report_cannot_rewind_published_time() {
        let base = Instant::now();
        let mut clock = anchored_clock(base);
        let first = mapped(&mut clock, 1, base, 2_000_000);
        // Newer NTP but a farther-ahead RTP anchor moves this media's mapping back.
        assert!(clock.observe(&report(1, 102, 4_000_000), media(4_000_000)));
        let next = clock.map(1, base, media(2_020_000), true).unwrap();
        assert_eq!(next.timestamp_us, first + 1);
        assert!(next.diagnostics.clamped);
        assert_eq!(next.diagnostics.sender_target_us, Some(70_000));
        assert_eq!(next.diagnostics.continued_us, Some(1_070_000));
    }

    #[test]
    fn fallback_does_not_rewind_on_duplicate_or_reordered_media() {
        let base = Instant::now();
        let mut clock = clock();
        assert_eq!(mapped(&mut clock, 1, base, 1_000_000), 0);
        assert_eq!(mapped(&mut clock, 1, base, 1_020_000), 20_000);
        assert_eq!(mapped(&mut clock, 1, base, 1_010_000), 20_001);
        assert_eq!(mapped(&mut clock, 1, base, 1_010_000), 20_002);
    }

    #[test]
    fn inactive_track_keeps_fallback_and_single_track_needs_no_transition() {
        let base = Instant::now();
        let mut clock = clock();
        assert!(clock.observe(&report(1, 100, 1_000_000), media(1_000_000)));
        assert_eq!(mapped(&mut clock, 1, base, 1_000_000), 0);
        assert_eq!(mapped(&mut clock, 1, base, 2_000_000), 1_000_000);
        assert!(clock.sender_epoch_us.is_none());
        let mut single = PlaybackClock::new([(1, rate())]);
        single.observe(&report(1, 100, 1_000_000), media(1_000_000));
        assert_eq!(mapped(&mut single, 1, base, 1_000_000), 0);
        assert!(single.sender_epoch_us.is_none());
    }

    #[test]
    fn invalid_input_does_not_initialize_timeline() {
        let base = Instant::now();
        let mut clock = clock();
        assert!(clock.map(99, base, media(0), true).is_none());
        let bad_rate = MediaTime {
            ticks: 0,
            clock_rate: NonZeroU32::new(1).unwrap(),
        };
        assert!(clock.map(1, base, bad_rate, true).is_none());
        assert!(!clock.observe(&report(99, 100, 0), media(0)));
        assert!(clock.arrival_epoch.is_none());
        let mut slow = PlaybackClock::new([(1, bad_rate.clock_rate)]);
        assert!(slow
            .map(
                1,
                base,
                MediaTime {
                    ticks: u64::MAX,
                    ..bad_rate
                },
                true
            )
            .is_none());
        assert!(slow.arrival_epoch.is_none());
    }
}
