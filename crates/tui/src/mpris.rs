#[cfg_attr(not(all(feature = "mpris", target_os = "linux")), allow(dead_code))]
#[derive(Debug, Clone)]
pub enum MprisCommand {
    Play,
    Pause,
    PlayPause,
    Stop,
    Next,
    Previous,
    Seek(i64),
    SetPosition(u64),
    SetVolume(f64),
    Quit,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct MprisState {
    pub has_track: bool,
    pub track_id: String,
    pub title: String,
    pub artists: Vec<String>,
    pub album: String,
    pub art_url: Option<String>,
    pub duration_ms: u64,
    pub position_ms: u64,
    pub is_playing: bool,
    pub is_paused: bool,
    pub volume: f64,
}

#[cfg(all(target_os = "linux", feature = "mpris"))]
mod imp {
    use super::{MprisCommand, MprisState};
    use mpris_server::{Metadata, PlaybackStatus, Player, Time, TrackId};
    use tokio::sync::{mpsc, watch};

    pub struct MprisHandle {
        state_tx: Option<watch::Sender<MprisState>>,
    }

    pub(crate) fn sanitize_object_path(raw: &str) -> String {
        let mut out = String::from("/org/mpris/MediaPlayer2/Track/");
        for ch in raw.chars() {
            if ch.is_ascii_alphanumeric() || ch == '_' {
                out.push(ch);
            } else {
                out.push('_');
            }
        }
        if out.ends_with('/') {
            out.push('0');
        }
        out
    }

    fn build_metadata(st: &MprisState) -> Metadata {
        let mut meta = Metadata::new();
        if !st.has_track {
            return meta;
        }
        let path = sanitize_object_path(&st.track_id);
        if let Ok(tid) = TrackId::try_from(path.as_str()) {
            meta.set_trackid(Some(tid));
        }
        meta.set_title(Some(st.title.as_str()));
        if !st.artists.is_empty() {
            let refs: Vec<&str> = st.artists.iter().map(String::as_str).collect();
            meta.set_artist(Some(refs));
        }
        if !st.album.is_empty() {
            meta.set_album(Some(st.album.as_str()));
        }
        if st.duration_ms > 0 {
            meta.set_length(Some(Time::from_millis(st.duration_ms as i64)));
        }
        if let Some(url) = &st.art_url {
            if !url.is_empty() {
                meta.set_art_url(Some(url.as_str()));
            }
        }
        meta
    }

    impl MprisHandle {
        pub fn spawn(cmd_tx: mpsc::UnboundedSender<MprisCommand>) -> Self {
            let (state_tx, mut state_rx) = watch::channel(MprisState::default());

            // mpris-server::Player is !Send (wraps Rc<LocalServer>), so run it on a dedicated
            // single-threaded Tokio runtime with a LocalSet.
            let _ = std::thread::Builder::new()
                .name("sonata-mpris".into())
                .spawn(move || {
                    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                    else {
                        return;
                    };
                    let local = tokio::task::LocalSet::new();
                    local.block_on(&rt, async move {
                        let Ok(player) = Player::builder("sonata_tui")
                            .identity("Sonata TUI")
                            .can_quit(true)
                            .can_play(true)
                            .can_pause(true)
                            .can_go_next(true)
                            .can_go_previous(true)
                            .can_seek(true)
                            .can_control(true)
                            .build()
                            .await
                        else {
                            // Gracefully degrade when D-Bus session bus is unavailable (e.g. headless SSH/VM).
                            return;
                        };

                        let tx_play = cmd_tx.clone();
                        player.connect_play(move |_| {
                            let _ = tx_play.send(MprisCommand::Play);
                        });
                        let tx_pause = cmd_tx.clone();
                        player.connect_pause(move |_| {
                            let _ = tx_pause.send(MprisCommand::Pause);
                        });
                        let tx_pp = cmd_tx.clone();
                        player.connect_play_pause(move |_| {
                            let _ = tx_pp.send(MprisCommand::PlayPause);
                        });
                        let tx_stop = cmd_tx.clone();
                        player.connect_stop(move |_| {
                            let _ = tx_stop.send(MprisCommand::Stop);
                        });
                        let tx_next = cmd_tx.clone();
                        player.connect_next(move |_| {
                            let _ = tx_next.send(MprisCommand::Next);
                        });
                        let tx_prev = cmd_tx.clone();
                        player.connect_previous(move |_| {
                            let _ = tx_prev.send(MprisCommand::Previous);
                        });
                        let tx_seek = cmd_tx.clone();
                        player.connect_seek(move |_, offset| {
                            let _ = tx_seek.send(MprisCommand::Seek(offset.as_micros()));
                        });
                        let tx_setpos = cmd_tx.clone();
                        player.connect_set_position(move |_, _, pos| {
                            let micros = pos.as_micros().max(0) as u64;
                            let _ = tx_setpos.send(MprisCommand::SetPosition(micros));
                        });
                        let tx_vol = cmd_tx.clone();
                        player.connect_set_volume(move |_, vol| {
                            let _ = tx_vol.send(MprisCommand::SetVolume(vol));
                        });
                        let tx_quit = cmd_tx;
                        player.connect_quit(move |_| {
                            let _ = tx_quit.send(MprisCommand::Quit);
                        });

                        let task = player.run();
                        tokio::pin!(task);

                        let mut last_track_id = String::new();
                        let mut last_art_url: Option<String> = None;
                        let mut last_status = PlaybackStatus::Stopped;
                        let mut last_vol = -1.0f64;

                        loop {
                            tokio::select! {
                                _ = &mut task => break,
                                changed = state_rx.changed() => {
                                    if changed.is_err() {
                                        break;
                                    }
                                    let st = state_rx.borrow().clone();
                                    let desired_status = if !st.has_track {
                                        PlaybackStatus::Stopped
                                    } else if st.is_paused {
                                        PlaybackStatus::Paused
                                    } else if st.is_playing {
                                        PlaybackStatus::Playing
                                    } else {
                                        PlaybackStatus::Stopped
                                    };

                                    if st.track_id != last_track_id || st.art_url != last_art_url {
                                        last_track_id = st.track_id.clone();
                                        last_art_url = st.art_url.clone();
                                        let meta = build_metadata(&st);
                                        let _ = player.set_metadata(meta).await;
                                    }
                                    if desired_status != last_status {
                                        last_status = desired_status;
                                        let _ = player.set_playback_status(desired_status).await;
                                    }
                                    if (st.volume - last_vol).abs() > 0.01 {
                                        last_vol = st.volume;
                                        let _ = player.set_volume(st.volume.clamp(0.0, 1.0)).await;
                                    }
                                    player.set_position(Time::from_micros(
                                        st.position_ms.saturating_mul(1000) as i64,
                                    ));
                                }
                            }
                        }
                    });
                });

            Self {
                state_tx: Some(state_tx),
            }
        }

