#![allow(unsafe_code)]

use crate::image_io;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use block2::RcBlock;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyObject, Bool};
use objc2::{MainThreadMarker, msg_send, sel};
use objc2_core_foundation::CGSize;
use objc2_foundation::{
    NSArray, NSData, NSDictionary, NSError, NSObjectProtocol, NSSortDescriptor, NSString,
    NSTimeZone, NSURL, NSURLBookmarkCreationOptions, NSURLBookmarkResolutionOptions,
};
use objc2_photos::{
    PHAccessLevel, PHAsset, PHAssetCollection, PHAssetCollectionChangeRequest,
    PHAssetCollectionSubtype, PHAssetCollectionType, PHAssetCreationRequest, PHAssetMediaType,
    PHAssetResource, PHAssetResourceCreationOptions, PHAssetResourceManager,
    PHAssetResourceRequestOptions, PHAssetResourceType, PHAuthorizationStatus, PHFetchOptions,
    PHFetchResult, PHImageContentMode, PHImageManager, PHImageRequestOptions,
    PHImageRequestOptionsDeliveryMode, PHImageRequestOptionsResizeMode, PHPhotoLibrary,
};
use objc2_ui_kit::{
    UIApplication, UIApplicationOpenSettingsURLString, UIGraphicsPopContext, UIGraphicsPushContext,
    UIImage,
};
use prism_editor::editor::platform::{
    Access, Exists, ExportImage, ExportLocation, Media, MediaItem, MediaKind, Thumb,
    sort_newest_first, unique_name,
};
use rune::{FileHandle, FileHandleProvider};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};

const URI_SCHEME: &str = "ph://";
const EXPORT_ALBUM: &str = "Prism";
const NAME_OF_A_NAMELESS_PHOTO: &str = "Photo";
const PHOTO_GONE: &str = "the photo is no longer there";

static ACCESS_ANSWERS: AtomicU64 = AtomicU64::new(0);

pub(crate) struct PhotoLibrary;

fn identifier_in(uri: &str) -> Option<&str> {
    uri.strip_prefix(URI_SCHEME).filter(|id| !id.is_empty())
}

fn asset(uri: &str) -> Option<Retained<PHAsset>> {
    let identifiers = NSArray::from_retained_slice(&[NSString::from_str(identifier_in(uri)?)]);
    unsafe { PHAsset::fetchAssetsWithLocalIdentifiers_options(&identifiers, None).firstObject() }
}

fn every<T: objc2::Message>(found: &PHFetchResult<T>) -> impl Iterator<Item = Retained<T>> {
    let count = unsafe { found.count() };
    (0..count).map(|at| unsafe { found.objectAtIndex(at) })
}

fn file_name(asset: &PHAsset) -> String {
    let answers_at_once = asset.respondsToSelector(sel!(filename));
    let name: Option<Retained<NSString>> = match answers_at_once {
        true => unsafe { msg_send![asset, filename] },
        false => original_resource(asset).map(|r| unsafe { r.originalFilename() }),
    };
    name.map_or_else(|| NAME_OF_A_NAMELESS_PHOTO.into(), |n| n.to_string())
}

