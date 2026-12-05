use std::num::NonZeroU32;

use rtcp::sender_report::SenderReport;

use crate::MediaTime;

/// Sender-clock time in microseconds within the sender's current NTP era.
///
/// Comparable across audio/video streams only when their sender reports use a
/// common clock. This is not local arrival time or a playback timestamp. There
/// is no conversion to a calendar date or automatic NTP-era inference here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct SenderTime {
    /// Signed to allow extrapolation to media preceding a report's anchor.
    pub micros: i128,
}

/// Correlates one stream's extended RTP clock with RTCP sender time.
///
/// Create one instance per SSRC and clock rate. Reset it on a sender restart,
/// clock discontinuity or NTP-era change. No arrival-time fallback, clock-drift
/// estimation, playback rebasing or output smoothing is performed here.
#[derive(Debug, Clone)]
pub struct SenderClock {
    ssrc: u32,
    clock_rate: NonZeroU32,
    anchor: Option<SenderAnchor>,
}

#[derive(Debug, Clone, Copy)]
struct SenderAnchor {
    raw_ntp: u64,
    sender_us: i128,
    rtp_ticks: i128,
}

impl SenderClock {
    /// Creates an unanchored clock; mapping returns `None` until a report is accepted.
    pub fn new(ssrc: u32, clock_rate: NonZeroU32) -> Self {
        Self {
            ssrc,
            clock_rate,
            anchor: None,
        }
    }

    /// Records a newer sender report using a nearby packet's extended media time.
    ///
    /// The reference and report must be less than half a 32-bit RTP cycle apart.
    /// The reference is used only to select the report's RTP cycle; local packet
    /// arrival time does not enter the calculation. Reports with NTP zero, a
    /// different SSRC, an incompatible clock rate or a non-increasing NTP time
    /// are ignored without changing the anchor. Returns whether it was accepted.
    pub fn observe(&mut self, report: &SenderReport, reference: MediaTime) -> bool {
        if report.ssrc != self.ssrc
            || reference.clock_rate != self.clock_rate
            || report.ntp_time == 0
        {
            return false;
        }
        if self
            .anchor
            .is_some_and(|anchor| report.ntp_time <= anchor.raw_ntp)
        {
            return false;
        }
        let delta = report.rtp_time.wrapping_sub(reference.ticks as u32);
        // Exactly half a cycle cannot be assigned unambiguously.
        if delta == 1 << 31 {
            return false;
        }
        let rtp_ticks = reference.ticks as i128 + delta as i32 as i128;
        let seconds = (report.ntp_time >> 32) as i128;
        let fraction = (report.ntp_time & 0xffff_ffff) as i128;
        let sender_us = seconds * 1_000_000 + ((fraction * 1_000_000) >> 32);
        self.anchor = Some(SenderAnchor {
            raw_ntp: report.ntp_time,
            sender_us,
            rtp_ticks,
        });
        true
    }

