//! Read-only clock diagnostics. All timestamps/deltas are in microseconds.
use media_bridge::{MappedTime, MediaTime};
use rtcp::sender_report::SenderReport;
use std::time::{Duration, Instant};

const REPORT_INTERVAL: Duration = Duration::from_secs(1);

pub(super) struct ClockDiagnostics {
    pub stream: String,
    ssrc: [u32; 2],
    tracks: [TrackDiagnostics; 2],
    last_summary: Option<Instant>,
}

#[derive(Default)]
struct TrackDiagnostics {
    last_report: Option<(u64, u32)>,
    has_sender_report: bool,
    sample: Option<Sample>,
    last_event: Option<(Phase, Instant)>,
}

#[derive(Clone, Copy)]
struct Sample {
    rtp: MediaTime,
    mapped: MappedTime,
    at: Instant,
    arrival: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase { Normal, Deferred, Clamped, Stepped }

impl ClockDiagnostics {
    pub fn new(audio_ssrc: u32, video_ssrc: u32) -> Self {
        Self { stream: "unpublished".into(), ssrc: [audio_ssrc, video_ssrc],
            tracks: Default::default(), last_summary: None }
    }

    pub fn wants_report(&self, video: bool, report: &SenderReport) -> bool {
        log::log_enabled!(log::Level::Debug)
            && (self.tracks[usize::from(video)].last_report != Some((report.ntp_time, report.rtp_time))
                || !self.tracks[usize::from(video)].has_sender_report)
    }

    pub fn sender_report(&mut self, video: bool, report: &SenderReport, reference: MediaTime,
        accepted: bool, before_us: Option<i128>, after_us: Option<i128>) {
        if !log::log_enabled!(log::Level::Debug) { return; }
        let track = &mut self.tracks[usize::from(video)];
        let identity = (report.ntp_time, report.rtp_time);
        let first_accepted = accepted && !track.has_sender_report;
        track.has_sender_report |= accepted;
        // The receive path attaches the same report to many packets.
        if track.last_report == Some(identity) && !first_accepted { return; }
        track.last_report = Some(identity);
        let delta = before_us.zip(after_us).map(|(before, after)| after - before);
        log::debug!(
            "MediaBridge clock sender report: stream={}, video={}, ssrc={}, accepted={}, report_ntp_raw={}, report_rtp={}, reference_rtp={}, clock_rate={}, sender_before_us={:?}, sender_after_us={:?}, correlation_change_us={:?}",
            self.stream, video, report.ssrc, accepted, report.ntp_time, report.rtp_time,
            reference.ticks, reference.clock_rate, before_us, after_us, delta,
        );
    }

    pub fn frame(&mut self, video: bool, rtp: MediaTime, arrival: Instant,
        mapped: MappedTime, now: Instant) {
        if !log::log_enabled!(log::Level::Debug) { return; }
        let index = usize::from(video);
        let track = &mut self.tracks[index];
        let details = mapped.diagnostics;
        if details.initial_anchor {
            log::debug!(
                "MediaBridge clock arrival anchor: stream={}, video={}, ssrc={}, rtp={}, clock_rate={}, arrival_offset_us={}, fallback_us={}, output_us={}",
                self.stream, video, self.ssrc[index], rtp.ticks, rtp.clock_rate,
                details.arrival_offset_us, details.fallback_us, mapped.timestamp_us,
            );
        }
        if details.sender_target_us.is_some()
            && track.sample.is_none_or(|sample| sample.mapped.diagnostics.sender_target_us.is_none()) {
            log::debug!(
                "MediaBridge clock sender timeline active: stream={}, video={}, ssrc={}, sender_epoch_us={:?}, sender_target_us={:?}, fallback_us={}, output_us={}",
                self.stream, video, self.ssrc[index], details.sender_epoch_us,
                details.sender_target_us, details.fallback_us, mapped.timestamp_us,
            );
        }
        let phase = if mapped.deferred { Phase::Deferred }
            else if details.clamped { Phase::Clamped }
            else if mapped.stepped { Phase::Stepped }
            else { Phase::Normal };
        let changed = track.last_event.is_some_and(|(previous, _)| previous != phase);
        let due = track.last_event.is_none_or(|(_, at)| now.saturating_duration_since(at) >= REPORT_INTERVAL);
        if changed || (phase != Phase::Normal && due) {
            let correction = details.sender_target_us.zip(details.continued_us)
                .map(|(target, continued)| target - i128::from(continued));
            log::debug!(
                "MediaBridge clock correction: stream={}, video={}, ssrc={}, phase={:?}, rtp={}, previous_us={:?}, continued_us={:?}, sender_target_us={:?}, correction_us={:?}, output_us={}, deferred={}, stepped={}, clamped={}",
                self.stream, video, self.ssrc[index], phase, rtp.ticks,
                details.previous_us, details.continued_us, details.sender_target_us,
                correction, mapped.timestamp_us, mapped.deferred, mapped.stepped, details.clamped,
            );
            track.last_event = Some((phase, now));
        }
        track.sample = Some(Sample { rtp, mapped, at: now, arrival });
    }

