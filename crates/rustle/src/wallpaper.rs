//! Local wallpaper import. Only the native picker sees the source path.
use crate::storage::{Skin, check_directory, check_file};
use image::{DynamicImage, ImageDecoder, ImageReader, Limits, codecs::jpeg::JpegEncoder};
use std::{
    fs::File,
    io::{Cursor, Read},
    path::Path,
};

pub fn file(skin: Skin) -> &'static str {
    match skin {
        Skin::Classic => "wallpaper.jpg",
        // Keep the old slot so upgrades never have to copy or move a user's photo.
        Skin::Porcelain => "wallpaper-sakuga.jpg",
        Skin::Tokyo => "wallpaper-tokyo.jpg",
        Skin::Night => "wallpaper-night.jpg",
        Skin::Edge => "wallpaper-edge.jpg",
    }
}
const MAX_SOURCE: u64 = 20 * 1024 * 1024;
pub const MAX_JPEG: usize = 600 * 1024;

fn read(path: &Path, max: u64) -> Option<Vec<u8>> {
    let meta = path.metadata().ok()?;
    if !meta.is_file() || meta.len() > max {
        return None;
    }
    let mut bytes = Vec::new();
    File::open(path)
        .ok()?
        .take(max + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() <= max as usize).then_some(bytes)
}

pub fn saved(dir: &Path, skin: Skin) -> Option<Vec<u8>> {
    check_directory(dir, false).ok()?;
    let path = dir.join(file(skin));
    check_file(&path).ok()?;
    let bytes = read(&path, MAX_JPEG as u64)?;
    (bytes.starts_with(&[255, 216, 255]) && bytes.ends_with(&[255, 217])).then_some(bytes)
}

pub fn import(path: &Path) -> Option<Vec<u8>> {
    let bytes = read(path, MAX_SOURCE)?;
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(160 * 1024 * 1024);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().ok()?;
    if decoder.total_bytes() > 128 * 1024 * 1024 {
        return None;
    }
    let orientation = decoder.orientation().ok()?;
    let mut image = DynamicImage::from_decoder(decoder).ok()?;
    if image.width() > 1920 || image.height() > 1920 {
        image = image.thumbnail(1920, 1920);
    }
    image.apply_orientation(orientation);
    if image.height() > 1200 {
        image = image.thumbnail(1920, 1200);
    }
    let rgb = image.into_rgb8();
    for quality in [86, 70, 45] {
        let mut jpeg = Vec::new();
        JpegEncoder::new_with_quality(&mut jpeg, quality)
            .encode_image(&rgb)
            .ok()?;
        if jpeg.len() <= MAX_JPEG {
            return Some(jpeg);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reencodes_local_photos_only() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        assert!(import(&root.join("assets/shell.html")).is_none());
        let jpg = import(&root.join("assets/forest.jpg")).unwrap();
        assert!(jpg.len() <= MAX_JPEG);
        let img = image::load_from_memory(&jpg).unwrap();
        assert!(img.width() <= 1920 && img.height() <= 1200);
    }
}
