//! Prepare the inputs normally supplied by the editor. Never save an editor
//! timeline or accept a target, document, or asset from the tool caller.
use super::*;
use crate::handlers::sticker::{is_sticker_name, MAX_STICKER_BYTES, STICKER_DIR};
use native_overlay::cover::Element;
use std::collections::HashSet;
use std::io::Read;

/// Like output migration, allow a configured root alias but no links below it.
pub(super) fn check_file(output: &Path, path: &Path) -> Result<(), String> {
    let relative = path
        .strip_prefix(output)
        .map_err(|_| "文件不在素材目录内")?;
    output_subdir(output, relative.parent().unwrap_or(Path::new("")), false)
        .map_err(|e| format!("无法访问素材目录: {e}"))?;
    if !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
        return Err(format!(
            "找不到普通文件 {}，请检查素材目录",
            relative.display()
        ));
    }
    Ok(())
}

pub(super) fn local_path(output: &Path, key: &str) -> Result<PathBuf, String> {
    recording_storage::validate_key(key).map_err(|_| "素材文件路径无效")?;
    let path = output.join(key);
    check_file(output, &path)?;
    Ok(path)
}

async fn probe(output: &Path, key: &str) -> Result<ffmpeg_utils::MediaProbe, String> {
    let path = local_path(output, key)?;
    ffmpeg_utils::probe_local_media_details(&path)
        .await
        .map_err(|e| format!("无法读取本地素材 {key}，请检查文件或从编辑器导出: {e}"))
}

// Resolve built-ins in the binary, never by joining a tool-supplied ID to
// a filesystem path. Only trusted bundled artwork reaches the SVG parser.
static STICKERS: include_dir::Dir<'_> =
    include_dir::include_dir!("$CARGO_MANIFEST_DIR/../public/stickers");

pub(super) fn builtin_png(id: &str) -> Result<Vec<u8>, String> {
    use resvg::{tiny_skia, usvg};
    let svg = STICKERS
        .get_file(format!("{id}.svg"))
        .ok_or("未知的内置贴纸")?;
    let tree = usvg::Tree::from_data(svg.contents(), &usvg::Options::default())
        .map_err(|e| format!("内置贴纸损坏: {e}"))?;
    // Match the webview's intrinsic raster resolution. Editorial art can
    // cover half of the frame, unlike a small reaction emoji.
    let side = if id.starts_with("art-") { 1024 } else { 512 };
    let mut pixmap = tiny_skia::Pixmap::new(side, side).ok_or("无法分配贴纸画布")?;
    let size = tree.size();
    let scale =
        tiny_skia::Transform::from_scale(side as f32 / size.width(), side as f32 / size.height());
    resvg::render(&tree, scale, &mut pixmap.as_mut());
    pixmap.encode_png().map_err(|e| e.to_string())
}

pub(super) fn sticker_png(output: &Path, src: &str) -> Result<Vec<u8>, String> {
    if let Some(id) = src.strip_prefix("builtin:") {
        return builtin_png(id);
    }
    let id = src
        .strip_prefix("custom:")
        .filter(|id| is_sticker_name(id))
        .ok_or("只支持从贴纸库导入的 PNG 贴纸")?;
    let path = output.join(STICKER_DIR).join(id);
    check_file(output, &path)?;
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| {
            file.take(MAX_STICKER_BYTES as u64 + 1)
                .read_to_end(&mut bytes)
        })
        .map_err(|e| format!("读取贴纸失败: {e}"))?;
    if bytes.len() > MAX_STICKER_BYTES {
        return Err("贴纸图片不能超过 8 MB".into());
    }
    Ok(bytes)
}