    pub fn summary(&mut self, now: Instant) {
        if !log::log_enabled!(log::Level::Debug)
            || self.last_summary.is_some_and(|at| now.saturating_duration_since(at) < REPORT_INTERVAL) {
            return;
        }
        let (Some(audio), Some(video)) = (self.tracks[0].sample, self.tracks[1].sample) else { return; };
        // Compare mapping errors against each frame's own sender target, NOT raw
        // timestamps of the latest audio/video frames (which need not be contemporaneous).
        let (audio_error, video_error, skew) = mapping_errors(audio.mapped, video.mapped);
        log::debug!(
            "MediaBridge clock A/V summary: stream={}, audio_ssrc={}, video_ssrc={}, audio_has_sender_report={}, video_has_sender_report={}, audio_rtp={}, video_rtp={}, audio_output_us={}, video_output_us={}, audio_sender_target_us={:?}, video_sender_target_us={:?}, audio_mapping_error_us={:?}, video_mapping_error_us={:?}, av_mapping_skew_us={:?}, audio_sample_age_ms={}, video_sample_age_ms={}, audio_assembly_wait_ms={}, video_assembly_wait_ms={}",
            self.stream, self.ssrc[0], self.ssrc[1], self.tracks[0].has_sender_report,
            self.tracks[1].has_sender_report, audio.rtp.ticks, video.rtp.ticks,
            audio.mapped.timestamp_us, video.mapped.timestamp_us,
            audio.mapped.diagnostics.sender_target_us, video.mapped.diagnostics.sender_target_us,
            audio_error, video_error, skew,
            now.saturating_duration_since(audio.at).as_millis(), now.saturating_duration_since(video.at).as_millis(),
            audio.at.saturating_duration_since(audio.arrival).as_millis(), video.at.saturating_duration_since(video.arrival).as_millis(),
        );
        self.last_summary = Some(now);
    }
}

fn mapping_errors(audio: MappedTime, video: MappedTime) -> (Option<i128>, Option<i128>, Option<i128>) {
    let error = |sample: MappedTime| sample.diagnostics.sender_target_us
        .map(|target| i128::from(sample.timestamp_us) - target);
    let audio = error(audio);
    let video = error(video);
    (audio, video, audio.zip(video).map(|(audio, video)| audio - video))
}

#[cfg(test)]
mod tests {
    use super::*;
    use media_bridge::PlaybackClock;
    use std::num::NonZeroU32;

    fn media(ticks: u64) -> MediaTime {
        MediaTime { ticks, clock_rate: NonZeroU32::new(1_000_000).unwrap() }
    }
    fn clock() -> PlaybackClock {
        PlaybackClock::new([(1, media(0).clock_rate), (2, media(0).clock_rate)])
    }
    fn reports(clock: &mut PlaybackClock) {
        for ssrc in [1, 2] {
            assert!(clock.observe(&SenderReport { ssrc, ntp_time: 100u64 << 32, rtp_time: 0,
                ..Default::default() }, media(0)));
        }
    }

    #[test]
    fn different_capture_instants_do_not_create_false_av_mapping_skew() {
        let mut clock = clock();
        let now = Instant::now();
        let audio = clock.map(1, now, media(0), true).unwrap();
        let video = clock.map(2, now, media(0), true).unwrap();
        assert_eq!(mapping_errors(audio, video), (None, None, None));
        reports(&mut clock);
        let audio = clock.map(1, now + Duration::from_secs(2), media(2_000_000), true).unwrap();
        let video = clock.map(2, now + Duration::from_secs(1), media(1_000_000), true).unwrap();
        assert_eq!(audio.timestamp_us - video.timestamp_us, 1_000_000);
        assert_eq!(mapping_errors(audio, video), (Some(0), Some(0), Some(0)));
    }

    #[test]
    fn deferred_1200ms_video_correction_is_visible_then_clears_on_keyframe() {
        let mut clock = clock();
        let now = Instant::now();
        clock.map(2, now, media(0), true).unwrap();
        clock.map(1, now + Duration::from_millis(1200), media(0), true).unwrap();
        reports(&mut clock);
        let audio = clock.map(1, now, media(20_000), true).unwrap();
        let video = clock.map(2, now, media(20_000), false).unwrap();
        assert!(video.deferred);
        assert_eq!(mapping_errors(audio, video), (Some(0), Some(-1_200_000), Some(1_200_000)));
        let audio = clock.map(1, now, media(40_000), true).unwrap();
        let video = clock.map(2, now, media(40_000), true).unwrap();
        assert!(video.stepped);
        assert_eq!(mapping_errors(audio, video), (Some(0), Some(0), Some(0)));
    }
}
