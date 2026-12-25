//! Opening and saving pictures. Flat formats (PNG, JPEG, WebP, BMP, GIF) are flattened on
//! save; `.paintrust` keeps every layer. Every decode has size limits, and every save
//! is atomic (temp file + rename), so a failed save never destroys the old file.

use std::fs::{self, File, OpenOptions};
use std::io::{Cursor, Read, Write};
use std::path::Path;
use std::time::SystemTime;

use image::codecs::gif::GifDecoder;
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::{CompressionType, FilterType, PngDecoder, PngEncoder};
use image::codecs::webp::WebPDecoder;
use image::metadata::Orientation;
use image::{
    AnimationDecoder, DynamicImage, ExtendedColorType, ImageDecoder, ImageEncoder, ImageFormat,
    ImageReader, Limits, RgbaImage,
};
use moxcms::{ColorProfile, DataColorSpace, Layout, TransformOptions};
use serde::{Deserialize, Serialize};

use crate::canvas::{MAX_SIDE, Raster, check_size};
use crate::color::Rgba;
use crate::document::{Document, Layer, MAX_LAYERS};
use crate::error::{Error, Result};
use crate::exif;

/// Largest file Paintrust will read.
pub const MAX_FILE_BYTES: u64 = 512 * 1024 * 1024;
/// JPEG quality (1 to 100) unless another one is chosen: hardly any visible loss.
pub const JPEG_QUALITY: u8 = 92;
const MANIFEST: &str = "manifest.json";
const PHOTO_DETAILS: &str = "photo-details.exif";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    Png,
    Jpeg,
    Bmp,
    Gif,
    /// Always lossless when saved.
    Webp,
    Project,
}

impl FileKind {
    pub fn from_path(path: &Path) -> Option<FileKind> {
        let ext = path.extension()?.to_string_lossy().to_ascii_lowercase();
        Some(match ext.as_str() {
            "png" => FileKind::Png,
            "jpg" | "jpeg" => FileKind::Jpeg,
            "bmp" => FileKind::Bmp,
            "gif" => FileKind::Gif,
            "webp" => FileKind::Webp,
            "paintrust" => FileKind::Project,
            _ => return None,
        })
    }

    /// Formats that can't store transparency get a white background on save.
    pub fn has_alpha(self) -> bool {
        !matches!(self, FileKind::Jpeg | FileKind::Bmp)
    }

    pub fn keeps_layers(self) -> bool {
        self == FileKind::Project
    }
}

pub fn open(path: &Path) -> Result<Document> {
    let about = fs::metadata(path)?;
    if !about.is_file() {
        return Err(Error::Format("that is not a file".into())); // reading it might never end
    }
    let size = about.len();
    if size > MAX_FILE_BYTES {
        return Err(Error::Format(format!(
            "the file is {} MB; Paintrust opens files up to {} MB",
            size / (1024 * 1024),
            MAX_FILE_BYTES / (1024 * 1024)
        )));
    }
    let bytes = fs::read(path)?;
    if FileKind::from_path(path) == Some(FileKind::Project) {
        return load_project(&bytes);
    }
    let (raster, details) = decode(&bytes)?;
    let mut doc = Document::from_raster(raster);
    keep_details(&mut doc, details);
    Ok(doc)
}

fn keep_details(doc: &mut Document, details: Option<Vec<u8>>) {
    doc.photo_details = details
        .and_then(|d| exif::updated(&d, doc.width(), doc.height()))
        .map(Into::into);
}

/// Whether the file holds more than one frame (GIF, WebP or PNG). Paintrust reads only
/// the first, so saving over such a file would lose the rest.
pub fn is_animated(path: &Path) -> bool {
    frames_follow(path).unwrap_or(false)
}

