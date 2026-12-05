//! Observe existing WebRTC NACKs without generating feedback or buffering RTP.
use rtc::interceptor::{Interceptor, Packet, StreamInfo, TaggedPacket};
use rtc::sansio::Protocol;
use rtc::shared::error::Error;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub(crate) const NACK_ATTEMPTS: u16 = 5;
const NACK_INTERVAL: Duration = Duration::from_millis(100);
const DEFAULT_RTT: Duration = Duration::from_millis(100);

#[derive(Clone, Copy)]
struct Attempt { count: u16, last: Instant }

#[derive(Default)]
struct State {
    requests: HashMap<u32, HashMap<u16, Attempt>>,
    rtt: Option<Duration>,
}

#[derive(Default)]
pub(crate) struct NackRecovery {
    state: Mutex<State>,
    pub changed: tokio::sync::Notify,
}

impl NackRecovery {
    /// ICE RTT is a transport estimate, not a measured per-packet repair time.
    pub fn set_rtt(&self, seconds: f64) {
        if seconds.is_finite() && seconds > 0.0 && seconds <= 60.0 {
            self.state.lock().unwrap().rtt = Some(Duration::from_secs_f64(seconds));
        }
    }

    pub fn deadline(&self, ssrc: u32, range: std::ops::Range<media_bridge::SeqNo>, received: Instant) -> Option<Instant> {
        let state = self.state.lock().unwrap();
        let grace = state.rtt.unwrap_or(DEFAULT_RTT).saturating_mul(3);
        // Also allow the first generator tick when no request was observable yet,
        // or the gap is outside WebRTC's bounded receive log.
        let fallback = received.checked_add(NACK_INTERVAL)?.checked_add(grace)?;
        let mut deadline: Option<Instant> = None;
        if let Some(requests) = state.requests.get(&ssrc) {
            for (&sequence, attempt) in requests {
                let offset = u64::from(sequence.wrapping_sub(range.start.0 as u16));
                if offset >= range.end.0.saturating_sub(range.start.0) { continue; }
                if attempt.count < NACK_ATTEMPTS { return None; }
                let at = attempt.last.checked_add(grace)?;
                deadline = Some(deadline.map_or(at, |previous| previous.max(at)));
            }
        }
        deadline.or(Some(fallback))
    }

    fn requested(&self, ssrc: u32, sequence: u16, now: Instant) {
        let mut state = self.state.lock().unwrap();
        let requests = state.requests.entry(ssrc).or_default();
        // Same bounded order of storage as the generator's 512-packet log.
        if !requests.contains_key(&sequence) && requests.len() >= 512 {
            if let Some(oldest) = requests.iter().min_by_key(|(_, a)| a.last).map(|(&seq, _)| seq) {
                requests.remove(&oldest);
            }
        }
        let attempt = requests.entry(sequence).or_insert(Attempt { count: 0, last: now });
        // Do not carry attempts across a sequence-number wrap or long idle period.
        if now.saturating_duration_since(attempt.last) > Duration::from_secs(10) { attempt.count = 0; }
        attempt.count = attempt.count.saturating_add(1);
        attempt.last = now;
        drop(state);
        self.changed.notify_one();
    }
}

pub(crate) struct RecoveryObserver {
    pub state: Arc<NackRecovery>,
    reads: VecDeque<TaggedPacket>,
    writes: VecDeque<TaggedPacket>,
}

impl RecoveryObserver {
    pub fn new(state: Arc<NackRecovery>) -> Self {
        Self { state, reads: VecDeque::new(), writes: VecDeque::new() }
    }
}

impl Protocol<TaggedPacket, TaggedPacket, ()> for RecoveryObserver {
    type Rout = TaggedPacket;
    type Wout = TaggedPacket;
    type Eout = ();
    type Error = Error;
    type Time = Instant;

