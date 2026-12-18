use super::*;

fn input(
    ssrc: u32,
    seq: u16,
    timestamp: u32,
    marker: bool,
    data: &[u8],
    received: Instant,
) -> RelayRtpPacket {
    RelayRtpPacket {
        packet: Arc::new(rtp::packet::Packet {
            header: rtp::header::Header {
                version: 2,
                ssrc,
                sequence_number: seq,
                timestamp,
                marker,
                ..Default::default()
            },
            payload: Bytes::copy_from_slice(data),
        }),
        received,
        sender_report: None,
    }
}

#[test]
fn deferred_video_clock_correction_requests_keyframe_until_sync_is_applied() {
    let now = Instant::now();
    let mut ingest = Ingest::new(7, 42, 90_000, "sprop-parameter-sets=ZwE=,aAI=").unwrap();
    // Same sender instant, but audio initially arrives 1.2 s after video.
    ingest
        .push(input(42, 100, 90_000, true, &[0x65, 1], now), true)
        .unwrap();
    assert_eq!(ingest.drain(now).unwrap()[0].timestamp_us, 0);
    let audio_start = now + Duration::from_millis(1200);
    ingest
        .push(
            input(7, 10, 48_000, false, &[0xf8, 0xff, 0xfe], audio_start),
            false,
        )
        .unwrap();
    assert_eq!(
        ingest.drain(audio_start).unwrap()[0].timestamp_us,
        1_200_000
    );
    assert!(!ingest.request_keyframe);

    for (video, ssrc, seq, rtp, report_rtp, data) in [
        (false, 7, 11, 48_960, 48_000, &[0xf8, 0xff, 0xfe][..]),
        (true, 42, 101, 91_800, 90_000, &[0x61, 2][..]),
    ] {
        let mut packet = input(
            ssrc,
            seq,
            rtp,
            video,
            data,
            now + Duration::from_millis(1220),
        );
        packet.sender_report = Some(Arc::new(rtcp::sender_report::SenderReport {
            ssrc,
            ntp_time: 100u64 << 32,
            rtp_time: report_rtp,
            ..Default::default()
        }));
        ingest.push(packet, video).unwrap();
    }
    let frames = ingest.drain(now + Duration::from_millis(1220)).unwrap();
    assert_eq!(frames.len(), 2);
    assert_eq!(frames[0].timestamp_us, 1_220_000);
    assert_eq!(frames[1].timestamp_us, 20_000);
    assert!(!frames[1].stepped);
    assert!(
        !ingest.waiting_keyframe,
        "valid delta frames must continue flowing"
    );
    assert!(
        std::mem::take(&mut ingest.request_keyframe),
        "deferred correction must request a keyframe immediately"
    );

    // If the shared PLI gate suppressed that request, a following delta retries.
    ingest
        .push(
            input(
                42,
                102,
                93_600,
                true,
                &[0x61, 3],
                now + Duration::from_millis(1240),
            ),
            true,
        )
        .unwrap();
    assert_eq!(
        ingest
            .drain(now + Duration::from_millis(1240))
            .unwrap()
            .len(),
        1
    );
    assert!(std::mem::take(&mut ingest.request_keyframe));

    // The requested keyframe applies the correction and ends these requests.
    for (video, ssrc, seq, rtp, data) in [
        (false, 7, 12, 50_880, &[0xf8, 0xff, 0xfe][..]),
        (true, 42, 103, 95_400, &[0x65, 4][..]),
    ] {
        ingest
            .push(
                input(
                    ssrc,
                    seq,
                    rtp,
                    video,
                    data,
                    now + Duration::from_millis(1260),
                ),
                video,
            )
            .unwrap();
    }
    let frames = ingest.drain(now + Duration::from_millis(1260)).unwrap();
    assert_eq!(frames.len(), 2);
    assert_eq!(frames[0].timestamp_us, frames[1].timestamp_us);
    assert_eq!(frames[1].timestamp_us, 1_260_000);
    assert!(frames[1].keyframe && frames[1].stepped);
    assert!(!ingest.request_keyframe);

    ingest
        .push(
            input(
                42,
                104,
                97_200,
                true,
                &[0x61, 5],
                now + Duration::from_millis(1280),
            ),
            true,
        )
        .unwrap();
    let frames = ingest.drain(now + Duration::from_millis(1280)).unwrap();
    assert_eq!(frames[0].timestamp_us, 1_280_000);
    assert!(!frames[0].stepped);
    assert!(!ingest.request_keyframe);
}

