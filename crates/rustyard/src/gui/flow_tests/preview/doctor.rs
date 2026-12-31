use ::image::{Rgba, RgbaImage};
use iced::Rectangle;
use serde_json::{Value, json};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

#[derive(Default)]
pub(super) struct Report {
    frames: Vec<Value>,
    issues: usize,
}

fn rect(value: &Value) -> Rectangle {
    let [x, y, width, height]: [f32; 4] = serde_json::from_value(value.clone()).expect("preview rectangle");
    Rectangle { x, y, width, height }
}

fn outside(bounds: Rectangle, visible: Rectangle, size: [f32; 2], scrolls: &[Value]) -> bool {
    let mut horizontal = bounds.x < -0.5 || bounds.x + bounds.width > size[0] + 0.5;
    let mut vertical = bounds.y < -0.5 || bounds.y + bounds.height > size[1] + 0.5;
    for scroll in scrolls {
        if !horizontal && !vertical {
            break;
        }
        let clip = rect(&scroll["visible"]);
        if visible.is_within(&clip.expand(0.5)) {
            let [w, h]: [f32; 2] = serde_json::from_value(scroll["content"].clone()).expect("preview content size");
            let viewport = rect(&scroll["bounds"]);
            horizontal &= w <= viewport.width + 0.5;
            vertical &= h <= viewport.height + 0.5;
        }
    }
    horizontal || vertical
}

fn findings(data: &Value) -> Vec<Value> {
    let size = serde_json::from_value(data["size"].clone()).expect("preview size");
    let geometry = &data["geometry"];
    let scrolls = geometry["scrolls"].as_array().expect("preview scrolls");
    let mut issues = geometry["warnings"].as_array().expect("preview warnings").clone();
    let mut labels: Vec<(&Value, Rectangle)> = Vec::new();
    for label in geometry["texts"].as_array().expect("preview labels") {
        let text = &label["text"];
        if text.as_str().is_none_or(|s| s.trim().is_empty()) {
            continue;
        }
        let visible = rect(&label["visible"]);
        if outside(rect(&label["bounds"]), visible, size, scrolls) {
            issues.push(
                json!({"kind":"out-of-bounds", "text":text, "bounds":label["bounds"], "visible":label["visible"]}),
            );
        }
        for &(other, previous) in &labels {
            if let Some(hit) = visible.intersection(&previous)
                && hit.width > 1.0
                && hit.height > 1.0
            {
                issues.push(json!({"kind":"text-overlap", "text":text, "other":other,
                    "bounds":[hit.x, hit.y, hit.width, hit.height]}));
            }
        }
        labels.push((text, visible));
    }
    issues
}

fn mark(image: &mut RgbaImage, issue: &Value, scale: f32) {
    let color = match issue["kind"].as_str() {
        Some("text-overlap") => Rgba([255, 40, 100, 255]),
        Some("out-of-bounds") => Rgba([0, 174, 255, 255]),
        _ => Rgba([255, 152, 0, 255]),
    };
    let b = rect(&issue["bounds"]).expand(3.0);
    let left = (b.x * scale).floor() as u32;
    let top = (b.y * scale).floor() as u32;
    let right = (((b.x + b.width) * scale).ceil() as u32).min(image.width());
    let bottom = (((b.y + b.height) * scale).ceil() as u32).min(image.height());
    let stroke = (2.0 * scale).round() as u32;
    for y in top..bottom {
        for x in left..right {
            if (x - left).min(right - x - 1).min(y - top).min(bottom - y - 1) < stroke {
                image.put_pixel(x, y, color);
            }
        }
    }
}

impl Report {
    pub(super) fn record(&mut self, out: &Path, name: &str, data: &Value, mut image: RgbaImage) -> Result<(), String> {
        let issues = findings(data);
        let mut png = None;
        if !issues.is_empty() {
            let scale = data["scale"].as_f64().ok_or("missing preview scale")? as f32;
            for issue in &issues {
                mark(&mut image, issue, scale);
            }
            let output = out.join(format!("{name}.doctor.png"));
            let mut file = BufWriter::new(File::create_new(&output).map_err(|e| format!("{}: {e}", output.display()))?);
            image
                .write_to(&mut file, ::image::ImageFormat::Png)
                .map_err(|e| e.to_string())?;
            file.flush().map_err(|e| e.to_string())?;
            png = Some(output);
        }
        self.issues += issues.len();
        self.frames.push(json!({"name":name, "issues":issues, "png":png}));
        Ok(())
    }