pub(super) fn artwork(overlay: &crate::project::Overlay) -> Result<Option<Element>, String> {
    let (kind, raw) = match &overlay.content {
        OverlayContent::Video(_) => return Ok(None),
        // Synthesized by the renderer for both editor and headless exports.
        OverlayContent::Sticker { .. } if overlay.is_effect() || overlay.is_motion() => {
            return Ok(None)
        }
        OverlayContent::Text { element } => ("text", element),
        OverlayContent::Sticker { element } => ("sticker", element),
    };
    if raw["kind"] != kind {
        return Err(format!("图层 {} 的类型错误", overlay.id));
    }
    let element: Element = serde_json::from_value(raw.clone()).map_err(|e| e.to_string())?;
    // The editor owns this JSON. Reject new effects that our model would
    // otherwise silently ignore when deserializing.
    let supported = serde_json::to_value(&element).map_err(|e| e.to_string())?;
    let fields = raw.as_object().ok_or("图层数据无效")?;
    if let Some(key) = fields.keys().find(|k| supported.get(k.as_str()).is_none()) {
        return Err(format!("图层 {} 不支持属性 {key}", overlay.id));
    }
    Ok(Some(element))
}

fn overlay_images(timeline: &Timeline, output: &Path) -> Result<Vec<OverlayImage>, String> {
    let mut images = Vec::new();
    let mut ids = HashSet::new();
    let mut bytes = 0;
    for placed in timeline.placed_overlays() {
        let overlay = placed.overlay;
        let Some(element) = artwork(overlay)? else {
            continue;
        };
        if !ids.insert(&overlay.id) {
            return Err(format!("图层 {} 的编号重复", overlay.id));
        }
        let image = element
            .render_overlay(|src| sticker_png(output, src))
            .map_err(|e| format!("图层 {}: {e}", overlay.id))?;
        bytes += image.image.len();
        if bytes > 64 * 1024 * 1024 {
            return Err("图层图片合计过大，请减少文字或贴纸".into());
        }
        images.push(OverlayImage {
            id: overlay.id.clone(),
            image: image.image,
            x: image.x,
            y: image.y,
        });
    }
    Ok(images)
}

/// Read sidecars once, including for repeated clips. Don't let a queued
/// snapshot fetch remote image danmaku or silently substitute fallback text.
async fn saved_danmus(
    timeline: &Timeline,
    materials: &HashMap<i64, VideoRow>,
    output: &Path,
    fps: f64,
) -> Result<Vec<DanmuEntry>, String> {
    if !timeline.danmu {
        return Ok(Vec::new());
    }
    let mut by_material = HashMap::<_, Vec<DanmuEntry>>::new();
    for clip in &timeline.clips {
        if let Entry::Vacant(entry) = by_material.entry(clip.material_id) {
            let path =
                crate::material::danmu_path(&output.join(&materials[&clip.material_id].file));
            if path
                .symlink_metadata()
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            {
                entry.insert(Vec::new());
                continue;
            }
            check_file(output, &path)?;
            let bytes = tokio::fs::read(path)
                .await
                .map_err(|e| format!("读取素材弹幕失败: {e}"))?;
            entry.insert(serde_json::from_slice(&bytes).map_err(|e| format!("素材弹幕损坏: {e}"))?);
        }
    }
    let danmus = timeline.map_danmus(fps, |id| by_material.get(&id).map(Vec::as_slice));
    if danmus
        .iter()
        .any(|d| d.is_danmu() && d.emoji_content.is_some())
    {
        return Err("图片弹幕需要网络资源，请从编辑器导出或关闭弹幕压制".into());
    }
    Ok(danmus)
}

/// Placement intentionally ignores trimmed items. Reject broken anchors first
/// so malformed layers can't be mistaken for hidden ones.
pub(super) fn check_structure(timeline: &Timeline) -> Result<(), String> {
    if timeline.version != crate::project::TIMELINE_VERSION {
        return Err("不支持此时间轴版本，请使用对应版本的编辑器导出".into());
    }
    let anchors: HashSet<_> = timeline.clips.iter().map(|c| &c.id).collect();
    if anchors.len() != timeline.clips.len()
        || timeline
            .subtitles
            .iter()
            .any(|s| !anchors.contains(&s.clip_id) || s.end <= s.start)
        || timeline
            .tracks
            .iter()
            .flat_map(|track| &track.items)
            .any(|o| !anchors.contains(&o.clip_id) || o.duration <= 0.)
        || timeline
            .audio_tracks
            .iter()
            .flat_map(|track| &track.items)
            .any(|a| !anchors.contains(&a.clip_id) || a.duration <= 0.)
    {
        return Err("片段编号重复、图层时长无效或缺少锚点，请在编辑器检查时间轴".into());
    }
    // Reject impossible lengths before space estimates and frame counts.
    if timeline.duration() > u32::MAX as f64 {
        return Err("切片时长超出范围，请在编辑器检查时间轴".into());
    }
    Ok(())
}