    /// Maps extended RTP media time using the most recent accepted report.
    ///
    /// `sender_time = report_time + (media_ticks - report_ticks) / clock_rate`.
    /// Integer conversion has microsecond precision. Audio and video retain
    /// independent RTP origins but can map to the same sender-clock instant.
    pub fn map(&self, media: MediaTime) -> Option<SenderTime> {
        if media.clock_rate != self.clock_rate {
            return None;
        }
        let anchor = self.anchor?;
        let delta_us =
            (media.ticks as i128 - anchor.rtp_ticks) * 1_000_000 / self.clock_rate.get() as i128;
        Some(SenderTime {
            micros: anchor.sender_us + delta_us,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn media(ticks: u64, rate: u32) -> MediaTime {
        MediaTime {
            ticks,
            clock_rate: NonZeroU32::new(rate).unwrap(),
        }
    }

    fn report(ssrc: u32, seconds: u32, rtp_time: u32) -> SenderReport {
        SenderReport {
            ssrc,
            ntp_time: (seconds as u64) << 32,
            rtp_time,
            ..Default::default()
        }
    }

    #[test]
    fn mapping_requires_sender_report() {
        let clock = SenderClock::new(1, NonZeroU32::new(90_000).unwrap());
        assert_eq!(clock.map(media(90_000, 90_000)), None);
    }

    #[test]
    fn independent_audio_video_origins_map_to_common_sender_time() {
        let mut audio = SenderClock::new(1, NonZeroU32::new(48_000).unwrap());
        let mut video = SenderClock::new(2, NonZeroU32::new(90_000).unwrap());
        assert!(audio.observe(&report(1, 100, 123_456), media(123_456, 48_000)));
        assert!(video.observe(&report(2, 100, 987_654_321), media(987_654_321, 90_000)));
        let a = audio.map(media(123_456 + 24_000, 48_000)).unwrap();
        let v = video.map(media(987_654_321 + 45_000, 90_000)).unwrap();
        assert_eq!(a, v);
        assert_eq!(a.micros, 100_500_000);
    }

    #[test]
    fn mapping_supports_frames_before_and_after_report() {
        let mut clock = SenderClock::new(1, NonZeroU32::new(90_000).unwrap());
        assert!(clock.observe(&report(1, 100, 180_000), media(180_000, 90_000)));
        assert_eq!(clock.map(media(90_000, 90_000)).unwrap().micros, 99_000_000);
        assert_eq!(
            clock.map(media(270_000, 90_000)).unwrap().micros,
            101_000_000
        );
    }

    #[test]
    fn report_and_reference_are_correlated_across_rtp_wrap() {
        let mut clock = SenderClock::new(1, NonZeroU32::new(90_000).unwrap());
        let cycle = 1_u64 << 32;
        assert!(clock.observe(&report(1, 100, u32::MAX - 89_999), media(cycle, 90_000)));
        assert_eq!(clock.map(media(cycle, 90_000)).unwrap().micros, 101_000_000);

        let mut other = SenderClock::new(2, NonZeroU32::new(90_000).unwrap());
        assert!(other.observe(&report(2, 100, 0), media(cycle - 90_000, 90_000)));
        assert_eq!(
            other.map(media(cycle - 90_000, 90_000)).unwrap().micros,
            99_000_000
        );
    }

    #[test]
    fn fractional_ntp_seconds_are_preserved() {
        let mut clock = SenderClock::new(1, NonZeroU32::new(48_000).unwrap());
        let mut report = report(1, 100, 0);
        report.ntp_time |= 1_u64 << 31;
        assert!(clock.observe(&report, media(0, 48_000)));
        assert_eq!(
            clock.map(media(24_000, 48_000)).unwrap().micros,
            101_000_000
        );
    }

    #[test]
    fn invalid_or_stale_report_does_not_replace_anchor() {
        let mut clock = SenderClock::new(1, NonZeroU32::new(90_000).unwrap());
        assert!(clock.observe(&report(1, 100, 90_000), media(90_000, 90_000)));
        for invalid in [
            report(2, 101, 90_000),
            report(1, 0, 0),
            report(1, 99, 0),
            report(1, 100, 0),
        ] {
            assert!(!clock.observe(&invalid, media(90_000, 90_000)));
        }
        assert!(!clock.observe(&report(1, 101, 0), media(0, 48_000)));
        assert!(!clock.observe(&report(1, 101, 1 << 31), media(0, 90_000)));
        assert_eq!(
            clock.map(media(90_000, 90_000)).unwrap().micros,
            100_000_000
        );
        assert_eq!(clock.map(media(48_000, 48_000)), None);
    }

    #[test]
    fn newer_report_updates_correlation() {
        let mut clock = SenderClock::new(1, NonZeroU32::new(90_000).unwrap());
        assert!(clock.observe(&report(1, 100, 90_000), media(90_000, 90_000)));
        assert!(clock.observe(&report(1, 102, 180_000), media(180_000, 90_000)));
        assert_eq!(
            clock.map(media(180_000, 90_000)).unwrap().micros,
            102_000_000
        );
    }
}