fn frames_follow(path: &Path) -> Result<bool> {
    let reader = ImageReader::open(path)?.with_guessed_format()?;
    let format = reader.format();
    let file = reader.into_inner();
    Ok(match format {
        Some(ImageFormat::Gif) => {
            let mut decoder = GifDecoder::new(file)?;
            decoder.set_limits(limits())?;
            decoder.into_frames().take(2).filter(|f| f.is_ok()).count() > 1
        }
        Some(ImageFormat::WebP) => WebPDecoder::new(file)?.has_animation(),
        Some(ImageFormat::Png) => PngDecoder::new(file)?.is_apng()?,
        _ => false,
    })
}

fn limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(1024 * 1024 * 1024);
    limits
}

/// Decodes any supported image (format is detected from the bytes).
pub fn decode_image(bytes: &[u8]) -> Result<Raster> {
    Ok(decode(bytes)?.0)
}

/// Also returns what the camera noted, for JPEG.
fn decode(bytes: &[u8]) -> Result<(Raster, Option<Vec<u8>>)> {
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    reader.limits(limits());
    let is_jpeg = reader.format() == Some(ImageFormat::Jpeg);
    let mut decoder = reader.into_decoder()?;
    let (w, h) = decoder.dimensions();
    check_size(u64::from(w), u64::from(h))?;
    // Damaged extras must not keep a readable picture from opening.
    let turn = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let profile = decoder.icc_profile().ok().flatten();
    let details = decoder.exif_metadata().ok().flatten();
    let mut img = DynamicImage::from_decoder(decoder)?;
    img.apply_orientation(turn);
    let mut img = img.into_rgba8();
    if let Some(profile) = profile {
        to_srgb(&mut img, &profile);
    }
    let raster = Raster::from_rgba8(img.width(), img.height(), img.as_raw())?;
    Ok((raster, details.filter(|_| is_jpeg)))
}

/// Converts from the picture's own colour range to the usual one of screens and the web.
/// Leaves the pixels alone if the profile can't be used.
fn to_srgb(pixels: &mut [u8], profile: &[u8]) -> Option<()> {
    let profile = ColorProfile::new_from_slice(profile).ok()?;
    if profile.color_space != DataColorSpace::Rgb {
        return None;
    }
    let (rgba, srgb) = (Layout::Rgba, ColorProfile::new_srgb());
    let options = TransformOptions::default();
    let change = profile
        .create_transform_8bit(rgba, &srgb, rgba, options)
        .ok()?;
    // Most profiles are sRGB itself; converting would only add rounding errors.
    let steps = || (0..=5u8).map(|v| v * 51);
    let sample: Vec<u8> = steps()
        .flat_map(|r| steps().flat_map(move |g| steps().flat_map(move |b| [r, g, b, 255])))
        .collect();
    let mut changed = vec![0; sample.len()];
    change.transform(&sample, &mut changed).ok()?;
    if sample
        .iter()
        .zip(&changed)
        .all(|(a, b)| a.abs_diff(*b) <= 2)
    {
        return None;
    }
    let mut old = Vec::new();
    for part in pixels.chunks_mut(4 * 4096) {
        old.clear();
        old.extend_from_slice(part);
        if change.transform(&old, part).is_err() {
            part.copy_from_slice(&old);
        }
    }
    Some(())
}

/// Tells whether a file was changed since: its size and time of change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stamp {
    size: u64,
    changed: SystemTime,
}

impl Stamp {
    pub fn of(path: &Path) -> Option<Self> {
        let about = fs::metadata(path).ok()?;
        Some(Self {
            size: about.len(),
            changed: about.modified().ok()?,
        })
    }
}

pub fn save(doc: &Document, path: &Path) -> Result<()> {
    save_with(doc, path, JPEG_QUALITY)
}