#[test]
fn pending_nack_survives_old_timeout_and_frame_count_then_accepts_repair() {
    use rtc::interceptor::{AttributedPacket, Packet, TaggedPacket};
    use rtc::sansio::Protocol;
    use rtcp::transport_feedbacks::transport_layer_nack::{
        nack_pairs_from_sequence_numbers, TransportLayerNack,
    };
    let now = Instant::now();
    let mut ingest = Ingest::new(7, 42, 90_000, "sprop-parameter-sets=ZwE=,aAI=").unwrap();
    ingest
        .push(input(42, 100, 90_000, true, &[0x65, 1], now), true)
        .unwrap();
    assert_eq!(ingest.drain(now).unwrap().len(), 1);
    let mut observer =
        crate::sfu::rtc::nack_recovery::RecoveryObserver::new(ingest.recovery.clone());
    observer
        .handle_write(TaggedPacket {
            now: now + Duration::from_millis(100),
            transport: Default::default(),
            message: AttributedPacket::new(Packet::Rtcp(vec![Box::new(TransportLayerNack {
                sender_ssrc: 1,
                media_ssrc: 42,
                nacks: nack_pairs_from_sequence_numbers(&[101]),
            })])),
        })
        .unwrap();
    for seq in 102..=105 {
        ingest
            .push(
                input(
                    42,
                    seq,
                    90_000 + u32::from(seq - 100) * 3_000,
                    true,
                    &[0x61, 2],
                    now + Duration::from_millis(100),
                ),
                true,
            )
            .unwrap();
    }
    // Neither the old 50 ms timeout nor three complete successors may win.
    assert!(ingest
        .drain(now + Duration::from_millis(200))
        .unwrap()
        .is_empty());
    assert!(!ingest.waiting_keyframe);
    assert!(!ingest.request_keyframe);
    let repair = input(
        42,
        101,
        93_000,
        true,
        &[0x61, 3],
        now + Duration::from_millis(210),
    );
    observer
        .handle_read(TaggedPacket {
            now: repair.received,
            transport: Default::default(),
            message: AttributedPacket::new(Packet::Rtp(repair.packet.as_ref().clone())),
        })
        .unwrap();
    ingest.push(repair, true).unwrap();
    let frames = ingest.drain(now + Duration::from_millis(210)).unwrap();
    assert_eq!(frames.len(), 5);
    assert!(frames.iter().all(|frame| frame.contiguous));
    assert!(!ingest.request_keyframe);
}

#[test]
fn startup_waits_for_idr_and_prepends_sdp_parameter_sets() {
    let now = Instant::now();
    let mut ingest = Ingest::new(7, 42, 90_000, "sprop-parameter-sets=ZwE=,aAI=").unwrap();
    ingest
        .push(input(42, 100, 90_000, true, &[0x61, 1], now), true)
        .unwrap();
    assert!(ingest.drain(now).unwrap().is_empty());
    assert!(ingest.request_keyframe);
    ingest
        .push(input(42, 101, 93_000, true, &[0x65, 2], now), true)
        .unwrap();
    let frames = ingest.drain(now).unwrap();
    assert_eq!(frames.len(), 1);
    assert!(frames[0].keyframe);
    assert_eq!(
        frames[0].data.as_ref(),
        &[0, 0, 0, 1, 0x67, 1, 0, 0, 0, 1, 0x68, 2, 0, 0, 0, 1, 0x65, 2]
    );
}

#[test]
fn packet_loss_waits_for_new_keyframe_and_preserves_audio() {
    let now = Instant::now();
    let mut ingest = Ingest::new(7, 42, 90_000, "sprop-parameter-sets=ZwE=,aAI=").unwrap();
    ingest
        .push(input(42, 100, 90_000, true, &[0x65, 1], now), true)
        .unwrap();
    assert_eq!(ingest.drain(now).unwrap().len(), 1);
    ingest
        .push(input(42, 102, 93_000, true, &[0x61, 2], now), true)
        .unwrap();
    assert!(ingest.drain(now).unwrap().is_empty());
    assert!(ingest
        .drain(now + Duration::from_millis(400))
        .unwrap()
        .is_empty());
    assert!(ingest.waiting_keyframe);
    ingest
        .push(input(7, 10, 48_000, false, &[0xf8, 0xff, 0xfe], now), false)
        .unwrap();
    let frames = ingest.drain(now + Duration::from_millis(400)).unwrap();
    assert_eq!(frames.len(), 1);
    assert!(!frames[0].video);
    ingest
        .push(input(42, 103, 96_000, true, &[0x65, 3], now), true)
        .unwrap();
    assert!(ingest.drain(now + Duration::from_millis(400)).unwrap()[0].keyframe);
}

