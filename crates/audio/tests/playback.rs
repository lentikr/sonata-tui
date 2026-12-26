//! These exercise the real probe and decoder. No device or network required.
use sonata_audio::AudioPlayer;

#[tokio::test]
async fn probe_errors_reach_the_caller_without_marking_a_track_as_playing() {
    let player = AudioPlayer::new();
    assert!(player.play_bytes(vec![0; 128], 3000).await.is_err());
    assert!(!player.snapshot().is_playing);
    let dir = tempfile::tempdir().unwrap();
    assert!(player
        .play_file(dir.path().join("missing.wav"), 3000)
        .await
        .is_err());
    assert!(!player.take_finished());
}

#[cfg(not(feature = "audio-output"))]
fn pcm24_wav() -> Vec<u8> {
    // 300 ms of mono PCM at 8 kHz. A constant small amplitude, no music.
    let data_len = 2400u32 * 3;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&8000u32.to_le_bytes());
    bytes.extend_from_slice(&24000u32.to_le_bytes());
    bytes.extend_from_slice(&3u16.to_le_bytes());
    bytes.extend_from_slice(&24u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    for _ in 0..2400 {
        bytes.extend_from_slice(&[0, 0, 32]);
    }
    bytes
}

#[cfg(not(feature = "audio-output"))]
#[tokio::test]
async fn headless_pcm24_reaches_eof_once_and_rejects_invalid_replacement() {
    use std::time::Duration;
    let player = AudioPlayer::new();
    player.play_bytes(pcm24_wav(), 300).await.unwrap();
    player.toggle_pause();
    assert!(player.play_bytes(vec![0; 128], 10).await.is_err());
    assert!(player.is_paused());
    assert_eq!(player.snapshot().duration_ms, 300);
    player.toggle_pause();
    tokio::time::timeout(Duration::from_secs(5), async {
        while !player.take_finished() {
            assert!(player.take_error().is_none());
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(!player.take_finished());
    assert_eq!(player.position_ms(), 300);
    assert!(player.diagnostics().unwrap().headless);
}
