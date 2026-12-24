//! Commands for the audio library: music, voiceover and other sound files
//! imported for the audio tracks of projects. They are kept in the output
//! directory, so every project and every client of this server shares them.

use std::path::{Path, PathBuf};

use chrono::{Local, Utc};
use ffmpeg_utils::ImportAudioMode;

use crate::database::audio::AudioRow;
use crate::ffmpeg::runner::TempArtifact;
use crate::handlers::project::{edit_project_timeline, ProjectBrief};
use crate::material::Peaks;
use crate::project::Timeline;
use crate::state::State;
use crate::state_type;

#[cfg(feature = "gui")]
use tauri::State as TauriState;

/// Directory of the library's files, relative to the output directory.
const AUDIO_DIR: &str = "audio";

pub(crate) mod accent;

async fn output_dir(state: &State) -> PathBuf {
    PathBuf::from(&state.config.read().await.output)
}

/// How a file with sound in `codec` is kept:
/// as it is where every web view plays and seeks it exactly, or else as AAC.
/// MP3 is encoded again too, as players only guess where to seek in one with a
/// variable bit rate, and the preview would not play what the export does.
/// WAV of other samples than 16-bit, which web views may not play, becomes
/// 16-bit, as the export mixes it.
fn kept_as(extension: &str, codec: &str) -> ImportAudioMode {
    match (extension, codec) {
        ("wav", "pcm_s16le") => ImportAudioMode::CopyWav,
        ("wav", codec) if codec.starts_with("pcm_") => ImportAudioMode::Pcm16Wav,
        ("flac", "flac") => ImportAudioMode::CopyFlac,
        (_, "aac") => ImportAudioMode::CopyAacM4a,
        _ => ImportAudioMode::Aac256M4a,
    }
}

/// The name a file is listed by: `name`, or else that of the file.
fn display_name(name: Option<&str>, path: &Path) -> String {
    name.map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            path.file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .unwrap_or_default()
        })
}

/// Write only the first sound of `source`, with the library's format policy.
async fn write_sound(source: &Path, target: &Path, mode: ImportAudioMode) -> Result<(), String> {
    ffmpeg_utils::import_audio(source, target, mode)
        .await
        .map_err(|error| format!("转换声音文件失败: {error}"))
}

/// The audio library, the latest import first.
#[cfg_attr(feature = "gui", tauri::command)]
pub async fn get_audio_files(state: state_type!()) -> Result<Vec<AudioRow>, String> {
    Ok(state.db.get_audio_files().await?)
}

/// Import the sound of the file at `file_path` into the audio library, listed
/// as `name` or else by the file's name.
#[cfg_attr(feature = "gui", tauri::command)]
pub async fn import_audio_file(
    state: state_type!(),
    file_path: String,
    name: Option<String>,
) -> Result<AudioRow, String> {
    let source = PathBuf::from(&file_path);
    if !source.is_file() {
        return Err("找不到要导入的文件".to_string());
    }
    let metadata = ffmpeg_utils::extract_video_metadata(&source).await?;
    if metadata.audio_codec.is_empty() {
        return Err("这个文件里没有声音".to_string());
    }
    let extension = source
        .extension()
        .map(|extension| extension.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let mode = kept_as(&extension, &metadata.audio_codec);
    let extension = mode.extension();
    let file = format!(
        "{AUDIO_DIR}/{}-{}.{extension}",
        Utc::now().timestamp_millis(),
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    );
    let _operation = crate::material::output_operation().await;
    let target = output_dir(&state).await.join(&file);
    if let Some(parent) = target.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| e.to_string())?;
    }
    let guard = TempArtifact::new(&target);
    write_sound(&source, &target, mode).await?;
    // Without the pictures some files carry, the container's length is the
    // sound's.
    let duration = ffmpeg_utils::extract_video_metadata(&target)
        .await?
        .duration;
    if duration <= 0.0 {
        return Err("无法读取声音的时长".to_string());
    }
    let size = tokio::fs::metadata(&target)
        .await
        .map_or(0, |metadata| metadata.len());
    let audio = state
        .db
        .add_audio_file(&AudioRow {
            id: 0,
            name: display_name(name.as_deref(), &source),
            file,
            duration,
            size: i64::try_from(size).unwrap_or(i64::MAX),
            created_at: Local::now().to_rfc3339(),
        })
        .await?;
    guard.keep();
    Ok(audio)
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn rename_audio_file(state: state_type!(), id: i64, name: String) -> Result<(), String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("名称不能为空".to_string());
    }
    Ok(state.db.rename_audio_file(id, name).await?)
}