fn original_resource(asset: &PHAsset) -> Option<Retained<PHAssetResource>> {
    let resources = unsafe { PHAssetResource::assetResourcesForAsset(asset) }.to_vec();
    let is_raw = |r: &Retained<PHAssetResource>| {
        MediaKind::of("", &unsafe { r.originalFilename() }.to_string()) == MediaKind::Raw
    };
    let is_the_photo =
        |r: &Retained<PHAssetResource>| unsafe { r.r#type() } == PHAssetResourceType::Photo;
    resources
        .iter()
        .find(|r| is_raw(r))
        .or_else(|| resources.iter().find(|r| is_the_photo(r)))
        .or_else(|| resources.first())
        .cloned()
}

fn local_secs_of_creation(asset: &PHAsset) -> Option<i64> {
    let created = unsafe { asset.creationDate() }?;
    let offset = NSTimeZone::localTimeZone().secondsFromGMTForDate(&created);
    Some(created.timeIntervalSince1970() as i64 + offset as i64)
}

struct AlbumOfAsset {
    id: String,
    name: String,
}

fn albums_by_asset() -> HashMap<String, Arc<AlbumOfAsset>> {
    let mut by_asset = HashMap::new();
    let albums = unsafe {
        PHAssetCollection::fetchAssetCollectionsWithType_subtype_options(
            PHAssetCollectionType::Album,
            PHAssetCollectionSubtype::Any,
            None,
        )
    };
    for album in every(&albums) {
        let told = Arc::new(AlbumOfAsset {
            id: unsafe { album.localIdentifier() }.to_string(),
            name: unsafe { album.localizedTitle() }.map_or_else(String::new, |t| t.to_string()),
        });
        let held = unsafe { PHAsset::fetchAssetsInAssetCollection_options(&album, None) };
        for asset in every(&held) {
            by_asset
                .entry(unsafe { asset.localIdentifier() }.to_string())
                .or_insert_with(|| told.clone());
        }
    }
    by_asset
}

const PHOTOS_IN_NO_ALBUM: &str = "Not in an album";

fn list_photos() -> Vec<MediaItem> {
    let albums = albums_by_asset();
    let newest_first = unsafe { PHFetchOptions::new() };
    let by_date = NSSortDescriptor::sortDescriptorWithKey_ascending(
        Some(&NSString::from_str("creationDate")),
        false,
    );
    unsafe {
        newest_first.setSortDescriptors(Some(&NSArray::from_retained_slice(&[by_date])));
    }
    let photos = unsafe {
        PHAsset::fetchAssetsWithMediaType_options(PHAssetMediaType::Image, Some(&newest_first))
    };
    let mut items: Vec<MediaItem> = every(&photos)
        .map(|photo| {
            autoreleasepool(|_| {
                let id = unsafe { photo.localIdentifier() }.to_string();
                let name = file_name(&photo);
                let album = albums.get(&id);
                MediaItem {
                    uri: format!("{URI_SCHEME}{id}"),
                    kind: MediaKind::of("", &name),
                    name,
                    album_id: album.map_or_else(String::new, |a| a.id.clone()),
                    album: album.map_or_else(|| PHOTOS_IN_NO_ALBUM.into(), |a| a.name.clone()),
                    date: unsafe { photo.creationDate() }
                        .map_or(0, |d| d.timeIntervalSince1970() as i64),
                }
            })
        })
        .collect();
    sort_newest_first(&mut items);
    items
}

const DOWNLOADED_ORIGINALS_KEPT: usize = 6;

static DOWNLOADED_ORIGINALS: Mutex<Vec<DownloadedOriginal>> = Mutex::new(Vec::new());

struct DownloadedOriginal {
    uri: String,
    path: PathBuf,
}

fn downloaded(uri: &str) -> Option<std::fs::File> {
    let mut kept = DOWNLOADED_ORIGINALS
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let at = kept.iter().position(|d| d.uri == uri)?;
    let found = kept.remove(at);
    let file = std::fs::File::open(&found.path).ok()?;
    kept.push(found);
    Some(file)
}

fn keep_downloaded(uri: &str, path: PathBuf) {
    let mut kept = DOWNLOADED_ORIGINALS
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    kept.push(DownloadedOriginal {
        uri: uri.into(),
        path,
    });
    while kept.len() > DOWNLOADED_ORIGINALS_KEPT {
        let _ = std::fs::remove_file(kept.remove(0).path);
    }
}

fn download_original(uri: &str) -> Result<std::fs::File, String> {
    static DOWNLOADS: AtomicU64 = AtomicU64::new(0);
    let photo = asset(uri).ok_or(PHOTO_GONE)?;
    let resource = original_resource(&photo).ok_or(PHOTO_GONE)?;
    let path = std::env::temp_dir().join(format!(
        "prism-original-{}-{}",
        std::process::id(),
        DOWNLOADS.fetch_add(1, Ordering::SeqCst)
    ));
    let file = std::fs::File::create(&path).map_err(|e| e.to_string())?;
    let written: Arc<Mutex<std::io::Result<std::fs::File>>> = Arc::new(Mutex::new(Ok(file)));
    let options = unsafe { PHAssetResourceRequestOptions::new() };
    unsafe { options.setNetworkAccessAllowed(true) };
    let receive = {
        let written = written.clone();
        RcBlock::new(move |data: NonNull<NSData>| {
            let bytes = unsafe { data.as_ref() }.to_vec();
            let mut out = written.lock().unwrap_or_else(|p| p.into_inner());
            let failure = match out.as_mut() {
                Ok(file) => file.write_all(&bytes).err(),
                Err(_) => None,
            };
            if let Some(e) = failure {
                *out = Err(e);
            }
        })
    };
    let (done, finished) = mpsc::channel::<Option<String>>();
    let complete = RcBlock::new(move |error: *mut NSError| {
        let error = unsafe { error.as_ref() }.map(|e| e.localizedDescription().to_string());
        let _ = done.send(error);
    });
    unsafe {
        PHAssetResourceManager::defaultManager()
            .requestDataForAssetResource_options_dataReceivedHandler_completionHandler(
                &resource,
                Some(&options),
                &receive,
                &complete,
            );
    }
    let failed = match finished.recv() {
        Ok(None) => match &*written.lock().unwrap_or_else(|p| p.into_inner()) {
            Ok(_) => None,
            Err(e) => Some(e.to_string()),
        },
        Ok(Some(e)) => Some(e),
        Err(_) => Some("Photos never answered".into()),
    };
    if let Some(e) = failed {
        let _ = std::fs::remove_file(&path);
        return Err(e);
    }
    let file = std::fs::File::open(&path).map_err(|e| e.to_string())?;
    keep_downloaded(uri, path);
    Ok(file)
}

struct Original(String);

impl FileHandleProvider for Original {
    fn reader(&self) -> std::io::Result<Box<dyn std::io::Read + Send>> {
        autoreleasepool(|_| match downloaded(&self.0) {
            Some(file) => Ok(Box::new(file) as Box<dyn std::io::Read + Send>),
            None => match download_original(&self.0) {
                Ok(file) => Ok(Box::new(file) as Box<dyn std::io::Read + Send>),
                Err(e) if e == PHOTO_GONE => {
                    Err(std::io::Error::new(std::io::ErrorKind::NotFound, e))
                }
                Err(e) => Err(std::io::Error::other(e)),
            },
        })
    }
}

fn thumbnail_of(photo: &PHAsset, long_edge: u32) -> Result<Option<Thumb>, String> {
    let options = unsafe { PHImageRequestOptions::new() };
    unsafe {
        options.setSynchronous(true);
        options.setNetworkAccessAllowed(true);
        options.setResizeMode(PHImageRequestOptionsResizeMode::Fast);
        options.setDeliveryMode(PHImageRequestOptionsDeliveryMode::HighQualityFormat);
    }
    let answer: std::rc::Rc<RefCell<Option<Retained<UIImage>>>> = Default::default();
    let receive = {
        let answer = answer.clone();
        RcBlock::new(move |image: *mut UIImage, _: *mut NSDictionary| {
            *answer.borrow_mut() = unsafe { Retained::retain(image) };
        })
    };
    let side = f64::from(long_edge);
    let manager = unsafe { PHImageManager::defaultManager() };
    let _: i32 = unsafe {
        msg_send![
            &manager,
            requestImageForAsset: photo,
            targetSize: CGSize::new(side, side),
            contentMode: PHImageContentMode::AspectFit,
            options: &*options,
            resultHandler: &*receive
        ]
    };
    let image = answer.borrow_mut().take();
    image.map(|image| upright_pixels(&image)).transpose()
}

fn upright_pixels(image: &UIImage) -> Result<Thumb, String> {
    let (size, scale) = unsafe { (image.size(), image.scale()) };
    let pixels = |points: f64| (points * scale).round().max(1.0) as usize;
    let (width, height) = (pixels(size.width), pixels(size.height));
    image_io::drawn_into_srgb(width, height, |context, whole| {
        objc2_core_graphics::CGContext::translate_ctm(Some(context), 0.0, height as f64);
        objc2_core_graphics::CGContext::scale_ctm(Some(context), 1.0, -1.0);
        unsafe { UIGraphicsPushContext(context) };
        image.drawInRect(whole);
        unsafe { UIGraphicsPopContext() };
    })
}

fn export_album() -> Option<Retained<PHAssetCollection>> {
    let albums = unsafe {
        PHAssetCollection::fetchAssetCollectionsWithType_subtype_options(
            PHAssetCollectionType::Album,
            PHAssetCollectionSubtype::AlbumRegular,
            None,
        )
    };
    every(&albums).find(|album| {
        unsafe { album.localizedTitle() }.is_some_and(|title| title.to_string() == EXPORT_ALBUM)
    })
}

fn change_the_library(change: impl Fn() + 'static) -> Result<(), String> {
    let change = RcBlock::new(change);
    unsafe {
        PHPhotoLibrary::sharedPhotoLibrary().performChangesAndWait_error(RcBlock::as_ptr(&change))
    }
    .map_err(|e| e.localizedDescription().to_string())
}

fn add_to_the_export_album(name: &str, bytes: &[u8]) -> Result<String, String> {
    let album = export_album();
    let taken: Vec<String> = album.as_ref().map_or_else(Vec::new, |album| {
        let held = unsafe { PHAsset::fetchAssetsInAssetCollection_options(album, None) };
        every(&held).map(|photo| file_name(&photo)).collect()
    });
    let name = unique_name(name, &taken);
    let data = NSData::with_bytes(bytes);
    let stored_name = NSString::from_str(&name);
    change_the_library(move || unsafe {
        let options = PHAssetResourceCreationOptions::new();
        options.setOriginalFilename(Some(&stored_name));
        let photo = PHAssetCreationRequest::creationRequestForAsset();
        photo.addResourceWithType_data_options(PHAssetResourceType::Photo, &data, Some(&options));
        let into = match &album {
            Some(album) => PHAssetCollectionChangeRequest::changeRequestForAssetCollection(album),
            None => Some(
                PHAssetCollectionChangeRequest::creationRequestForAssetCollectionWithTitle(
                    &NSString::from_str(EXPORT_ALBUM),
                ),
            ),
        };
        if let (Some(into), Some(added)) = (into, photo.placeholderForCreatedAsset()) {
            let added = NSArray::from_retained_slice(&[added]);
            let _: () = msg_send![&into, addAssets: &*added];
        }
    })
    .map_err(|e| format!("Photos didn't take the export: {e}"))?;
    Ok(name)
}

struct OpenFolder {
    url: Retained<NSURL>,
    must_be_closed: bool,
}

impl OpenFolder {
    fn of_bookmark(bookmark: &str) -> Result<Self, String> {
        let lost =
            || "the export folder can't be opened: pick it again in Settings › Export location";
        let bytes = BASE64.decode(bookmark).map_err(|_| lost())?;
        let mut stale = Bool::NO;
        let url = unsafe {
            NSURL::URLByResolvingBookmarkData_options_relativeToURL_bookmarkDataIsStale_error(
                &NSData::with_bytes(&bytes),
                NSURLBookmarkResolutionOptions::empty(),
                None,
                &mut stale,
            )
        }
        .map_err(|_| lost())?;
        let must_be_closed = unsafe { url.startAccessingSecurityScopedResource() };
        Ok(Self {
            url,
            must_be_closed,
        })
    }

    fn path(&self) -> Result<PathBuf, String> {
        let path = self.url.path().ok_or("the export folder has no path")?;
        Ok(PathBuf::from(path.to_string()))
    }
}

impl Drop for OpenFolder {
    fn drop(&mut self) {
        if self.must_be_closed {
            unsafe { self.url.stopAccessingSecurityScopedResource() };
        }
    }
}

fn write_into_the_folder(bookmark: &str, name: &str, bytes: &[u8]) -> Result<String, String> {
    let folder = OpenFolder::of_bookmark(bookmark)?;
    let dir = folder.path()?;
    let taken: Vec<String> = std::fs::read_dir(&dir)
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    let name = unique_name(name, &taken);
    let path = dir.join(&name);
    let mut file = std::fs::File::create_new(&path).map_err(|e| e.to_string())?;
    if let Err(e) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = std::fs::remove_file(&path);
        return Err(e.to_string());
    }
    Ok(name)
}