#[test]
fn incomplete_video_waits_for_a_complete_successor_before_recovery_expiry() {
    let now = Instant::now();
    let mut ingest = Ingest::new(7, 42, 90_000, "sprop-parameter-sets=ZwE=,aAI=").unwrap();
    ingest
        .push(input(42, 100, 90_000, true, &[0x65, 1], now), true)
        .unwrap();
    ingest.drain(now).unwrap();
    assert!(!ingest.waiting_keyframe);
    ingest
        .push(input(42, 101, 93_000, false, &[0x7c, 0x81, 2], now), true)
        .unwrap();
    ingest.request_keyframe = false;
    assert_eq!(ingest.deadline(), None);
    assert!(ingest
        .drain(now + Duration::from_secs(1))
        .unwrap()
        .is_empty());
    assert!(!ingest.waiting_keyframe);
    let successor = now + Duration::from_secs(1);
    ingest
        .push(input(42, 103, 96_000, true, &[0x65, 3], successor), true)
        .unwrap();
    let deadline = successor + Duration::from_millis(400);
    assert_eq!(ingest.deadline(), Some(deadline));
    assert!(ingest
        .drain(deadline - Duration::from_millis(1))
        .unwrap()
        .is_empty());
    let frames = ingest.drain(deadline).unwrap();
    assert_eq!(frames.len(), 1);
    assert!(frames[0].keyframe);
    assert!(ingest.request_keyframe);
    assert_eq!(ingest.deadline(), None);
}

#[test]
fn attached_sender_reports_correct_shared_audio_video_time() {
    let now = Instant::now();
    let mut ingest = Ingest::new(7, 42, 90_000, "sprop-parameter-sets=ZwE=,aAI=").unwrap();
    ingest
        .push(input(7, 10, 48_000, false, &[0xf8, 0xff, 0xfe], now), false)
        .unwrap();
    ingest
        .push(
            input(
                42,
                100,
                90_000,
                true,
                &[0x65, 1],
                now + Duration::from_millis(50),
            ),
            true,
        )
        .unwrap();
    let first = ingest.drain(now + Duration::from_millis(50)).unwrap();
    assert_eq!(
        first
            .iter()
            .map(|frame| frame.timestamp_us)
            .collect::<Vec<_>>(),
        [0, 50_000]
    );
    for (video, ssrc, seq, timestamp, data) in [
        (false, 7, 11, 96_000, &[0xf8, 0xff, 0xfe][..]),
        (true, 42, 101, 180_000, &[0x65, 2][..]),
    ] {
        let mut packet = input(
            ssrc,
            seq,
            timestamp,
            video,
            data,
            now + Duration::from_secs(1),
        );
        packet.sender_report = Some(Arc::new(rtcp::sender_report::SenderReport {
            ssrc,
            ntp_time: 100_u64 << 32,
            rtp_time: if video { 90_000 } else { 48_000 },
            ..Default::default()
        }));
        ingest.push(packet, video).unwrap();
    }
    let frames = ingest.drain(now + Duration::from_secs(1)).unwrap();
    assert_eq!(frames.len(), 2);
    assert_eq!(frames[0].timestamp_us, frames[1].timestamp_us);
}

fn fixture() -> Vec<rtp::packet::Packet> {
    use gstreamer::prelude::*;
    use rtc::shared::marshal::Unmarshal;
    gstreamer::init().unwrap();
    let pipeline = gstreamer::parse::launch(
        "videotestsrc num-buffers=4 ! video/x-raw,width=320,height=240,framerate=30/1 \
         ! x264enc tune=zerolatency key-int-max=2 bframes=0 \
         ! rtph264pay config-interval=-1 pt=96 ssrc=42 seqnum-offset=65530 mtu=800 \
         ! appsink name=rtp sync=false",
    )
    .unwrap()
    .downcast::<gstreamer::Pipeline>()
    .unwrap();
    let sink = pipeline
        .by_name("rtp")
        .unwrap()
        .downcast::<gstreamer_app::AppSink>()
        .unwrap();
    pipeline.set_state(gstreamer::State::Playing).unwrap();
    let mut packets = Vec::new();
    while let Some(sample) = sink.try_pull_sample(gstreamer::ClockTime::from_seconds(5)) {
        let buffer = sample.buffer().unwrap().map_readable().unwrap();
        packets.push(rtp::packet::Packet::unmarshal(&mut buffer.as_slice()).unwrap());
    }
    pipeline.set_state(gstreamer::State::Null).unwrap();
    assert!(packets.len() > 4);
    packets
}