/// Like `save`; `jpeg_quality` matters only for JPEG files.
pub fn save_with(doc: &Document, path: &Path, jpeg_quality: u8) -> Result<()> {
    let kind = FileKind::from_path(path).ok_or_else(|| {
        Error::Format("choose a file type: .png, .jpg, .webp, .bmp, .gif or .paintrust".into())
    })?;
    let bytes = if kind == FileKind::Jpeg {
        encode_jpeg(doc, jpeg_quality)?
    } else {
        encode(doc, kind)?
    };
    write_atomically(path, &bytes)
}

/// Writes a `.paintrust` file fast rather than small, for automatic copies.
pub fn save_quickly(doc: &Document, path: &Path) -> Result<()> {
    write_atomically(path, &save_project(doc, true)?)
}

pub fn encode(doc: &Document, kind: FileKind) -> Result<Vec<u8>> {
    match kind {
        FileKind::Project => return save_project(doc, false),
        FileKind::Jpeg => return encode_jpeg(doc, JPEG_QUALITY),
        _ => {}
    }
    let flat = doc.flatten()?;
    encode_raster(&flat, kind)
}

pub fn encode_jpeg(doc: &Document, quality: u8) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(&mut out, quality.clamp(1, 100));
    let details = doc.photo_details.as_deref();
    if let Some(details) = details.and_then(|d| exif::updated(d, doc.width(), doc.height())) {
        // Only formats that can't hold them refuse.
        let _ = encoder.set_exif_metadata(details);
    }
    encoder.encode_image(&on_white(&doc.flatten()?)?)?;
    Ok(out)
}

/// For formats that can't store transparency.
fn on_white(flat: &Raster) -> Result<DynamicImage> {
    let mut opaque = flat.clone();
    for p in opaque.pixels_mut() {
        *p = p.over(Rgba::WHITE);
    }
    let rgba = RgbaImage::from_raw(flat.width(), flat.height(), opaque.to_rgba8())
        .ok_or_else(|| Error::Format("internal pixel buffer has the wrong size".into()))?;
    Ok(DynamicImage::ImageRgb8(
        DynamicImage::ImageRgba8(rgba).into_rgb8(),
    ))
}

pub fn encode_raster(flat: &Raster, kind: FileKind) -> Result<Vec<u8>> {
    let mut out = Cursor::new(Vec::new());
    let rgba = RgbaImage::from_raw(flat.width(), flat.height(), flat.to_rgba8())
        .ok_or_else(|| Error::Format("internal pixel buffer has the wrong size".into()))?;
    match kind {
        FileKind::Png => DynamicImage::ImageRgba8(rgba).write_to(&mut out, ImageFormat::Png)?,
        FileKind::Gif => DynamicImage::ImageRgba8(rgba).write_to(&mut out, ImageFormat::Gif)?,
        FileKind::Webp => DynamicImage::ImageRgba8(rgba).write_to(&mut out, ImageFormat::WebP)?,
        FileKind::Jpeg => {
            JpegEncoder::new_with_quality(&mut out, JPEG_QUALITY).encode_image(&on_white(flat)?)?;
        }
        FileKind::Bmp => on_white(flat)?.write_to(&mut out, ImageFormat::Bmp)?,
        FileKind::Project => {
            return Err(Error::Format(
                "a layered file needs the whole document".into(),
            ));
        }
    }
    Ok(out.into_inner())
}

fn encode_quickly(raster: &Raster) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    PngEncoder::new_with_quality(&mut out, CompressionType::Fast, FilterType::Sub).write_image(
        &raster.to_rgba8(),
        raster.width(),
        raster.height(),
        ExtendedColorType::Rgba8,
    )?;
    Ok(out)
}

// ---- .paintrust: a zip of manifest.json + one PNG per layer -----------------------

#[derive(Serialize, Deserialize)]
struct Manifest {
    format: String,
    version: u32,
    width: u32,
    height: u32,
    active: usize,
    layers: Vec<LayerEntry>,
}

#[derive(Serialize, Deserialize)]
struct LayerEntry {
    name: String,
    visible: bool,
    opacity: f32,
    file: String,
}