/// Projects whose audio tracks play the file.
async fn projects_using(state: &State, id: i64) -> Result<Vec<ProjectBrief>, String> {
    Ok(state
        .db
        .get_projects()
        .await?
        .into_iter()
        .filter(|project| Timeline::parse(&project.timeline).is_ok_and(|t| t.uses_audio(id)))
        .map(|project| ProjectBrief {
            id: project.id,
            title: project.title,
        })
        .collect())
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn get_audio_usage(state: state_type!(), id: i64) -> Result<Vec<ProjectBrief>, String> {
    projects_using(&state, id).await
}

// Both deletion policies must check the stored path before changing any timeline or row.
fn audio_delete_path(output: &Path, file: &str) -> Result<PathBuf, String> {
    if !file.split_once('/').is_some_and(|(dir, name)| {
        dir == AUDIO_DIR && crate::archive_storage::validate_component(name).is_ok()
    }) {
        return Err("Invalid audio library filename".into());
    }
    super::migrate::check_directory(output, Path::new(AUDIO_DIR))
        .map_err(|_| "Invalid audio library directory")?;
    Ok(output.join(file))
}

/// Delete a file of the library, with the audio items playing it.
#[cfg_attr(feature = "gui", tauri::command)]
pub async fn delete_audio_file(state: state_type!(), id: i64) -> Result<(), String> {
    let _operation = crate::material::output_operation().await;
    let audio = state.db.get_audio_file(id).await?;
    let path = audio_delete_path(&output_dir(&state).await, &audio.file)?;
    for project in projects_using(&state, id).await? {
        edit_project_timeline(&state.db, project.id, |timeline| timeline.remove_audio(id)).await?;
    }
    state.db.delete_audio_file(id).await?;
    remove_audio_assets(&path).await;
    Ok(())
}

/// Unlike explicit deletion in the editor, tool calls never cascade into projects.
pub(crate) async fn delete_unused_audio_file(state: &State, id: i64) -> Result<(), String> {
    let _operation = crate::material::output_operation().await;
    let audio = state.db.get_audio_file(id).await?;
    let path = audio_delete_path(&output_dir(state).await, &audio.file)?;
    state.db.delete_unused_audio_file(&audio).await?;
    remove_audio_assets(&path).await;
    Ok(())
}

async fn remove_audio_assets(path: &Path) {
    for file in [path.to_path_buf(), crate::material::peaks_path(path)] {
        if let Err(e) = tokio::fs::remove_file(&file).await {
            if e.kind() != std::io::ErrorKind::NotFound {
                log::warn!("删除声音文件失败: {} - {e}", file.display());
            }
        }
    }
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn get_audio_peaks(state: state_type!(), id: i64) -> Result<Peaks, String> {
    let audio = state.db.get_audio_file(id).await?;
    let _operation = crate::material::output_operation().await;
    crate::material::peaks(&output_dir(&state).await.join(&audio.file)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_that_play_and_seek_everywhere_are_kept_and_others_encoded() {
        assert_eq!(kept_as("wav", "pcm_s16le"), ImportAudioMode::CopyWav);
        for codec in ["pcm_f32le", "pcm_s24le", "pcm_alaw", "pcm_mulaw"] {
            assert_eq!(kept_as("wav", codec), ImportAudioMode::Pcm16Wav, "{codec}");
        }
        assert_eq!(kept_as("flac", "flac"), ImportAudioMode::CopyFlac);
        assert_eq!(kept_as("aac", "aac"), ImportAudioMode::CopyAacM4a);
        assert_eq!(kept_as("m4a", "aac").extension(), "m4a");
        for (extension, codec) in [
            ("mp3", "mp3"),
            ("ogg", "vorbis"),
            ("m4a", "alac"),
            ("wav", "mp3"),
        ] {
            assert_eq!(
                kept_as(extension, codec),
                ImportAudioMode::Aac256M4a,
                "{extension} {codec}"
            );
        }
    }

    #[test]
    fn files_are_listed_by_the_name_given_or_their_own() {
        let path = Path::new("/music/片头曲.mp3");
        assert_eq!(display_name(Some(" BGM "), path), "BGM");
        assert_eq!(display_name(Some("  "), path), "片头曲");
        assert_eq!(display_name(None, path), "片头曲");
    }

    #[test]
    fn deletion_accepts_only_a_single_library_filename_even_if_the_file_is_missing() {
        let root = tempfile::tempdir().unwrap();
        let file = "audio/片头.01.wav";
        assert_eq!(
            audio_delete_path(root.path(), file).unwrap(),
            root.path().join(file)
        );
        for invalid in [
            "track.wav",
            "other/track.wav",
            "audio/",
            "audio/../track.wav",
            "audio/sub/track.wav",
            "audio/..\\track.wav",
            "/audio/track.wav",
        ] {
            assert!(
                audio_delete_path(root.path(), invalid).is_err(),
                "{invalid}"
            );
        }
    }

    #[cfg(all(unix, feature = "headless"))]
    #[tokio::test]
    async fn editor_checks_the_library_before_removing_project_items_and_files() {
        use std::fs;

        let root = tempfile::tempdir().unwrap();
        let state = crate::state::test_state(root.path()).await;
        let output = output_dir(&state).await;
        let library = output.join(AUDIO_DIR);
        let other = root.path().join("other");
        fs::create_dir_all(&output).unwrap();
        fs::create_dir(&other).unwrap();
        fs::write(other.join("music.wav"), "sound").unwrap();
        fs::write(other.join("music.peaks.json"), "peaks").unwrap();
        std::os::unix::fs::symlink(&other, &library).unwrap();
        let audio = state
            .db
            .add_audio_file(&AudioRow {
                id: 0,
                name: "music".into(),
                file: "audio/music.wav".into(),
                duration: 1.0,
                size: 5,
                created_at: String::new(),
            })
            .await
            .unwrap();
        let timeline = serde_json::json!({"audio_tracks":[{"id":"t","items":[
            {"id":"a","clip_id":"c","start":0,"duration":1,"kind":"file","audio_id":audio.id}
        ]}]});
        let project = state
            .db
            .add_project(&crate::database::project::ProjectRow {
                id: 0,
                room_id: "123".into(),
                platform: "bilibili".into(),
                title: "project".into(),
                timeline: timeline.to_string(),
                note: String::new(),
                cover: String::new(),
                profile: String::new(),
                status: 0,
                bvid: String::new(),
                created_at: String::new(),
                updated_at: String::new(),
            })
            .await
            .unwrap();

        assert_eq!(projects_using(&state, audio.id).await.unwrap().len(), 1);
        assert_eq!(
            delete_audio_file(state.clone(), audio.id)
                .await
                .unwrap_err(),
            "Invalid audio library directory"
        );
        assert!(state.db.get_audio_file(audio.id).await.is_ok());
        assert_eq!(
            state.db.get_project(project.id).await.unwrap().timeline,
            project.timeline
        );
        assert_eq!(fs::read(other.join("music.wav")).unwrap(), b"sound");
        assert_eq!(fs::read(other.join("music.peaks.json")).unwrap(), b"peaks");

        fs::remove_file(&library).unwrap();
        fs::rename(other, &library).unwrap();
        delete_audio_file(state.clone(), audio.id).await.unwrap();
        assert!(state.db.get_audio_file(audio.id).await.is_err());
        let saved = state.db.get_project(project.id).await.unwrap();
        assert!(!Timeline::parse(&saved.timeline)
            .unwrap()
            .uses_audio(audio.id));
        assert_eq!(library.read_dir().unwrap().count(), 0);
    }

    #[tokio::test]
    async fn native_library_import_keeps_pcm_and_writes_aac_without_a_cli() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("音乐 样本.wav");
        let mut writer = hound::WavWriter::create(
            &source,
            hound::WavSpec {
                channels: 2,
                sample_rate: 44_100,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .unwrap();
        let samples: Vec<_> = (0..88_226)
            .map(|index| (12_000.0 * (index as f64 * 0.031).sin()) as i16)
            .collect();
        for sample in &samples {
            writer.write_sample(*sample).unwrap();
        }
        writer.finalize().unwrap();
        let copy = directory.path().join("copy.wav");
        write_sound(&source, &copy, kept_as("wav", "pcm_s16le"))
            .await
            .unwrap();
        let reader = hound::WavReader::open(&copy).unwrap();
        assert_eq!(
            (reader.spec().sample_rate, reader.spec().channels),
            (44_100, 2)
        );
        assert_eq!(
            reader
                .into_samples::<i16>()
                .collect::<Result<Vec<_>, _>>()
                .unwrap(),
            samples
        );
        let output = directory.path().join("encoded.m4a");
        write_sound(&source, &output, ImportAudioMode::Aac256M4a)
            .await
            .unwrap();
        let metadata = ffmpeg_utils::extract_video_metadata(&output).await.unwrap();
        assert_eq!(metadata.audio_codec, "aac");
        assert!(metadata.duration > 0.0);
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 3);
    }

    #[tokio::test]
    async fn native_library_import_failures_keep_the_previous_sound() {
        let directory = tempfile::tempdir().unwrap();
        let output = directory.path().join("kept.m4a");
        std::fs::write(&output, b"previous sound").unwrap();
        let video = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/video/test.mp4");
        for input in [&video, &directory.path().join("missing.wav")] {
            assert!(write_sound(input, &output, ImportAudioMode::Aac256M4a)
                .await
                .unwrap_err()
                .starts_with("转换声音文件失败: "));
            assert_eq!(std::fs::read(&output).unwrap(), b"previous sound");
            assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
        }
    }
}