impl Media for PhotoLibrary {
    fn access(&self) -> Access {
        let status =
            unsafe { PHPhotoLibrary::authorizationStatusForAccessLevel(PHAccessLevel::ReadWrite) };
        match status {
            PHAuthorizationStatus::Authorized => Access::Full,
            PHAuthorizationStatus::Limited => Access::Partial,
            _ => Access::None,
        }
    }

    fn request_access(&self) {
        if self.access() == Access::Partial {
            self.open_app_settings();
            return;
        }
        let answered = RcBlock::new(|_: PHAuthorizationStatus| {
            ACCESS_ANSWERS.fetch_add(1, Ordering::SeqCst);
        });
        unsafe {
            PHPhotoLibrary::requestAuthorizationForAccessLevel_handler(
                PHAccessLevel::ReadWrite,
                &answered,
            );
        }
    }

    fn open_app_settings(&self) -> bool {
        let Some(on_main) = MainThreadMarker::new() else {
            return false;
        };
        let Some(url) = NSURL::URLWithString(unsafe { UIApplicationOpenSettingsURLString }) else {
            return false;
        };
        unsafe {
            UIApplication::sharedApplication(on_main).openURL_options_completionHandler(
                &url,
                &NSDictionary::<NSString, AnyObject>::new(),
                None,
            );
        }
        true
    }