        /// Avoid cloning metadata and waking the D-Bus thread at visualizer FPS.
        pub fn should_update(
            &self,
            playing: bool,
            paused: bool,
            volume: f32,
            pos: u64,
            track: Option<&sonata_core::Track>,
            cover: bool,
        ) -> bool {
            let Some(tx) = self.state_tx.as_ref().filter(|tx| !tx.is_closed()) else {
                return false;
            };
            let prev = tx.borrow();
            if prev.volume != volume as f64 || prev.has_track != track.is_some() {
                return true;
            }
            let Some(track) = track else {
                return false;
            };
            prev.is_playing != playing
                || prev.is_paused != paused
                || prev.position_ms.abs_diff(pos) >= 200
                || (!playing && prev.position_ms != pos)
                || prev
                    .track_id
                    .strip_prefix(track.provider.key())
                    .and_then(|s| s.strip_prefix('_'))
                    != Some(track.id.as_str())
                || prev.art_url.as_ref()
                    != if cover {
                        track.cover_url.as_ref()
                    } else {
                        None
                    }
        }

        pub fn update(&self, state: MprisState) {
            if let Some(tx) = &self.state_tx {
                let _ = tx.send(state);
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn sanitizes_track_object_path() {
            assert_eq!(
                sanitize_object_path("kugou-lite:abc-123/xyz"),
                "/org/mpris/MediaPlayer2/Track/kugou_lite_abc_123_xyz"
            );
            assert_eq!(sanitize_object_path(""), "/org/mpris/MediaPlayer2/Track/0");
        }

        #[test]
        fn mpris_handle_degrades_gracefully_without_dbus() {
            let (tx, _rx) = mpsc::unbounded_channel();
            let handle = MprisHandle::spawn(tx);
            handle.update(MprisState::default());
        }

        #[test]
        fn build_metadata_omits_art_url_when_none() {
            let st_no_art = MprisState {
                has_track: true,
                track_id: "k1".into(),
                title: "苦瓜".into(),
                artists: vec!["陈奕迅".into()],
                album: "Stranger Under My Skin".into(),
                art_url: None,
                duration_ms: 260_000,
                ..Default::default()
            };
            let meta = build_metadata(&st_no_art);
            assert_eq!(meta.title(), Some("苦瓜"));
            assert_eq!(meta.art_url(), None);

            let st_with_art = MprisState {
                art_url: Some("https://example.com/cover.jpg".into()),
                ..st_no_art
            };
            let meta2 = build_metadata(&st_with_art);
            assert_eq!(
                meta2.art_url(),
                Some("https://example.com/cover.jpg".to_string())
            );
        }

        #[test]
        fn v199_build_metadata_sets_local_file_art_url() {
            let st = MprisState {
                has_track: true,
                track_id: "local_test".into(),
                title: "月球上的人".into(),
                artists: vec!["陈奕迅".into()],
                album: "Listen To Eason Chan".into(),
                art_url: Some("file:///tmp/covers/cover_0123456789abcdef.jpg".into()),
                duration_ms: 229_000,
                ..Default::default()
            };
            let meta = build_metadata(&st);
            assert_eq!(
                meta.art_url(),
                Some("file:///tmp/covers/cover_0123456789abcdef.jpg".to_string())
            );
        }
    }
}

#[cfg(not(all(target_os = "linux", feature = "mpris")))]
mod imp {
    use super::{MprisCommand, MprisState};
    use tokio::sync::mpsc;

    pub struct MprisHandle;

    impl MprisHandle {
        pub fn spawn(_cmd_tx: mpsc::UnboundedSender<MprisCommand>) -> Self {
            Self
        }

        pub fn should_update(
            &self,
            _: bool,
            _: bool,
            _: f32,
            _: u64,
            _: Option<&sonata_core::Track>,
            _: bool,
        ) -> bool {
            false
        }

        pub fn update(&self, _state: MprisState) {}
    }
}

pub use imp::MprisHandle;