fn media(video: bool) -> Media {
    let (tx, _) = broadcast::channel(8192);
    Media::new(
        crate::sfu::peer::PeerId::new("bridge-test"),
        "0".into(),
        "track".into(),
        "stream".into(),
        Default::default(),
        rtc::rtp_transceiver::rtp_sender::RTCRtpCodec {
            mime_type: if video { "video/H264" } else { "audio/opus" }.into(),
            clock_rate: if video { 90_000 } else { 48_000 },
            channels: if video { 0 } else { 2 },
            ..Default::default()
        },
        if video {
            crate::sfu::media::RtpCodecType::Video
        } else {
            crate::sfu::media::RtpCodecType::Audio
        },
        if video { 42 } else { 7 },
        None,
        tx,
        false,
        crate::sfu::media::MediaPurpose::STREAM,
        "test".into(),
        if video { 96 } else { 111 },
    )
}

#[tokio::test]
async fn native_publisher_delivers_moq_tracks_and_can_restart() {
    let mut packets = fixture();
    // Preserve the first packet's epoch, then exercise reordering across wrap.
    packets.swap(1, 2);
    let (origin, driver) = moq_net::origin::Producer::new(Default::default());
    let driver = tokio::spawn(moq_net::clock::run(driver));
    for _ in 0..2 {
        let audio = media(false);
        let video = media(true);
        let publisher = HangPublisher::new(
            Default::default(),
            origin.clone(),
            "bridge-test".into(),
            RelayMediaStream {
                audio: Some(audio.clone()),
                video: Some(video.clone()),
            },
            None,
        )
        .unwrap();
        let cancel = CancellationToken::new();
        let (ready, started) = oneshot::channel();
        let run = tokio::spawn(publisher.run(cancel.clone(), ready));
        tokio::time::timeout(Duration::from_secs(3), started)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let broadcast = origin.consume().request("bridge-test", None).await.unwrap();
        let subscriber = broadcast
            .track("video")
            .unwrap()
            .subscribe(None)
            .await
            .unwrap();
        let audio_subscriber = broadcast
            .track("audio")
            .unwrap()
            .subscribe(None)
            .await
            .unwrap();
        audio
            .relay_rtp_tx
            .send(input(
                7,
                1,
                48_000,
                false,
                &[0xf8, 0xff, 0xfe],
                Instant::now(),
            ))
            .unwrap();
        for packet in &packets {
            video
                .relay_rtp_tx
                .send(RelayRtpPacket {
                    packet: Arc::new(packet.clone()),
                    received: Instant::now(),
                    sender_report: None,
                })
                .unwrap();
        }
        let mut output = moq_mux::container::Consumer::new(
            subscriber,
            moq_mux::catalog::hang::Wire::legacy(moq_mux::container::Kind::Data),
        );
        let frame = tokio::time::timeout(Duration::from_secs(3), output.read())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let moq_mux::container::Read::Frame { frame, .. } = frame else {
            panic!("expected a media frame")
        };
        assert!(frame.keyframe);
        assert!(!frame.payload.is_empty());
        let mut audio_output = moq_mux::container::Consumer::new(
            audio_subscriber,
            moq_mux::catalog::hang::Wire::legacy(moq_mux::container::Kind::Data),
        );
        let audio_frame = tokio::time::timeout(Duration::from_secs(3), audio_output.read())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let moq_mux::container::Read::Frame {
            frame: audio_frame, ..
        } = audio_frame
        else {
            panic!("expected a media frame")
        };
        assert_eq!(audio_frame.payload.as_ref(), &[0xf8, 0xff, 0xfe]);
        cancel.cancel();
        tokio::time::timeout(Duration::from_secs(3), run)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }
    driver.abort();
}