    fn resumes(&self) -> u64 {
        ACCESS_ANSWERS.load(Ordering::SeqCst)
    }

    fn items(&self) -> Result<Vec<MediaItem>, String> {
        Ok(autoreleasepool(|_| list_photos()))
    }

    fn taken(&self, uri: &str) -> Option<i64> {
        autoreleasepool(|_| asset(uri).and_then(|photo| local_secs_of_creation(&photo)))
    }

    fn open(&self, uri: &str, name: &str) -> Result<FileHandle, String> {
        autoreleasepool(|_| asset(uri).map(drop)).ok_or(PHOTO_GONE)?;
        let name = if name.is_empty() { uri } else { name };
        Ok(FileHandle::from_provider(
            name.to_string(),
            Original(uri.to_string()),
        ))
    }

    fn thumbnail(&self, uri: &str, long_edge: u32) -> Result<Option<Thumb>, String> {
        autoreleasepool(|_| match asset(uri) {
            Some(photo) => thumbnail_of(&photo, long_edge),
            None => Ok(None),
        })
    }

    fn decode_image(
        &self,
        bytes: &[u8],
        long_edge: Option<u32>,
        max_pixels: u64,
    ) -> Result<Option<Thumb>, String> {
        autoreleasepool(|_| image_io::decode(bytes, long_edge, max_pixels))
    }

