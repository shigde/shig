use super::*;
use crate::sfu::media::RelayRtpPacket;
use base64::Engine;
use media_bridge::{
    CodecExtra, Depacketized, DepacketizingBuffer, H264Depacketizer, OpusDepacketizer,
    PlaybackClock, RtpCounterExtender, RtpMeta,
};
use std::{num::NonZeroU32, sync::Arc};

// Audio retains its independent timeout. Video waits for observed NACK recovery.
const REORDER_TIMEOUT: Duration = Duration::from_millis(50);
const HOLD_BACK: usize = 3;

#[path = "clock_diagnostics.rs"]
mod clock_diagnostics;

struct Ingest {
    audio_ssrc: u32,
    video_ssrc: u32,
    audio_counter: RtpCounterExtender,
    video_counter: RtpCounterExtender,
    audio: DepacketizingBuffer<OpusDepacketizer>,
    video: DepacketizingBuffer<H264Depacketizer>,
    clock: PlaybackClock,
    parameters: Parameters,
    waiting_keyframe: bool,
    last_keyframe: Option<u64>,
    request_keyframe: bool,
    recovery: Arc<crate::sfu::rtc::nack_recovery::NackRecovery>,
    clock_diagnostics: clock_diagnostics::ClockDiagnostics,
}

struct Output {
    video: bool,
    keyframe: bool,
    contiguous: bool,
    stepped: bool,
    timestamp_us: u64,
    data: Bytes,
}

#[derive(Default)]
struct Parameters {
    sps: Option<Vec<u8>>,
    pps: Option<Vec<u8>>,
}

impl Ingest {
    fn new(audio_ssrc: u32, video_ssrc: u32, video_rate: u32, fmtp: &str) -> anyhow::Result<Self> {
        anyhow::ensure!(
            audio_ssrc != video_ssrc,
            "Audio and video require distinct SSRCs in one bridge session"
        );
        let audio_rate = NonZeroU32::new(48_000).unwrap();
        let video_rate = NonZeroU32::new(video_rate).context("Zero video RTP clock rate")?;
        Ok(Self {
            audio_ssrc,
            video_ssrc,
            audio_counter: RtpCounterExtender::new(audio_rate),
            video_counter: RtpCounterExtender::new(video_rate),
            audio: DepacketizingBuffer::new(OpusDepacketizer, HOLD_BACK),
            // Do not let a frame-count threshold bypass pending NACK attempts.
            video: DepacketizingBuffer::new(H264Depacketizer::default(), usize::MAX),
            clock: PlaybackClock::new([(audio_ssrc, audio_rate), (video_ssrc, video_rate)]),
            parameters: Parameters::from_fmtp(fmtp)?,
            waiting_keyframe: true,
            last_keyframe: None,
            request_keyframe: false,
            recovery: Arc::default(),
            clock_diagnostics: clock_diagnostics::ClockDiagnostics::new(audio_ssrc, video_ssrc),
        })
    }

    fn push(&mut self, input: RelayRtpPacket, video: bool) -> anyhow::Result<()> {
        let packet = input.packet;
        let expected = if video {
            self.video_ssrc
        } else {
            self.audio_ssrc
        };
        anyhow::ensure!(
            packet.header.ssrc == expected,
            "Relay RTP SSRC changed from {expected} to {}",
            packet.header.ssrc
        );
        let counter = if video {
            &mut self.video_counter
        } else {
            &mut self.audio_counter
        };
        let extended = if packet.payload.is_empty() {
            counter.extend_padding(packet.header.sequence_number)
        } else {
            counter.extend(&packet.header)
        };
        let Some((seq_no, time)) = extended else {
            if video {
                self.request_keyframe = true;
            }
            return Ok(());
        };
        if let Some(report) = input
            .sender_report
            .as_ref()
            .filter(|_| !packet.payload.is_empty())
        {
            let trace = self.clock_diagnostics.wants_report(video, report);
            let before = trace
                .then(|| self.clock.sender_time(expected, time))
                .flatten()
                .map(|time| time.micros);
            let accepted = self.clock.observe(report, time);
            if trace {
                let after = self
                    .clock
                    .sender_time(expected, time)
                    .map(|time| time.micros);
                self.clock_diagnostics
                    .sender_report(video, report, time, accepted, before, after);
            }
        }
        let meta = RtpMeta {
            received: input.received,
            time,
            seq_no,
            header: packet.header.clone(),
            last_sender_info: input.sender_report,
        };
        if video {
            if packet.payload.is_empty() {
                self.video.push_padding(meta);
            } else {
                self.video
                    .push(meta, Arc::<[u8]>::from(packet.payload.as_ref()));
            }
        } else if packet.payload.is_empty() {
            self.audio.push_padding(meta);
        } else {
            self.audio
                .push(meta, Arc::<[u8]>::from(packet.payload.as_ref()));
        }
        Ok(())
    }

