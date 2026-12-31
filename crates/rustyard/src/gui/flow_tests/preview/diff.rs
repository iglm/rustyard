use ::image::{DynamicImage, ImageDecoder, Limits, Rgba, RgbaImage, codecs::png::PngDecoder};
use serde_json::{Value, json};
use std::fs::File;
use std::io::{BufReader, BufWriter, Write};
use std::path::Path;

fn baseline(path: &Path, width: u32, height: u32) -> Result<RgbaImage, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let metadata = file.metadata().map_err(|e| e.to_string())?;
    if !metadata.is_file() || metadata.len() > 128 * 1024 * 1024 {
        return Err("expected a PNG file up to 128 MiB".into());
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(5120);
    limits.max_image_height = Some(3200);
    limits.max_alloc = Some(128 * 1024 * 1024);
    let decoder = PngDecoder::with_limits(BufReader::new(file), limits).map_err(|e| e.to_string())?;
    let (w, h) = decoder.dimensions();
    if (w, h) != (width, height) {
        return Err(format!(
            "reference is {w}x{h}, current frame is {width}x{height}. Match --size and --scale"
        ));
    }
    DynamicImage::from_decoder(decoder)
        .map(DynamicImage::into_rgba8)
        .map_err(|e| e.to_string())
}

fn save_png(path: &Path, image: &RgbaImage) -> Result<(), String> {
    let file = File::create_new(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut writer = BufWriter::new(file);
    image
        .write_to(&mut writer, ::image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    writer.flush().map_err(|e| e.to_string())
}

fn compare(reference: &Path, current: &RgbaImage, output: &Path, tolerance: u8) -> Result<Value, String> {
    let (width, height) = current.dimensions();
    let mut overlay = baseline(reference, width, height).map_err(|e| format!("{}: {e}", reference.display()))?;
    let (mut left, mut top, mut right, mut bottom) = (width, height, 0, 0);
    let mut changed = 0u32;
    if overlay.as_raw() != current.as_raw() {
        for ((x, y, old), new) in overlay.enumerate_pixels_mut().zip(current.pixels()) {
            if old.0.iter().zip(new.0).any(|(&a, b)| a.abs_diff(b) > tolerance) {
                changed += 1;
                left = left.min(x);
                top = top.min(y);
                right = right.max(x + 1);
                bottom = bottom.max(y + 1);
                *old = Rgba([255, 42, 114, 255]);
            } else {
                let [r, g, b, _] = new.0.map(|v| v / 8);
                let gray = 20 + r + g + b;
                *old = Rgba([gray, gray, gray, 255]);
            }
        }
    }
    let total = width * height;
    let bounds = (changed > 0).then(|| [left, top, right - left, bottom - top]);
    if changed > 0 {
        save_png(output, &overlay)?;
    }
    Ok(json!({
        "changed_pixels": changed, "total_pixels": total,
        "changed_percent": 100.0 * f64::from(changed) / f64::from(total),
        "bounds": bounds, "png": bounds.map(|_| output)
    }))
}

pub(super) fn report(
    out: &Path,
    names: &[String],
    reference: &Path,
    tolerance: u8,
    fail_on_diff: bool,
) -> Result<(), String> {
    let directory = reference.is_dir();
    let names = if directory {
        let manifest = super::read_json(reference.join("success.json"))?;
        if manifest["frames"] != json!(names) {
            return Err("reference frame list differs".into());
        }
        names
    } else {
        std::slice::from_ref(names.last().ok_or("no frame to compare")?)
    };
    let mut frames = Vec::new();
    let mut changed_frames = 0;
    let mut changed_pixels = 0u64;
    for name in names {
        let filename = format!("{name}.png");
        let source = if directory {
            reference.join(&filename)
        } else {
            reference.to_owned()
        };
        let current = ::image::open(out.join(&filename))
            .map_err(|e| format!("{filename}: {e}"))?
            .into_rgba8();
        let mut frame = compare(&source, &current, &out.join(format!("{name}.diff.png")), tolerance)?;
        frame["name"] = json!(name);
        let pixels = frame["changed_pixels"].as_u64().unwrap();
        changed_frames += usize::from(pixels != 0);
        changed_pixels += pixels;
        frames.push(frame);
    }
    let path = out.join("diff.json");
    super::write_json(
        path.clone(),
        &json!({
            "reference":reference, "tolerance":tolerance, "compared_frames":frames.len(),
            "changed_frames":changed_frames, "changed_pixels":changed_pixels, "frames":frames
        }),
    )?;
    let summary = format!(
        "{changed_frames} of {} frames changed, {changed_pixels} pixels. See {}",
        names.len(),
        path.display()
    );
    println!("{summary}");
    if fail_on_diff && changed_frames != 0 {
        return Err(summary);
    }
    Ok(())
}

#[test]
fn only_channels_beyond_tolerance_are_highlighted() {
    let dir = std::env::temp_dir().join(format!("rustyard-diff-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let home = super::super::Home(dir);
    let reference = home.0.join("original.png");
    let output = home.0.join("changes.png");
    let mut current = RgbaImage::from_pixel(4, 2, Rgba([0, 0, 0, 255]));
    save_png(&reference, &current).unwrap();
    let original = std::fs::read(&reference).unwrap();
    current.put_pixel(0, 0, Rgba([3, 3, 3, 252]));
    let clean = compare(&reference, &current, &output, 3).unwrap();
    assert_eq!(clean["changed_pixels"], 0);
    assert!(clean["bounds"].is_null() && clean["png"].is_null() && !output.exists());

    current.put_pixel(1, 0, Rgba([0, 0, 0, 251]));
    current.put_pixel(3, 1, Rgba([4, 0, 0, 255]));
    let diff = compare(&reference, &current, &output, 3).unwrap();
    assert_eq!(diff["changed_pixels"], 2);
    assert_eq!(diff["total_pixels"], 8);
    assert_eq!(diff["changed_percent"], 25.0);
    assert_eq!(diff["bounds"], json!([1, 0, 3, 2]));
    assert_eq!(diff["png"], json!(output));
    let marked = baseline(&output, 4, 2).unwrap();
    assert_eq!(marked[(1, 0)], marked[(3, 1)]);
    assert_ne!(marked[(1, 0)], marked[(0, 0)]);
    assert!(compare(&reference, &current, &reference, 0).is_err());
    assert_eq!(std::fs::read(&reference).unwrap(), original);
    assert!(baseline(&reference, 8, 4).unwrap_err().contains("4x2"));
    let invalid = home.0.join("invalid.png");
    std::fs::write(&invalid, b"not a PNG").unwrap();
    assert!(baseline(&invalid, 4, 2).is_err());
}

#[test]
fn reports_all_frames_before_failing_and_uses_only_the_last_for_a_png() {
    let dir = std::env::temp_dir().join(format!("rustyard-diff-run-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let home = super::super::Home(dir);
    let reference = home.0.join("reference");
    std::fs::create_dir(&reference).unwrap();
    let names = ["first".to_string(), "last".to_string()];
    let before = RgbaImage::new(1, 1);
    let after = RgbaImage::from_pixel(1, 1, Rgba([0, 0, 0, 255]));
    for name in &names {
        save_png(&reference.join(format!("{name}.png")), &before).unwrap();
    }
    save_png(&home.0.join("first.png"), &after).unwrap();
    save_png(&home.0.join("last.png"), &before).unwrap();
    super::write_json(reference.join("success.json"), &json!({"frames":names})).unwrap();
    let run = |frames: &[String], path: &Path| report(&home.0, frames, path, 0, true);
    assert!(run(&names[..1], &reference).unwrap_err().contains("frame list"));
    assert!(run(&names, &reference).unwrap_err().contains("1 of 2"));
    let result = || super::read_json(home.0.join("diff.json")).unwrap();
    assert_eq!(result()["frames"][1]["changed_pixels"], 0);
    assert!(home.0.join("first.diff.png").is_file());
    run(&names, &reference.join("last.png")).unwrap();
    assert_eq!(result()["compared_frames"], 1);
    assert_eq!(result()["frames"][0]["name"], "last");
    assert_eq!(result()["changed_frames"], 0);
}
