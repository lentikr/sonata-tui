use async_trait::async_trait;

use crate::error::Result;
use crate::models::{
    Album, LyricLine, PageRequest, PagedResult, Playlist, ProviderId, QrPollResult, QrSession,
    Quality, SearchItem, SearchKind, StreamInfo, Track,
};

#[async_trait]
pub trait MusicProvider: Send + Sync {
    fn id(&self) -> ProviderId;

    fn name(&self) -> &'static str {
        self.id().display_name()
    }

    async fn search(
        &self,
        kind: SearchKind,
        query: &str,
        page: PageRequest,
    ) -> Result<PagedResult<SearchItem>>;

    async fn charts(&self) -> Result<Vec<Playlist>>;

    async fn recommended_playlists(&self) -> Result<Vec<Playlist>> {
        Ok(Vec::new())
    }

    async fn daily_recommend_songs(&self) -> Result<Vec<Track>> {
        Err(crate::error::SonataError::AuthRequired("请先按 L 登录查看".into()))
    }

    async fn personal_fm(&self) -> Result<Vec<Track>> {
        Err(crate::error::SonataError::AuthRequired("请先按 L 登录查看".into()))
    }

    async fn user_playlists(&self) -> Result<Vec<Playlist>>;

    async fn playlist_tracks(&self, id: &str, page: PageRequest) -> Result<PagedResult<Track>>;

    async fn artist_albums(&self, id: &str, page: PageRequest) -> Result<PagedResult<Album>>;

    async fn album_tracks(&self, id: &str) -> Result<Vec<Track>>;

    async fn resolve_stream(&self, track: &Track) -> Result<StreamInfo>;

    async fn resolve_stream_with_quality(
        &self,
        track: &Track,
        _quality: Quality,
    ) -> Result<StreamInfo> {
        self.resolve_stream(track).await
    }

    async fn lyrics(&self, track: &Track) -> Result<Vec<LyricLine>>;

    async fn qr_start(&self) -> Result<QrSession>;

    async fn qr_poll(&self, key: &str) -> Result<QrPollResult>;

    async fn favorite(&self, track: &Track, liked: bool) -> Result<()>;

    async fn create_playlist(&self, name: &str) -> Result<Playlist>;

    async fn delete_playlist(&self, playlist_id: &str) -> Result<()>;

    async fn add_to_playlist(&self, playlist_id: &str, track: &Track) -> Result<()>;

    async fn remove_from_playlist(&self, playlist_id: &str, track: &Track) -> Result<()>;

    async fn rename_playlist(&self, playlist_id: &str, new_name: &str) -> Result<()>;
}
