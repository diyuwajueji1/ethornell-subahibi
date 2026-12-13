//! Warm archive bitmap data for the game's explicit preload requests.
use super::*;
use std::sync::mpsc::{self, Receiver, SyncSender};

type PreloadKey = (Option<String>, String);

const MAX_PENDING_BITMAPS: usize = 4;
const MAX_PREFETCHED_PIXELS: u32 = 2_097_152;

struct Bitmap {
    image: DecodedImage,
    format: i32,
    embedded_point: Option<[i32; 2]>,
}

struct Job {
    entry: ethornell_archive::ResourceEntry,
    reply: SyncSender<Option<Bitmap>>,
}

struct Pending {
    archive: String,
    name: String,
    result: Receiver<Option<Bitmap>>,
}

#[derive(Default)]
pub(super) struct MacBitmapPrefetch {
    worker: Option<SyncSender<Job>>,
    pending: BTreeMap<PreloadKey, Pending>,
}

pub(super) fn key(archive: &str, name: &str) -> PreloadKey {
    ((!archive.starts_with('0')).then(|| archive.to_ascii_lowercase()), name.to_ascii_lowercase())
}

impl MacBitmapPrefetch {
    fn queue(&mut self, manager: &ResourceManager, archive: &str, name: &str) -> bool {
        let key = key(archive, name);
        if self.pending.contains_key(&key) {
            return true;
        }
        if self.pending.len() >= MAX_PENDING_BITMAPS {
            return false;
        }
        let Some(entry) = find_runtime_resource(manager, archive, name) else {
            return false;
        };
        if self.worker.is_none() {
            let (send, receive) = mpsc::sync_channel::<Job>(MAX_PENDING_BITMAPS);
            let manager = manager.clone();
            let worker = std::thread::Builder::new().name("ethornell-bitmap-preload".into()).spawn(move || {
                let mut bytes = Vec::new();
                while let Ok(job) = receive.recv() {
                    let bitmap = manager.read_by_entry_decoded_into(&job.entry, &mut bytes)
                        .ok().and_then(|()| decode(&bytes));
                    if bytes.capacity() > IMAGE_DECODE_BUFFER_MAX_CAPACITY {
                        bytes = Vec::new();
                    }
                    let _ = job.reply.send(bitmap);
                }
            });
            if worker.is_err() {
                return false;
            }
            self.worker = Some(send);
        }
        let (reply, result) = mpsc::sync_channel(1);
        if self.worker.as_ref().expect("preload worker").try_send(Job { entry, reply }).is_err() {
            return false;
        }
        self.pending.insert(key, Pending { archive: archive.to_owned(), name: name.to_owned(), result });
        tracing::debug!(archive, name, "queued bitmap archive preload");
        true
    }

    pub(super) fn clear(&mut self) {
        self.pending.clear();
    }
}

fn decode(bytes: &[u8]) -> Option<Bitmap> {
    // Preload only bounded game bitmap formats. Let the foreground path
    // handle unsupported image types and preserve its diagnostics.
    let (format, embedded_point) = if ethornell_image::is_cbg_header(bytes) {
        let meta = parse_cbg_metadata(bytes).ok()?;
        if meta.embedded_point_flag > 1
            || meta.width.checked_mul(meta.height)? > MAX_PREFETCHED_PIXELS
        {
            return None;
        }
        (meta.native_bitmap_format()?, meta.embedded_point())
    } else {
        let header = ethornell_image::probe_raw_bgi_header(bytes, bytes.len())?;
        if header.width.checked_mul(header.height)? > MAX_PREFETCHED_PIXELS {
            return None;
        }
        (header.native_bitmap_format, header.embedded_point)
    };
    Some(Bitmap { image: decode_image(bytes).ok()?, format, embedded_point })
}

impl RuntimeTraceApi {
    pub(super) fn queue_mac_bitmap_preload(&mut self, archive: &str, spec: &str) -> bool {
        if !self.mac_async_bitmap_preload
            || spec.contains(['/', ','])
            || self.graph_image_dimensions(&format!("{archive}:{spec}")).is_some()
            || self.graph_blob_cache.contains_key(&key(archive, spec))
        {
            return false;
        }
        self.mac_bitmap_prefetch.queue(&self.manager, archive, spec)
    }