fn zip_err(e: impl std::fmt::Display) -> Error {
    Error::Format(format!("the .paintrust file is damaged: {e}"))
}

fn save_project(doc: &Document, quick: bool) -> Result<Vec<u8>> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let stored =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let deflated = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    let mut entries = Vec::new();
    for (i, layer) in doc.layers().iter().enumerate() {
        let file = format!("layer-{i}.png");
        // PNG is already compressed, so it's stored as-is.
        zip.start_file(file.as_str(), stored).map_err(zip_err)?;
        let png = if quick {
            encode_quickly(&layer.raster)?
        } else {
            encode_raster(&layer.raster, FileKind::Png)?
        };
        zip.write_all(&png)?;
        entries.push(LayerEntry {
            name: layer.name.clone(),
            visible: layer.visible,
            opacity: layer.opacity,
            file,
        });
    }
    if let Some(details) = &doc.photo_details {
        zip.start_file(PHOTO_DETAILS, deflated).map_err(zip_err)?;
        zip.write_all(details)?;
    }
    let manifest = Manifest {
        format: "paintrust".into(),
        version: 1,
        width: doc.width(),
        height: doc.height(),
        active: doc.active_index(),
        layers: entries,
    };
    let json = serde_json::to_vec_pretty(&manifest)
        .map_err(|e| Error::Format(format!("could not write the layer list: {e}")))?;
    zip.start_file(MANIFEST, deflated).map_err(zip_err)?;
    zip.write_all(&json)?;
    Ok(zip.finish().map_err(zip_err)?.into_inner())
}

fn load_project(bytes: &[u8]) -> Result<Document> {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).map_err(zip_err)?;
    let manifest: Manifest = {
        let entry = zip.by_name(MANIFEST).map_err(zip_err)?;
        let mut json = Vec::new();
        entry.take(1024 * 1024).read_to_end(&mut json)?;
        serde_json::from_slice(&json).map_err(zip_err)?
    };
    if manifest.format != "paintrust" || manifest.version != 1 {
        return Err(Error::Format(
            "this .paintrust file was made by a newer Paintrust".into(),
        ));
    }
    check_size(u64::from(manifest.width), u64::from(manifest.height))?;
    if manifest.layers.is_empty() || manifest.layers.len() > MAX_LAYERS {
        return Err(zip_err("unexpected number of layers"));
    }
    let mut layers = Vec::with_capacity(manifest.layers.len());
    for entry in &manifest.layers {
        let mut png = Vec::new();
        zip.by_name(&entry.file)
            .map_err(zip_err)?
            .take(MAX_FILE_BYTES)
            .read_to_end(&mut png)?;
        let raster = decode_image(&png)?;
        let mut layer = Layer::new(entry.name.chars().take(100).collect::<String>(), raster);
        layer.visible = entry.visible;
        layer.opacity = if entry.opacity.is_finite() {
            entry.opacity.clamp(0.0, 1.0)
        } else {
            1.0
        };
        layers.push(layer);
    }
    let mut doc = Document::from_layers(manifest.width, manifest.height, layers, manifest.active)?;
    let mut details = Vec::new();
    // Most projects have none, and damaged ones must not keep the picture from opening.
    let found = zip.by_name(PHOTO_DETAILS).is_ok_and(|entry| {
        let limit = exif::MAX_BYTES as u64 + 1;
        entry.take(limit).read_to_end(&mut details).is_ok()
    });
    keep_details(&mut doc, found.then_some(details));
    Ok(doc)
}