pub(crate) async fn export_saved_project(state: &State, id: i64) -> Result<ExportStarted, String> {
    let _operation = crate::material::output_operation().await;
    let project = state
        .db
        .get_project(id)
        .await
        .map_err(|_| format!("Project {id} not found"))?;
    let timeline = Timeline::parse(&project.timeline)?;
    check_structure(&timeline)?;
    let output = output_dir(state).await;
    let mut materials = HashMap::new();
    let mut rates = Vec::new();
    let main: HashSet<_> = timeline.clips.iter().map(|clip| clip.material_id).collect();
    let sounds: HashSet<_> = timeline
        .placed_audio()
        .iter()
        .filter_map(|p| p.item.material_id())
        .collect();
    for id in timeline.material_ids() {
        let mut material = state
            .db
            .get_video(id)
            .await
            .map_err(|_| format!("素材 {id} 不存在"))?;
        let source = probe(&output, &material.file).await?;
        let metadata = &source.metadata;
        if metadata.width == 0 || metadata.height == 0 {
            return Err(format!("素材 {id} 没有可用的视频画面"));
        }
        if sounds.contains(&id) && metadata.audio_codec.is_empty() {
            return Err(format!("音频轨上的素材 {id} 没有声音"));
        }
        if main.contains(&id) {
            rates.push(metadata.fps);
        }
        if source.playback_duration() > 0. {
            material.duration = source.playback_duration();
        }
        materials.insert(id, material);
    }
    let audio = audio_by_id(state, &timeline.audio_ids()).await;
    for sound in audio.values() {
        if probe(&output, &sound.file)
            .await?
            .metadata
            .audio_codec
            .is_empty()
        {
            return Err(format!("音频轨上的文件 {} 没有声音", sound.id));
        }
    }
    validate_timeline(&timeline, &materials, &audio)?;
    let fps = project_frame_rate(rates, timeline.danmu);
    timeline.validate_keyframes(fps)?;
    let danmus = saved_danmus(&timeline, &materials, &output, fps).await?;
    let (timeline, subtitle_ass, overlay_images) = tokio::task::spawn_blocking(move || {
        let ass = crate::ffmpeg::project_subtitle_ass(&timeline, fps)
            .map_err(|e| format!("请检查字幕或从编辑器导出: {e}"))?;
        let images = overlay_images(&timeline, &output)
            .map_err(|e| format!("请检查文字或贴纸，或从编辑器导出: {e}"))?;
        Ok::<_, String>((timeline, ass, images))
    })
    .await
    .map_err(|e| e.to_string())??;

    let task_id = uuid::Uuid::new_v4().to_string();
    let download = format!("{}/{task_id}.mp4", web_export_dir(id));
    let path = state.temp_storage.root().join(&download);
    let target = ExportTarget::Managed {
        path: path.clone(),
        download: download.clone(),
    };
    let source = ExportSource {
        task_type: "export_project",
        metadata: json!({ "project_id": id, "title": project.title }),
        title: project.title,
        timeline,
        materials: &materials,
        audio: &audio,
        subtitle_ass,
        overlay_images,
        danmu_options: danmu_options(state).await,
        origin: ExportOrigin::SavedProject { id, fps, danmus },
    };
    let (task, _) = queue_export(state, &task_id, source, target).await?;
    Ok(ExportStarted {
        task,
        path: path.to_string_lossy().into_owned(),
        download: Some(download),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_callouts_leave_the_target_clear_at_every_rotation() {
        let callouts: Vec<serde_json::Value> = serde_json::from_str(include_str!(
            "../../../../src/lib/components/cover/callouts.json"
        ))
        .unwrap();
        for entry in callouts {
            let preset = entry["preset"].as_str().unwrap();
            let png = builtin_png(&format!("callout-{preset}")).unwrap();
            let image = resvg::tiny_skia::Pixmap::decode_png(&png).unwrap();
            let mut ink = 0;
            for (index, pixel) in image.pixels().iter().enumerate() {
                if pixel.alpha() == 0 {
                    continue;
                }
                ink += 1;
                let x = index as i32 % 512 - 256;
                let y = index as i32 / 512 - 256;
                // A clear radius of 1/4 side also covers rise's 36px at size 160.
                assert!(x * x + y * y >= 128 * 128, "{preset} covers the target");
            }
            assert!(ink > 0, "{preset} is empty");
        }
    }

    #[test]
    fn effects_generate_only_native_alpha_planes_not_editor_or_library_images() {
        let mut timeline: Timeline = serde_json::from_value(json!({
            "clips":[{"id":"a","material_id":1,"start":0,"end":2}],
            "tracks":[{"id":"t","items":[{
                "id":"s","kind":"sticker","clip_id":"a","start":0,"duration":1,
                "element":{"kind":"sticker","rotation":0,"flip":false,"src":"effect:spotlight",
                    "x":32,"y":540,"effect":{"width":480,"height":300,"opacity":0.6}}
            }]}]
        }))
        .unwrap();
        assert!(has_overlay_images(&timeline, &HashMap::new()));
        assert!(overlay_images(&timeline, Path::new("no-assets"))
            .unwrap()
            .is_empty());
        let layer = &mut timeline.tracks[0].items[0];
        let png = layer.frame_effect().unwrap().unwrap().png().unwrap();
        let image = resvg::tiny_skia::Pixmap::decode_png(&png).unwrap();
        assert_eq!((image.width(), image.height()), (1920, 1080));
        for (x, y, alpha) in [
            (0, 540, 0),
            (32, 540, 0),
            (280, 540, 153),
            (32, 700, 153),
            (1919, 1079, 153),
        ] {
            assert_eq!(image.pixel(x, y).unwrap().alpha(), alpha);
        }
        let OverlayContent::Sticker { element } = &mut layer.content else {
            unreachable!()
        };
        element["src"] = json!("effect:../../image.svg");
        assert!(layer.frame_effect().is_err());
    }

    #[test]
    fn shapes_use_centered_antialiased_pngs_without_library_assets() {
        let mut timeline: Timeline = serde_json::from_value(json!({
            "clips":[{"id":"a","material_id":1,"start":0,"end":2}],
            "tracks":[{"id":"t","items":[{
                "id":"s","kind":"sticker","clip_id":"a","start":0,"duration":1,
                "element":{"id":1,"kind":"sticker","src":"shape:rect","x":960,"y":540,
                    "rotation":0,"size":900,"aspect":450,"flip":false,
                    "shape":{"fill":"#85E3FF","radius":0}}
            }]}]
        }))
        .unwrap();
        let render = |timeline: &Timeline| {
            let images = overlay_images(timeline, Path::new("no-assets")).unwrap();
            let mut decoded = decode_overlay_images(&images).unwrap();
            assert!(has_overlay_images(timeline, &decoded));
            decoded.remove("s").unwrap()
        };
        assert!(!has_overlay_images(&timeline, &HashMap::new()));
        let line = render(&timeline);
        assert_eq!((line.x, line.y), (508., 537.));
        let png = resvg::tiny_skia::Pixmap::decode_png(&line.png).unwrap();
        assert_eq!((png.width(), png.height()), (904, 6));
        let center = png.pixel(452, 3).unwrap();
        assert_eq!(
            (center.red(), center.green(), center.blue()),
            (133, 227, 255)
        );
        assert_eq!(
            png.pixels().iter().filter(|p| p.alpha() == 255).count(),
            900 * 2
        );
        let hash = timeline.render_hash("");
        timeline.tracks[0].items[0].keyframes =
            serde_json::from_value(json!([{"frame":0},{"frame":12,"dx":100}])).unwrap();
        assert_eq!(line.png, render(&timeline).png);
        assert_ne!(hash, timeline.render_hash(""));
        for src in ["shape:ellipse", "shape:rect", "shape:line"] {
            let OverlayContent::Sticker { element } = &mut timeline.tracks[0].items[0].content
            else {
                unreachable!()
            };
            element["src"] = json!(src);
            element["size"] = json!(120);
            element["aspect"] = json!(2);
            element["shape"]["radius"] = json!(20);
            element["rotation"] = json!(31);
            let rendered = render(&timeline);
            let png = resvg::tiny_skia::Pixmap::decode_png(&rendered.png).unwrap();
            assert!(png.pixels().iter().any(|p| (1..255).contains(&p.alpha())));
        }
    }

    #[test]
    fn saved_layers_make_centered_pngs_from_only_local_stickers() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join(STICKER_DIR);
        std::fs::create_dir(&dir).unwrap();
        let png = include_bytes!("../../ffmpeg/native_overlay/tests/translucent.png");
        std::fs::write(dir.join("1-ab.png"), png).unwrap();
        let mut timeline: Timeline = serde_json::from_value(json!({
            "clips":[{"id":"a","material_id":1,"start":0,"end":3}],
            "tracks":[{"id":"one","items":[
                {"id":"title","clip_id":"a","start":0,"duration":1,"kind":"text",
                 "element":{"kind":"text","id":1,"x":960,"y":180,"rotation":10,
                     "font":"","content":"BSR","fontSize":60,"bold":true,"align":"center",
                     "fill":"#FFFFFF","stroke":"#000000","strokeWidth":0.1,"shadow":true}},
                {"id":"picture","clip_id":"a","start":1,"duration":1,"kind":"sticker",
                 "element":{"kind":"sticker","id":2,"x":5,"y":200,"rotation":0,"size":80,
                     "aspect":2,"flip":true,"src":"custom:1-ab.png"}},
                {"id":"trimmed","clip_id":"a","start":4,"duration":1,"kind":"sticker","element":{}}
            ]}]
        }))
        .unwrap();
        let rendered = overlay_images(&timeline, root.path()).unwrap();
        let decoded = decode_overlay_images(&rendered).unwrap();
        assert_eq!(decoded.len(), 2);
        assert!(decoded["title"].png.len() > 100);
        let image = &decoded["picture"];
        assert_eq!((image.x, image.y), (-37., 178.));
        assert_eq!(&image.png[16..24], &[0, 0, 0, 84, 0, 0, 0, 44]);

        let builtin = sticker_png(root.path(), "builtin:1f600").unwrap();
        let image = resvg::tiny_skia::Pixmap::decode_png(&builtin).unwrap();
        assert_eq!((image.width(), image.height()), (512, 512));
        assert!(image.pixels().iter().any(|pixel| pixel.alpha() != 0));
        for src in [
            "builtin:missing",
            "builtin:../1f600",
            "https://example.org",
            "custom:../1-ab.png",
            "custom:2-ab.png",
        ] {
            assert!(sticker_png(root.path(), src).is_err());
        }
        std::fs::write(dir.join("1-ab.png"), b"not png").unwrap();
        assert!(overlay_images(&timeline, root.path()).is_err());
        timeline.tracks[0].items.truncate(1);
        let OverlayContent::Text { element } = &mut timeline.tracks[0].items[0].content else {
            unreachable!()
        };
        element["effect"] = json!("unknown");
        assert!(overlay_images(&timeline, root.path()).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn reject_linked_stickers_and_directories() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join(STICKER_DIR);
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("1-ab.png"), b"private").unwrap();
        symlink(outside.path(), &dir).unwrap();
        assert!(sticker_png(root.path(), "custom:1-ab.png").is_err());
        std::fs::remove_file(&dir).unwrap();
        std::fs::create_dir(&dir).unwrap();
        symlink(outside.path().join("1-ab.png"), dir.join("1-ab.png")).unwrap();
        assert!(sticker_png(root.path(), "custom:1-ab.png").is_err());
    }
}
