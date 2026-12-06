//! Sprite transitions whose source bitmaps can remain GPU textures.
use super::*;

#[derive(Clone, Debug)]
pub(super) struct MacSceneCrossfade {
    pub primary: String,
    pub secondary: String,
    pub dimensions: (u32, u32),
    pub format: i32,
    pub level: i32,
}

impl RuntimeTraceApi {
    pub(super) fn store_mac_scene_crossfade(
        &mut self,
        node: i32,
        key: &str,
        transition: RuntimeGraphTransitionNode,
        format: Option<i32>,
    ) -> Option<(u32, u32)> {
        if !self.metal_scene_filters || self.graph_node_masks.contains_key(&node) {
            return None;
        }
        let whole_archive_bitmap = |handle| {
            let (source_key, region) = self.resource_image_region(handle)?;
            // Archive images are immutable; mutable bitmap slots and
            // derived images must retain their invocation-time pixel snapshot.
            let (archive, name) = source_key.split_once(':')?;
            if !archive.to_ascii_lowercase().ends_with(".arc") || name.contains(['/', '#', ':']) {
                return None;
            }
            let (width, height) = self.graph_image_dimensions(source_key)?;
            if (region.x, region.y, region.width, region.height)
                != (0.0, 0.0, width as f32, height as f32)
            {
                return None;
            }
            Some((source_key.to_owned(), (width, height)))
        };
        let (primary, dimensions) = whole_archive_bitmap(transition.primary_resource)?;
        let (secondary, secondary_dimensions) = whole_archive_bitmap(transition.secondary_resource)?;
        if dimensions != secondary_dimensions {
            return None;
        }
        let level = transition.alpha_multiplier.clamp(0, 256);
        if self.metal_crossfades.get(key).is_some_and(|state| {
            state.primary == primary && state.secondary == secondary
                && state.format == format.unwrap_or(0) && state.level == level
        }) {
            return Some(dimensions);
        }
        self.graph_images.remove(key);
        self.metal_crossfades.insert(key.to_owned(), MacSceneCrossfade {
            primary, secondary, dimensions,
            format: format.unwrap_or(0),
            level,
        });
        let revision = self.next_graph_image_revision;
        self.next_graph_image_revision = revision.wrapping_add(1).max(1);
        self.graph_image_revisions.insert(key.to_owned(), revision);
        Some(dimensions)
    }

    pub(super) fn mac_scene_crossfade_for_cpu(&self, key: &str) -> Option<DecodedImage> {
        let state = self.metal_crossfades.get(key)?;
        let primary = self.graph_images.get(&state.primary)?;
        let secondary = self.graph_images.get(&state.secondary)?;
        bitmap_blend::crossfade_cache(primary, secondary, state.format, state.level)
            .or_else(|| Some(crossfade_decoded_images(primary, secondary, state.level)))
    }
}
