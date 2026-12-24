//! Combine the material index and its visual evidence in one bounded tool
//! response. One thumbnail sheet, in the same order as `sample_seconds`.
use super::*;

pub(crate) async fn inspect_material_story(state: &State, video_id: i64) -> Result<Value, String> {
    let mut index =
        crate::handlers::project::material_story::index_material(state, video_id).await?;
    let times: Vec<f64> = serde_json::from_value(index["sample_seconds"].clone())
        .map_err(|_| "Missing story sample times")?;
    if !(1..=12).contains(&times.len()) {
        return Err("Expected 1–12 story samples".into());
    }
    // A decoder failure should not discard usable saved dialogue. Never
    // claim that a proposed sample was actually inspected on this path.
    let mut parts = Vec::new();
    match tokio::time::timeout(Duration::from_secs(30), sample(state, video_id, &times)).await {
        Ok(Ok((sheet, layout, jpeg))) => {
            index["sheet"] = sheet;
            index["layout"] = layout;
            parts
                .push(json!({"type":"image","mimeType":"image/jpeg","data":STANDARD.encode(jpeg)}));
        }
        _ => {
            index["visual_warning"] = json!("No contact sheet available. These are metadata clues only; verify on selected local frames.");
        }
    }
    Ok(json!({"response":index,"parts":parts}))
}

async fn sample(state: &State, id: i64, times: &[f64]) -> Result<(Value, Value, Vec<u8>), String> {
    static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
    let slot = SLOTS.acquire().await.map_err(|e| e.to_string())?;
    let operation = crate::material::output_operation().await;
    let output = output_dir(state).await;
    let mut sources = HashMap::new();
    load_source(state, &output, &mut sources, id).await?;
    let source = &sources[&id];
    let layout = Layout::new(source.probe.display_dimensions, true);
    let mut frames = Vec::with_capacity(times.len());
    for chunk in times.chunks(10) {
        let samples = ffmpeg_utils::extract_local_jpeg_previews(
            &source.path,
            chunk,
            Some(4),
            layout.max_edge,
        )
        .await?;
        if samples.len() != chunk.len() {
            return Err("Incomplete story samples".into());
        }
        frames.extend(chunk.iter().copied().zip(samples));
    }
    drop(operation);
    tokio::task::spawn_blocking(move || {
        let _slot = slot;
        let (w, h) = layout.size;
        let (columns, rows) = layout.grid(frames.len());
        let mut sheet = PreviewFrame::new((columns * w, rows * h), None)?;
        let mut samples = composition::Samples::default();
        let mut dark = Vec::new();
        for (index, (time, bytes)) in frames.into_iter().enumerate() {
            let mut picture = PreviewFrame::new(layout.size, Some(&bytes))?;
            let grid = composition::Grid::measure(layout.size, &picture.luma()?);
            if grid.dark_center {
                dark.push(time);
            }
            samples.add(time, grid);
            let i = index as u32;
            sheet.tile(picture, ((i % columns) * w, (i / columns) * h));
        }
        let jpeg = sheet.jpeg()?;
        if jpeg.len() > 1024 * 1024 {
            return Err("Story sheet exceeds 1 MiB".into());
        }
        Ok((
            json!({"columns":columns,"rows":rows,"order":"sample_seconds, row-major",
            "tile_width":w,"tile_height":h,"dark_center_seconds":dark}),
            samples.advice(),
            jpeg,
        ))
    })
    .await
    .map_err(|e| e.to_string())?
}