    pub(super) fn finish(&self, out: &Path, fail_on_issues: bool) -> Result<(), String> {
        let path = out.join("doctor.json");
        super::write_json(path.clone(), &json!({"issues":self.issues,"frames":self.frames}))?;
        println!(
            "Layout Doctor: {} issues in {} frames. See {}",
            self.issues,
            self.frames.len(),
            path.display()
        );
        if fail_on_issues && self.issues > 0 {
            return Err(format!("{} layout issues. See {}", self.issues, path.display()));
        }
        Ok(())
    }
}

#[test]
fn strict_mode_requires_a_layout_check() {
    use super::{Options, Parser};
    assert!(Options::try_parse_from(["gui-preview", "--fail-on-issues"]).is_err());
    let opts = Options::try_parse_from(["gui-preview", "--doctor", "--fail-on-issues"]).unwrap();
    assert!(opts.doctor && opts.fail_on_issues);
}

#[test]
fn strict_mode_writes_every_frame_before_failing() {
    let dir = std::env::temp_dir().join(format!("layout-doctor-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let mut report = Report::default();
    let mut data = json!({"size":[30,30],"scale":1,"geometry":{"scrolls":[],"warnings":[],"texts":[]}});
    report.record(&dir, "clean", &data, RgbaImage::new(30, 30)).unwrap();
    report.finish(&dir, true).unwrap();
    data["geometry"]["warnings"] = json!([{"kind":"text-overflow","text":"A","bounds":[4,4,10,10]}]);
    report.record(&dir, "warning", &data, RgbaImage::new(30, 30)).unwrap();
    assert!(report.finish(&dir, true).is_err());
    let saved = super::read_json(dir.join("doctor.json")).unwrap();
    assert_eq!(saved["issues"], 1);
    assert_eq!(saved["frames"][0]["png"], Value::Null);
    assert_eq!(saved["frames"][1]["png"], json!(dir.join("warning.doctor.png")));
    assert!(dir.join("warning.doctor.png").is_file());
    assert!(!dir.join("clean.doctor.png").exists());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn overlaps_require_visible_area_on_the_same_layer() {
    let frame = json!({"size":[100,100], "state":{"screen":"settings"}, "geometry":{
        "warnings":[], "scrolls":[], "texts":[
            {"text":"A","bounds":[0,0,40,20],"visible":[0,0,30,20]},
            {"text":"B","bounds":[29.5,0,30,20],"visible":[29.5,0,30,20]},
            {"text":"C","bounds":[45,8,30,20],"visible":[45,8,30,20]}
        ]
    }});
    let issues = findings(&frame);
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0]["kind"], "text-overlap");
    assert_eq!(issues[0]["other"], "B");
}

#[test]
fn scrolling_only_excuses_clipping_in_the_scroll_direction() {
    let frame = json!({"size":[100,100], "geometry":{
        "warnings":[{"kind":"text-overflow","text":"A","bounds":[10,10,20,20]}],
        "scrolls":[{"bounds":[0,0,100,100],"visible":[0,0,100,100],"content":[100,200]}],
        "texts":[
            {"text":"B","bounds":[0,90,30,20],"visible":[0,90,30,10]},
            {"text":"C","bounds":[80,10,30,20],"visible":[80,10,20,20]}
        ]
    }});
    let issues = findings(&frame);
    assert_eq!(issues.len(), 2);
    assert_eq!(issues[0]["kind"], "text-overflow");
    assert_eq!(issues[1]["kind"], "out-of-bounds");
    assert_eq!(issues[1]["text"], "C");
}

#[test]
fn overlay_scales_and_clamps_at_the_edge() {
    let mut image = RgbaImage::new(30, 30);
    mark(&mut image, &json!({"bounds":[-1,12,10,12]}), 1.5);
    assert_eq!(image.get_pixel(0, 13)[3], 255);
    assert_eq!(image.get_pixel(0, 12)[3], 0);
    assert_eq!(image.get_pixel(5, 29)[3], 255);
    assert_eq!(image.get_pixel(5, 20)[3], 0);
}