/// Replaces a file completely or not at all, whatever goes wrong: writes a new file next to
/// it, waits until that is really on the disk, then swaps them. Links stay links, and the
/// file keeps its permissions.
pub fn write_atomically(path: &Path, bytes: &[u8]) -> Result<()> {
    let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let file_name = target
        .file_name()
        .ok_or_else(|| Error::Format("that is not a file path".into()))?;
    let old = fs::metadata(&target).ok();
    if old.as_ref().is_some_and(|o| o.permissions().readonly()) {
        return Err(Error::Format("the file is read-only".into()));
    }
    let mut temp_name = file_name.to_os_string();
    temp_name.push(format!(".{}.tmp", std::process::id()));
    let temp = target.with_file_name(temp_name);
    let result =
        write_durably(&temp, bytes, old.as_ref()).and_then(|()| fs::rename(&temp, &target));
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result?;
    // The swap itself should survive a power cut too. Not every disk can promise that.
    if let Some(folder) = target.parent().filter(|f| !f.as_os_str().is_empty()) {
        let _ = File::open(folder).and_then(|f| f.sync_all());
    }
    Ok(())
}

fn write_durably(temp: &Path, bytes: &[u8], old: Option<&fs::Metadata>) -> std::io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    if old.is_some() {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600); // nobody may peek before it has the old permissions
    }
    let mut file = options.open(temp)?;
    file.write_all(bytes)?;
    if let Some(old) = old {
        #[cfg(unix)]
        {
            use std::os::unix::fs::{MetadataExt, fchown};
            // Only possible for one's own groups; otherwise it gets the usual one.
            let _ = fchown(&file, None, Some(old.gid()));
        }
        file.set_permissions(old.permissions())?;
    }
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_folder(name: &str) -> std::path::PathBuf {
        let name = format!("paintrust-test-{}-{name}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[cfg(unix)]
    #[test]
    fn saving_keeps_links_and_permissions() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let folder = temp_folder("links");
        let (real, link) = (folder.join("real.png"), folder.join("link.png"));
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        fs::write(&real, b"old").unwrap();
        symlink("real.png", &link).unwrap();
        fs::set_permissions(&real, fs::Permissions::from_mode(0o600)).unwrap();
        write_atomically(&link, b"new").unwrap();
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(fs::read(&real).unwrap(), b"new");
        assert_eq!(mode(&real), 0o600);

        fs::set_permissions(&real, fs::Permissions::from_mode(0o444)).unwrap();
        let refused = write_atomically(&real, b"newer").unwrap_err();
        assert_eq!(refused.to_string(), "the file is read-only");
        assert_eq!(fs::read(&real).unwrap(), b"new");
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 2); // no leftovers
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn photos_are_turned_the_right_way_up() {
        let mut r = Raster::new(40, 20, Rgba::WHITE).unwrap();
        r.fill_rect(crate::canvas::Rect::new(0, 0, 20, 20), Rgba::BLACK);
        let jpeg = encode_raster(&r, FileKind::Jpeg).unwrap();
        // "Turn right": the left side belongs at the top.
        let tag = b"\xff\xe1\x00\x22Exif\0\0II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0";
        let tagged = [&jpeg[..2], tag, &jpeg[2..]].concat();
        let out = decode_image(&tagged).unwrap();
        assert_eq!((out.width(), out.height()), (20, 40));
        assert!(out.get(10, 5).unwrap().r < 50 && out.get(10, 35).unwrap().r > 200);
    }

    #[test]
    fn photo_details_survive_saving() {
        let folder = temp_folder("details");
        let file = |name: &str| folder.join(name);
        let has = |name: &str, what: &[u8]| {
            let bytes = fs::read(file(name)).unwrap();
            bytes.windows(what.len()).any(|w| w == what)
        };
        let plain = encode(&Document::new(40, 20, Rgba::WHITE).unwrap(), FileKind::Jpeg).unwrap();
        let details = exif::tests::sample(true);
        let len = (details.len() as u16 + 8).to_be_bytes();
        let photo = [
            &plain[..2],
            b"\xff\xe1",
            &len,
            b"Exif\0\0",
            &details,
            &plain[2..],
        ]
        .concat();
        fs::write(file("a.jpg"), &photo).unwrap();
        assert!(has("a.jpg", b"ABC\0") && has("a.jpg", b"PREVIEW"));

        let doc = open(&file("a.jpg")).unwrap();
        assert_eq!((doc.width(), doc.height()), (20, 40)); // turned upright
        save(&doc, &file("b.jpg")).unwrap();
        // Also by way of a project, as after a crash.
        save_quickly(&doc, &file("c.paintrust")).unwrap();
        let project = open(&file("c.paintrust")).unwrap();
        assert!(project == doc);
        save(&project, &file("d.jpg")).unwrap();
        for name in ["b.jpg", "d.jpg"] {
            assert!(has(name, b"ABC\0") && !has(name, b"PREVIEW"), "{name}");
            let again = open(&file(name)).unwrap();
            assert_eq!((again.width(), again.height()), (20, 40), "{name}"); // not turned twice
        }
        // Other types, and pictures without details, stay as they were.
        save(&doc, &file("e.png")).unwrap();
        assert!(!has("e.png", b"ABC\0"));
        assert!(!plain.windows(4).any(|w| w == b"Exif"));
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn colour_profiles_are_applied() {
        let colour = [200u8, 50, 50, 77];
        let with = |profile: Vec<u8>| {
            let mut png = Vec::new();
            let mut encoder = PngEncoder::new(&mut png);
            encoder.set_icc_profile(profile).unwrap();
            encoder
                .write_image(&colour, 1, 1, ExtendedColorType::Rgba8)
                .unwrap();
            decode_image(&png).unwrap().get(0, 0).unwrap()
        };
        let plain = Rgba::rgb(200, 50, 50).with_alpha(77);
        assert_eq!(with(ColorProfile::new_srgb().encode().unwrap()), plain);
        assert_eq!(with(b"nonsense".to_vec()), plain);
        // The same numbers mean a stronger red in the wider range.
        let wide = with(ColorProfile::new_display_p3().encode().unwrap());
        assert!(wide.r > 210 && wide.g < 40 && wide.a == 77, "{wide:?}");
    }

    #[test]
    fn only_real_files_are_opened() {
        assert!(open(&std::env::temp_dir()).is_err());
        assert!(open(Path::new("/dev/zero")).is_err());
    }

    #[test]
    fn animations_are_recognised_and_open_as_their_first_frame() {
        let name = format!("paintrust-test-{}-frames.gif", std::process::id());
        let path = std::env::temp_dir().join(name);
        let frame = |c: [u8; 4]| image::Frame::new(RgbaImage::from_pixel(8, 6, image::Rgba(c)));
        let (red, blue) = ([255, 0, 0, 255], [0, 0, 255, 255]);
        for (frames, animated) in [(vec![red], false), (vec![red, blue], true)] {
            let mut bytes = Vec::new();
            image::codecs::gif::GifEncoder::new(&mut bytes)
                .encode_frames(frames.into_iter().map(frame))
                .unwrap();
            fs::write(&path, bytes).unwrap();
            assert_eq!(is_animated(&path), animated);
            let first = open(&path).unwrap().sample(1, 1).unwrap();
            assert_eq!(first, Rgba::rgb(255, 0, 0));
        }
        // Saving makes it a still picture, so nobody is asked twice.
        let still = open(&path).unwrap();
        for kind in [FileKind::Gif, FileKind::Png, FileKind::Webp, FileKind::Jpeg] {
            fs::write(&path, encode(&still, kind).unwrap()).unwrap();
            assert!(!is_animated(&path), "{kind:?}");
        }
        fs::remove_file(&path).unwrap();
        assert!(!is_animated(&path));
    }

    #[test]
    fn webp_keeps_every_pixel() {
        let mut r = Raster::new(33, 17, Rgba::rgb(10, 200, 30)).unwrap();
        r.set(3, 4, Rgba::rgb(1, 2, 3).with_alpha(90));
        r.set(5, 6, Rgba::TRANSPARENT);
        for name in ["a.webp", "a.WEBP"] {
            let kind = FileKind::from_path(Path::new(name)).unwrap();
            let bytes = encode_raster(&r, kind).unwrap();
            assert!(decode_image(&bytes).unwrap() == r, "{name}");
        }
    }

    fn temp(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("paintrust-test-{}-{name}", std::process::id()))
    }

    fn picture() -> Document {
        let mut doc = Document::new(8, 6, Rgba::WHITE).unwrap();
        doc.active_mut()
            .unwrap()
            .raster
            .set(1, 1, Rgba::rgb(200, 10, 10));
        doc.add_layer().unwrap();
        doc.active_mut()
            .unwrap()
            .raster
            .set(2, 2, Rgba::rgb(10, 10, 200).with_alpha(128));
        doc.active_mut().unwrap().opacity = 0.75;
        doc.active_mut().unwrap().name = "Ink ✓".into();
        doc
    }

    #[test]
    fn png_round_trip_is_lossless() {
        let doc = picture();
        let path = temp("rt.png");
        save(&doc, &path).unwrap();
        let back = open(&path).unwrap();
        assert_eq!(back.flatten().unwrap(), doc.flatten().unwrap());
        fs::remove_file(path).ok();
    }

    #[test]
    fn the_longest_pictures_save_or_say_why_not() {
        let folder = temp_folder("long");
        let doc = Document::new(MAX_SIDE, 1, Rgba::BLACK).unwrap();
        for kind in ["png", "jpg", "bmp", "gif", "webp", "paintrust"] {
            let file = folder.join(format!("a.{kind}"));
            fs::write(&file, b"old").unwrap();
            match save(&doc, &file) {
                Ok(()) => assert_eq!(open(&file).unwrap().width(), MAX_SIDE, "{kind}"),
                Err(e) => {
                    assert_eq!(fs::read(&file).unwrap(), b"old");
                    println!("{kind}: {e}");
                    assert_eq!(kind, "webp", "{e}");
                }
            }
        }
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn jpeg_and_bmp_save_on_white() {
        let doc = Document::new(4, 4, Rgba::TRANSPARENT).unwrap();
        for kind in [FileKind::Jpeg, FileKind::Bmp] {
            let bytes = encode(&doc, kind).unwrap();
            let back = decode_image(&bytes).unwrap();
            let p = back.get(1, 1).unwrap();
            assert!(p.r > 240 && p.a == 255, "{kind:?} {p:?}");
        }
        assert!(!encode(&doc, FileKind::Gif).unwrap().is_empty());
    }

    #[test]
    fn project_keeps_layers() {
        let doc = picture();
        let path = temp("rt.paintrust");
        save(&doc, &path).unwrap();
        let back = open(&path).unwrap();
        assert_eq!(back, doc);
        fs::remove_file(path).ok();
    }

    #[test]
    fn malformed_files_are_errors_not_panics() {
        assert!(decode_image(b"").is_err());
        assert!(decode_image(b"\x89PNG\r\n\x1a\n truncated").is_err());
        assert!(load_project(b"PK not really a zip").is_err());
        // A zip with a manifest that lies about the size.
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        zip.start_file(MANIFEST, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(br#"{"format":"paintrust","version":1,"width":99999,"height":1,"active":0,"layers":[]}"#)
            .unwrap();
        let bytes = zip.finish().unwrap().into_inner();
        assert!(load_project(&bytes).is_err());
    }

    #[test]
    fn unknown_extension_and_failed_save_keep_old_file() {
        let doc = picture();
        assert!(save(&doc, &temp("x.txt")).is_err());
        let missing_dir = temp("no-such-dir").join("a.png");
        assert!(save(&doc, &missing_dir).is_err());
        assert_eq!(
            FileKind::from_path(Path::new("A.JPEG")),
            Some(FileKind::Jpeg)
        );
    }
}
