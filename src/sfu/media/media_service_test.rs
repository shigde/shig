use super::*;

fn tracked_worker(service: &MediaService, stream: &str, worker: tokio::task::JoinHandle<()>)
    -> tokio::sync::watch::Sender<Option<Result<u64, String>>> {
    let (sender, result) = tokio::sync::watch::channel(None);
    service.recordings.lock().unwrap().insert(stream.into(), ActiveRecording {
        video_uuid: uuid::Uuid::new_v4().to_string(),
        stop: tokio_util::sync::CancellationToken::new(),
        result,
        worker: Arc::new(worker),
    });
    sender
}

#[tokio::test]
async fn live_worker_blocks_replacement_even_without_any_result() {
    let service = MediaService::default();
    let stream = uuid::Uuid::new_v4().to_string();
    let _sender = tracked_worker(&service, &stream, tokio::spawn(std::future::pending()));
    let video = service.running_recording(&stream).unwrap();
    assert_eq!(service.status(&stream).await.unwrap().status, "recording");
    assert!(service.delete_recording_files(&video).await.is_err());
    service.recordings.lock().unwrap()[&stream].worker.abort();
}

#[tokio::test]
async fn aborted_or_panicked_worker_does_not_remain_recording_when_result_is_missing() {
    for panic in [false, true] {
        let service = MediaService::default();
        let stream = uuid::Uuid::new_v4().to_string();
        let worker = tokio::spawn(async move {
            if panic { panic!("simulated recorder failure"); }
            std::future::pending::<()>().await;
        });
        // Keep the sender open: task completion itself must be detected.
        let _sender = tracked_worker(&service, &stream, worker);
        let active = service.recordings.lock().unwrap()[&stream].clone();
        if !panic { active.worker.abort(); }
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            while !active.worker.is_finished() { tokio::task::yield_now().await; }
        }).await.unwrap();
        assert!(service.running_recording(&stream).is_none());
        assert!(active.result.borrow().is_none());
        assert_eq!(service.status(&stream).await.unwrap().status, "failed");
        assert!(tokio::time::timeout(std::time::Duration::from_secs(1), service.stop(&stream))
            .await.unwrap().is_err());
    }
}

#[tokio::test]
async fn successful_task_keeps_its_completed_result_and_absent_task_is_not_running() {
    let service = MediaService::default();
    let stream = uuid::Uuid::new_v4().to_string();
    assert!(service.running_recording(&stream).is_none());
    let sender = tracked_worker(&service, &stream, tokio::spawn(async {}));
    sender.send(Some(Ok(12000))).unwrap();
    let active = service.recordings.lock().unwrap()[&stream].clone();
    while !active.worker.is_finished() { tokio::task::yield_now().await; }
    assert!(service.running_recording(&stream).is_none());
    let status = service.stop(&stream).await.unwrap();
    assert_eq!(status.status, "ready");
    assert_eq!(status.duration_ms, 12000);
}

#[tokio::test]
async fn legacy_recording_start_requires_the_recorded_video_endpoint() {
    let service = MediaService::default();
    let id = uuid::Uuid::new_v4().to_string();
    assert!(service
        .start(&id)
        .await
        .unwrap_err()
        .to_string()
        .contains("not live"));
    service.live_started(&id).await.unwrap();
    assert!(service
        .start(&id)
        .await
        .unwrap_err()
        .to_string()
        .contains("Recorded Video endpoint"));
    assert_eq!(service.stop(&id).await.unwrap().status, "empty");
    assert!(service.publish(&id, true).await.is_err());
    service.live_stopped(&id).await;
    assert!(service
        .start(&id)
        .await
        .unwrap_err()
        .to_string()
        .contains("not live"));
}

#[tokio::test]
async fn storage_selection_and_controls_do_not_create_files() {
    let root = std::env::temp_dir().join(format!("shig-media-test-{}", uuid::Uuid::new_v4()));
    let service = MediaService::with_htdocs(Config::default(), root.to_str().unwrap());
    assert_eq!(service.storage_directory(), root.join("recordings"));
    let id = uuid::Uuid::new_v4().to_string();
    service.status(&id).await.unwrap();
    service.stop(&id).await.unwrap();
    service.publish(&id, false).await.unwrap();
    assert!(!root.exists());
    let override_root = root.join("custom");
    let overridden = MediaService::new(Config {
        directory: Some(override_root.clone()),
    });
    assert_eq!(overridden.storage_directory(), override_root);
    assert!(!root.exists());
}

#[tokio::test]
async fn permanent_deletion_removes_only_the_selected_replay_and_can_be_retried() {
    let root = std::env::temp_dir().join(format!("shig-delete-test-{}", uuid::Uuid::new_v4()));
    let service = MediaService::new(Config {
        directory: Some(root.clone()),
    });
    let first = uuid::Uuid::new_v4().to_string();
    let second = uuid::Uuid::new_v4().to_string();
    for id in [&first, &second] {
        tokio::fs::create_dir_all(root.join(id).join("track-0/seg"))
            .await
            .unwrap();
        tokio::fs::write(root.join(id).join("track-0/seg/1.m4s"), b"segment")
            .await
            .unwrap();
        tokio::fs::write(root.join(id).join("master.m3u8"), b"playlist")
            .await
            .unwrap();
    }
    service.delete_recording_files(&first).await.unwrap();
    assert!(!root.join(&first).exists());
    assert!(root.join(&second).join("track-0/seg/1.m4s").exists());
    service.delete_recording_files(&first).await.unwrap();
    assert!(service.delete_recording_files("../other").await.is_err());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(root.join(&second), root.join(&first)).unwrap();
        service.delete_recording_files(&first).await.unwrap();
        assert!(root.join(&second).join("master.m3u8").exists());
    }
    tokio::fs::remove_dir_all(root).await.unwrap();
}