    fn handle_read(&mut self, msg: TaggedPacket) -> Result<(), Error> {
        if let Packet::Rtp(packet) = &msg.message.packet {
            if let Some(requests) = self.state.state.lock().unwrap().requests.get_mut(&packet.header.ssrc) {
                let latest = packet.header.sequence_number;
                requests.retain(|&seq, _| {
                    let behind = latest.wrapping_sub(seq);
                    behind != 0 && !(512..32768).contains(&behind)
                });
            }
        }
        self.reads.push_back(msg);
        Ok(())
    }
    fn poll_read(&mut self) -> Option<TaggedPacket> { self.reads.pop_front() }
    fn handle_write(&mut self, msg: TaggedPacket) -> Result<(), Error> {
        if let Packet::Rtcp(packets) = &msg.message.packet {
            for packet in packets {
                if let Some(nack) = packet.as_any().downcast_ref::<rtcp::transport_feedbacks::transport_layer_nack::TransportLayerNack>() {
                    for pair in &nack.nacks {
                        self.state.requested(nack.media_ssrc, pair.packet_id, msg.now);
                        for bit in 0..16 {
                            if pair.lost_packets & (1 << bit) != 0 {
                                self.state.requested(nack.media_ssrc, pair.packet_id.wrapping_add(bit + 1), msg.now);
                            }
                        }
                    }
                }
            }
        }
        self.writes.push_back(msg);
        Ok(())
    }
    fn poll_write(&mut self) -> Option<TaggedPacket> { self.writes.pop_front() }
}

impl Interceptor for RecoveryObserver {
    fn bind_local_stream(&mut self, _: &StreamInfo) {}
    fn unbind_local_stream(&mut self, _: &StreamInfo) {}
    fn bind_remote_stream(&mut self, _: &StreamInfo) {}
    fn unbind_remote_stream(&mut self, info: &StreamInfo) {
        self.state.state.lock().unwrap().requests.remove(&info.ssrc);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use media_bridge::SeqNo;

    #[test]
    fn waits_for_final_nack_and_three_rtts_across_sequence_wrap() {
        let state = NackRecovery::default();
        state.set_rtt(0.05);
        let now = Instant::now();
        for i in 0..NACK_ATTEMPTS {
            state.requested(42, 0, now + NACK_INTERVAL * u32::from(i));
            let deadline = state.deadline(42, SeqNo(65535)..SeqNo(65538), now);
            if i + 1 < NACK_ATTEMPTS { assert!(deadline.is_none()); }
            else { assert_eq!(deadline, Some(now + Duration::from_millis(550))); }
        }
        assert!(state.deadline(43, SeqNo(65535)..SeqNo(65538), now).is_some());
    }

    #[test]
    fn observes_generated_nacks_without_holding_packets_and_clears_on_repair() {
        use rtc::interceptor::{AttributedPacket, NackGeneratorBuilder, Registry, Slot};
        let state = Arc::new(NackRecovery::default());
        let mut chain = Registry::new()
            .with(Slot::from(6_500), RecoveryObserver::new(state.clone()))
            .with(Slot::NackGenerator, NackGeneratorBuilder::new().with_max_nacks_per_packet(NACK_ATTEMPTS).build())
            .build();
        chain.bind_remote_stream(&StreamInfo {
            ssrc: 42, rtcp_feedback: vec![rtc::interceptor::RTCPFeedback { typ: "nack".into(), parameter: String::new() }],
            ..Default::default()
        });
        let now = Instant::now();
        let packet = |seq| TaggedPacket { now, transport: Default::default(),
            message: AttributedPacket::new(Packet::Rtp(rtp::packet::Packet {
                header: rtp::header::Header { ssrc: 42, sequence_number: seq, ..Default::default() }, ..Default::default()
            })) };
        for sequence in [100, 102] {
            chain.handle_read(packet(sequence)).unwrap();
            assert!(chain.poll_read().is_some(), "RTP must pass immediately");
        }
        for attempt in 1..=NACK_ATTEMPTS {
            chain.handle_timeout(now + NACK_INTERVAL * u32::from(attempt)).unwrap();
            assert!(chain.poll_write().is_some(), "original feedback must pass through");
            assert_eq!(state.state.lock().unwrap().requests[&42][&101].count, attempt);
        }
        assert_eq!(state.deadline(42, SeqNo(101)..SeqNo(102), now), Some(now + Duration::from_millis(800)));
        chain.handle_read(packet(101)).unwrap();
        assert!(chain.poll_read().is_some());
        assert!(state.state.lock().unwrap().requests[&42].is_empty());
        chain.unbind_remote_stream(&StreamInfo { ssrc: 42, ..Default::default() });
        assert!(state.state.lock().unwrap().requests.is_empty());
    }
}
