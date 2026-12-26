use super::RelatedPlaylist;
use recorder::platforms::PlatformType;
use std::collections::HashMap;
use std::path::PathBuf;

/// Move each playlist with its local assets. Removing by ID skips missing
/// recordings and keeps only the first request for each recording.
pub(super) fn in_join_order(
    playlists: Vec<RelatedPlaylist>,
    selected_live_ids: Option<Vec<String>>,
) -> Vec<RelatedPlaylist> {
    let Some(ids) = selected_live_ids else {
        return playlists;
    };
    let mut by_id: HashMap<_, _> = playlists
        .into_iter()
        .map(|playlist| (playlist.live_id.clone(), playlist))
        .collect();
    ids.into_iter().filter_map(|id| by_id.remove(&id)).collect()
}

pub(super) fn output_filename(
    output_name: Option<&str>,
    platform: PlatformType,
    room_id: &str,
    parent_id: &str,
    title: &str,
) -> PathBuf {
    if let Some(name) = output_name.map(str::trim).filter(|name| !name.is_empty()) {
        let mut sanitized = sanitize_filename::sanitize(name);
        if !sanitized.to_lowercase().ends_with(".mp4") {
            sanitized.push_str(".mp4");
        }
        return PathBuf::from(sanitized);
    }

    let timestamp = chrono::Local::now().format("%Y%m%d%H%M%S").to_string();
    PathBuf::from(sanitize_filename::sanitize(format!(
        "[full][{platform:?}][{room_id}][{parent_id}][{timestamp}]{title}.mp4"
    )))
}