    fn write_export(
        &self,
        to: &ExportLocation,
        name: &str,
        _mime: &str,
        bytes: &[u8],
    ) -> Result<String, String> {
        autoreleasepool(|_| match to {
            ExportLocation::PrismAlbum => add_to_the_export_album(name, bytes),
            ExportLocation::Folder { uri, .. } => write_into_the_folder(uri, name, bytes),
        })
    }

    fn uri_that_outlives_this_run(&self, picked_folder: &Path) -> Result<String, String> {
        let url = NSURL::fileURLWithPath(&NSString::from_str(&picked_folder.to_string_lossy()));
        let bookmark = url
            .bookmarkDataWithOptions_includingResourceValuesForKeys_relativeToURL_error(
                NSURLBookmarkCreationOptions::empty(),
                None,
                None,
            )
            .map_err(|e| e.localizedDescription().to_string())?;
        Ok(BASE64.encode(bookmark.to_vec()))
    }

    fn heic_supported(&self) -> bool {
        static HEIC: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *HEIC.get_or_init(image_io::encodes_heic)
    }

    fn encode_heic(
        &self,
        image: &ExportImage,
        quality: u8,
        exif: Option<&[u8]>,
    ) -> Result<Vec<u8>, String> {
        autoreleasepool(|_| image_io::encode_heic(image, quality, exif))
    }

    fn exists(&self, uris: &[String]) -> Vec<Exists> {
        if !self.access().any() {
            return vec![Exists::Unknown; uris.len()];
        }
        autoreleasepool(|_| {
            let asked: Vec<Retained<NSString>> = uris
                .iter()
                .filter_map(|uri| identifier_in(uri).map(NSString::from_str))
                .collect();
            let found = unsafe {
                PHAsset::fetchAssetsWithLocalIdentifiers_options(
                    &NSArray::from_retained_slice(&asked),
                    None,
                )
            };
            let present: HashSet<String> = every(&found)
                .map(|photo| unsafe { photo.localIdentifier() }.to_string())
                .collect();
            uris.iter()
                .map(|uri| match identifier_in(uri) {
                    Some(id) if present.contains(id) => Exists::Present,
                    Some(_) => Exists::Gone,
                    None => Exists::Unknown,
                })
                .collect()
        })
    }
}