    fn deadline(&mut self) -> Option<Instant> {
        [
            self.audio.poll_timeout(REORDER_TIMEOUT),
            self.video_deadline(),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    fn video_deadline(&mut self) -> Option<Instant> {
        let (range, received) = self.video.recovery_candidate()?;
        self.recovery.deadline(self.video_ssrc, range, received)
    }

    fn drain(&mut self, now: Instant) -> anyhow::Result<Vec<Output>> {
        let mut output = Vec::new();
        for video in [false, true] {
            loop {
                let deadline = if video { self.video_deadline() } else { None };
                let expired = deadline.is_some_and(|deadline| deadline <= now);
                if expired {
                    self.waiting_keyframe = true;
                    self.request_keyframe = true;
                }
                let frame = if video {
                    self.video.pop_with_recovery(now, deadline)
                } else {
                    self.audio.pop_with_timeout(now, REORDER_TIMEOUT)
                };
                let Some(frame) = frame else {
                    // Expiration can discard one incomplete range without producing a frame.
                    // Recalculate the successor's own recovery state immediately.
                    if video && expired {
                        continue;
                    }
                    break;
                };
                let frame = match frame {
                    Ok(frame) => frame,
                    Err(error) => {
                        log::warn!("MediaBridge depacketization failed, video={video}: {error}");
                        if video {
                            self.waiting_keyframe = true;
                            self.request_keyframe = true;
                        }
                        continue;
                    }
                };
                if let Some(frame) = self.frame(frame, video)? {
                    output.push(frame);
                }
            }
        }
        self.clock_diagnostics.summary(now);
        Ok(output)
    }

    fn frame(&mut self, frame: Depacketized, video: bool) -> anyhow::Result<Option<Output>> {
        if frame.data.is_empty() {
            return Ok(None);
        }
        let keyframe = matches!(frame.codec_extra, CodecExtra::H264(extra) if extra.is_keyframe);
        let mut data = frame.data;
        if video {
            self.parameters.observe(&data);
            if !frame.contiguous {
                self.waiting_keyframe = true;
                self.request_keyframe = true;
            }
            if self
                .last_keyframe
                .is_some_and(|last| frame.time.ticks < last)
            {
                return Ok(None);
            }
            if self.waiting_keyframe && !keyframe {
                self.request_keyframe = true;
                return Ok(None);
            }
            if keyframe {
                let Some(complete) = self.parameters.keyframe(data) else {
                    self.waiting_keyframe = true;
                    self.request_keyframe = true;
                    return Ok(None);
                };
                data = complete;
                self.waiting_keyframe = false;
                self.last_keyframe = Some(frame.time.ticks);
            }
        }
        let arrival = frame
            .meta
            .iter()
            .map(|meta| meta.received)
            .min()
            .context("Frame without packet metadata")?;
        let ssrc = if video {
            self.video_ssrc
        } else {
            self.audio_ssrc
        };
        let mapped = self
            .clock
            .map(ssrc, arrival, frame.time, !video || keyframe)
            .context("MediaBridge could not map frame time")?;
        self.clock_diagnostics
            .frame(video, frame.time, arrival, mapped, Instant::now());
        // A sender-clock correction must not wait for the periodic keyframe timer.
        // Keep retrying while deferred; the publisher's existing shared PLI gate
        // limits requests, including when another request source got there first.
        if video && mapped.deferred {
            self.request_keyframe = true;
        }
        Ok(Some(Output {
            video,
            keyframe,
            contiguous: frame.contiguous,
            stepped: mapped.stepped,
            timestamp_us: mapped.timestamp_us,
            data: Bytes::from(data),
        }))
    }
}

impl Parameters {
    fn from_fmtp(fmtp: &str) -> anyhow::Result<Self> {
        let mut result = Self::default();
        for field in fmtp.split(';') {
            let Some((key, value)) = field.trim().split_once('=') else {
                continue;
            };
            if key.trim() != "sprop-parameter-sets" {
                continue;
            }
            for value in value.split(',') {
                let nalu = base64::engine::general_purpose::STANDARD
                    .decode(value.trim())
                    .context("Invalid H.264 sprop-parameter-sets")?;
                result.nalu(&nalu);
            }
        }
        Ok(result)
    }

    fn nalu(&mut self, nalu: &[u8]) {
        match nalu.first().map(|byte| byte & 31) {
            Some(7) => self.sps = Some(nalu.to_vec()),
            Some(8) => self.pps = Some(nalu.to_vec()),
            _ => {}
        }
    }

    fn observe(&mut self, data: &[u8]) {
        // MediaBridge emits four-byte Annex B start codes. H.264 emulation
        // prevention ensures those codes do not occur within a NAL payload.
        let starts: Vec<_> = data
            .windows(4)
            .enumerate()
            .filter_map(|(index, bytes)| (bytes == [0, 0, 0, 1]).then_some(index))
            .collect();
        for (position, &start) in starts.iter().enumerate() {
            let end = starts.get(position + 1).copied().unwrap_or(data.len());
            self.nalu(&data[start + 4..end]);
        }
    }

    fn keyframe(&self, data: Vec<u8>) -> Option<Vec<u8>> {
        let (sps, pps) = (self.sps.as_ref()?, self.pps.as_ref()?);
        let mut result = Vec::with_capacity(8 + sps.len() + pps.len() + data.len());
        for nalu in [sps, pps] {
            result.extend_from_slice(&[0, 0, 0, 1]);
            result.extend_from_slice(nalu);
        }
        result.extend(data);
        Some(result)
    }
}

impl HangPublisher {
    pub(super) async fn run_bridge(
        mut self,
        cancel: CancellationToken,
        ready: oneshot::Sender<RelayResult<()>>,
    ) -> anyhow::Result<()> {
        let mut ready = Some(ready);
        let result = self.publish_bridge(&cancel, &mut ready).await;
        if let Some(ready) = ready {
            let message = result
                .as_ref()
                .err()
                .map(|error| format!("{error:#}"))
                .unwrap_or_else(|| "Publisher cancelled during startup".into());
            let _ = ready.send(Err(RelayError::PublisherError(message)));
        }
        result
    }

    async fn publish_bridge(
        &mut self,
        cancel: &CancellationToken,
        ready: &mut Option<oneshot::Sender<RelayResult<()>>>,
    ) -> anyhow::Result<()> {
        let mut ingest = Ingest::new(
            self.audio.ssrc,
            self.video.ssrc,
            self.video.capability.clock_rate,
            &self.video.capability.sdp_fmtp_line,
        )?;
        ingest.recovery = self.video.nack_recovery.clone();
        ingest.clock_diagnostics.stream = self.name.clone();
        let recovery = ingest.recovery.clone();
        if cancel.is_cancelled() {
            return Ok(());
        }
        let route = self.origin.route(self.name.as_str(), Default::default())?;
        let mut broadcast = route.broadcast().clone();
        let catalog = moq_mux::catalog::Producer::<()>::new(&mut broadcast, Default::default())?;
        let reservation = catalog.reserve();
        let mut video = Track::video(
            broadcast
                .reserve_track("video")
                .ok_or_else(|| anyhow::anyhow!("Video track is already reserved"))?,
            catalog.reserve(),
            VideoInit::new(self.video_codec.format(), Bytes::new()),
        )?;
        let opus_head =
            moq_mux::codec::opus::Config::new(48_000, self.audio.capability.channels as u32)
                .encode()?;
        let mut audio = Track::audio(
            broadcast
                .reserve_track("audio")
                .ok_or_else(|| anyhow::anyhow!("Audio track is already reserved"))?,
            catalog.reserve(),
            AudioInit::new(AudioFormat::Opus, opus_head),
        )?;
        drop(reservation);
        if let Err(error) = self.media.live_started(&self.name).await {
            log::error!("Recording registration failed for {}: {error:#}", self.name);
        }
        let _ = ready.take().unwrap().send(Ok(()));
        log::info!("MediaBridge H.264/Opus ingest started: {}", self.name);
        let mut diagnostics = match self.diagnostics_directory.as_deref() {
            Some(directory) => H264Diagnostics::open_bridge(directory, &self.name).await,
            None => None,
        };
        let mut group = VideoGroup::default();
        group.requested(Instant::now());
        let mut check = tokio::time::interval(Duration::from_millis(500));
        check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let period = crate::sfu::relay::video_group::LIVE_KEYFRAME_INTERVAL;
        let mut periodic = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
        periodic.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let live_keyframes = self.video.purpose == crate::sfu::media::MediaPurpose::STREAM;
        let result: anyhow::Result<()> = async {
            tokio::select! { _ = cancel.cancelled() => return Ok(()),
                _ = self.video.request_keyframe(&self.video.peer_id) => {} }
            loop {
                let deadline = ingest.deadline();
                let mut request = false;
                tokio::select! {
                    _ = cancel.cancelled() => break,
                    _ = wait_for_deadline(deadline) => {},
                    _ = recovery.changed.notified() => {},
                    _ = periodic.tick(), if live_keyframes => { request = true; },
                    _ = check.tick() => { request = group.poll(Instant::now()); },
                    packet = self.audio_rx.recv() => {
                        ingest.push(packet.context("Relay audio RTP input lost")?, false)?;
                    },
                    packet = self.video_rx.recv() => {
                        let packet = packet.context("Relay video RTP input lost")?;
                        if let Some(diagnostics) = diagnostics.as_mut() { diagnostics.capture_rtp(&packet.packet); }
                        ingest.push(packet, true)?;
                    }
                }
                for frame in ingest.drain(Instant::now())? {
                    if frame.video {
                        if let Some(diagnostics) = diagnostics.as_mut() {
                            diagnostics.capture_encoded(frame.data.clone(), frame.timestamp_us, frame.keyframe, frame.contiguous);
                        }
                        if frame.stepped || !frame.contiguous { video.discontinuity()?; }
                        let size = frame.data.len();
                        video.decode(frame.data, Some(moq_net::Timestamp::from_micros(frame.timestamp_us)?))?;
                        request |= group.observe(frame.keyframe, size, Instant::now());
                    } else {
                        if frame.stepped || !frame.contiguous { audio.discontinuity()?; }
                        audio.decode(frame.data, Some(moq_net::Timestamp::from_micros(frame.timestamp_us)?))?;
                        audio.cut(None)?;
                    }
                }
                request |= std::mem::take(&mut ingest.request_keyframe);
                if request {
                    tokio::select! { _ = cancel.cancelled() => break,
                        _ = self.video.request_keyframe(&self.video.peer_id) => {} }
                }
            }
            Ok(())
        }.await;
        self.media.live_stopped(&self.name).await;
        if let Some(diagnostics) = diagnostics {
            diagnostics.finish().await;
        }
        let video_finished = video.finish().context("finish relay video track");
        let audio_finished = audio.finish().context("finish relay audio track");
        result?;
        let _video_finished = video_finished?;
        let _audio_finished = audio_finished?;
        Ok(())
    }
}

async fn wait_for_deadline(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline.into()).await,
        None => std::future::pending().await,
    }
}

#[cfg(test)]
#[path = "bridge_test.rs"]
mod tests;