    pub(super) fn finish_mac_bitmap_preload(&mut self, key: &PreloadKey, need_bytes: bool) -> bool {
        let Some(pending) = self.mac_bitmap_prefetch.pending.remove(key) else {
            return false;
        };
        if self.graph_blob_cache.contains_key(key) {
            return false;
        }
        let Pending { archive, name, result } = pending;
        match result.recv().ok().flatten() {
            Some(bitmap) => {
                let resource = format!("{archive}:{name}");
                if self.graph_image_dimensions(&resource).is_none() {
                    let bytes = need_bytes.then(|| preload_image_buffer(&bitmap.image, bitmap.format));
                    let (width, height) = (bitmap.image.width, bitmap.image.height);
                    self.graph_image_formats.insert(resource.clone(), bitmap.format);
                    if let Some(point) = bitmap.embedded_point {
                        self.graph_image_auxiliary_pairs.insert(resource.clone(), point);
                    }
                    self.store_graph_image(resource.clone(), bitmap.image);
                    #[cfg(all(target_os = "macos", not(feature = "console")))]
                    if bitmap.format != 3
                        && !name.contains('/')
                        && !name.to_ascii_lowercase().starts_with("map")
                        && let Some(entry) = find_runtime_resource(&self.manager, &archive, &name)
                    {
                        self.register_releasable_archive_recipe(&resource, entry, width, height);
                    }
                    if let Some(bytes) = bytes {
                        self.graph_blob_cache.insert(key.clone(), bytes);
                    }
                } else if need_bytes {
                    self.cache_bitmap_preload(&archive, &name);
                }
                tracing::debug!(archive, name, "used background bitmap preload");
                true
            }
            None => {
                let loaded = self.load_graph_image_resource_target(None, &archive, &name);
                if loaded && need_bytes {
                    self.cache_bitmap_preload(&archive, &name);
                }
                loaded
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_explicit_preload_is_decoded_and_published_when_consumed() {
        let root = std::env::temp_dir().join(format!("ethornell-mac-archive-preload-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let mut image = vec![0; 24];
        image[0..2].copy_from_slice(&4u16.to_le_bytes());
        image[2..4].copy_from_slice(&2u16.to_le_bytes());
        image[4..6].copy_from_slice(&8u16.to_le_bytes());
        image[16..].fill(77);
        let mut entry = [0; 0x20];
        entry[..6].copy_from_slice(b"sample");
        entry[0x14..0x18].copy_from_slice(&(image.len() as u32).to_le_bytes());
        let mut archive = b"PackFile    ".to_vec();
        archive.extend_from_slice(&1u32.to_le_bytes());
        archive.extend_from_slice(&entry);
        archive.extend_from_slice(&image);
        std::fs::write(root.join("ui.arc"), archive).unwrap();

        let mut api = RuntimeTraceApi::new(ResourceManager::open_game(&root).unwrap());
        api.mac_async_bitmap_preload = true;
        assert!(api.queue_mac_bitmap_preload("ui.arc", "sample"));
        assert!(!api.graph_images.contains_key("ui.arc:sample"));
        let preload = key("ui.arc", "sample");
        assert!(api.finish_mac_bitmap_preload(&preload, true));
        let decoded = &api.graph_images["ui.arc:sample"];
        assert_eq!((decoded.width, decoded.height), (4, 2));
        assert_eq!(decoded.rgba[0], 77);
        assert!(api.graph_blob_cache.contains_key(&preload));
        drop(api);
        let mut direct = RuntimeTraceApi::new(ResourceManager::open_game(&root).unwrap());
        direct.mac_async_bitmap_preload = true;
        assert!(direct.queue_mac_bitmap_preload("ui.arc", "sample"));
        assert!(direct.finish_mac_bitmap_preload(&preload, false));
        assert!(direct.graph_blob_cache.is_empty());
        assert_eq!(direct.graph_images["ui.arc:sample"].rgba[0], 77);
        drop(direct);
        std::fs::remove_dir_all(root).unwrap();
    }
}
