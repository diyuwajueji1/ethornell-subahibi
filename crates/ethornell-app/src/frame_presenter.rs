use super::*;
use crate::snapshot::TextNodeShadow;
use ethornell_render::TextGlow;

const MAX_FRAME_ITEMS: usize = 65_536;
const MAX_FRAME_TEXTURE_BYTES: usize = 256 * 1024 * 1024;
const MAX_FRAME_TEXT_BYTES: usize = 8 * 1024 * 1024;
const TEXTURE_CACHE_GRACE_FRAMES: u64 = 120;

#[derive(Default)]
pub(crate) struct GpuPresenter {
    schedule: presentation::FrameSchedule,
    scene: Vec<RenderCommand>,
    movie_texture: Option<(String, CachedGraphTexture)>,
    frame_counter: u64,
}

fn clear_frame() -> Vec<RenderCommand> {
    vec![RenderCommand::Clear { color: [0.0, 0.0, 0.0, 1.0] }]
}

/// Keep the last submitted scene while global DirectShow samples own the
/// presentation surface. Bitmap-backed samples remain ordinary scene inputs.
pub(crate) fn prepare_frame(
    renderer: &mut Renderer<'_>,
    api: &mut RuntimeTraceApi,
    textures: &mut BTreeMap<String, CachedGraphTexture>,
    presenter: &mut GpuPresenter,
) -> Result<Option<Vec<RenderCommand>>> {
    let plan = presenter.schedule.plan(api);
    if !plan.present {
        return Ok(None);
    }
    presenter.frame_counter = presenter.frame_counter.saturating_add(1);
    if plan.refresh_scene {
        presenter.scene = prepare_scene_frame(renderer, api, textures, presenter.frame_counter)?;
    }
    let commands = if plan.movie_active {
        let mut commands = clear_frame();
        if let Some(item) = api.directshow_movie_draw_item() {
            #[cfg(target_os = "macos")]
            {
                if let Some((pb, width, height, _)) = api.active_mac_movie_pixel_buffer() {
                    if let Some((_, old)) = presenter.movie_texture.take() {
                        renderer.remove_texture(old.handle.id);
                    }
                    let texture = renderer.bind_movie_pixel_buffer(pb, width, height)?;
                    commands.push(texture_command(&item, &texture, graph_render_z(item.z)));
                }
                presenter.schedule.commit(plan);
                return Ok(Some(commands));
            }
            #[cfg(not(target_os = "macos"))]
            {
            let image = api.graph_images.get(&item.key).expect("movie draw image");
            check_frame_budget(2, image_bytes(image)?, 0)?;
            let revision = api.graph_image_revision(&item.key);
            if presenter.movie_texture.as_ref().is_some_and(|(key, _)| *key != item.key)
                && let Some((_, old)) = presenter.movie_texture.take()
            {
                renderer.remove_texture(old.handle.id);
            }
            match presenter.movie_texture.as_mut() {
                Some((_, cached)) if cached.revision != revision => {
                    cached.handle = renderer.update_opaque_rgba(&cached.handle, image)?;
                    cached.revision = revision;
                }
                Some(_) => {}
                None => {
                    presenter.movie_texture = Some((item.key.clone(), CachedGraphTexture {
                        handle: renderer.insert_opaque_rgba(image)?,
                        revision,
                        last_used_frame: presenter.frame_counter,
                        bytes: image.rgba.len(),
                    }));
                }
            }
            let (_, cached) = presenter.movie_texture.as_ref().expect("movie texture");
            commands.push(texture_command(&item, &cached.handle, graph_render_z(item.z)));
            }
        }
        commands
    } else {
        #[cfg(target_os = "macos")]
        renderer.release_movie_yuv();
        if let Some((_, old)) = presenter.movie_texture.take() {
            renderer.remove_texture(old.handle.id);
        }
        if presenter.scene.is_empty() { clear_frame() } else { presenter.scene.clone() }
    };
    presenter.schedule.commit(plan);
    Ok(Some(commands))
}

fn check_frame_budget(count: usize, texture_bytes: usize, text_bytes: usize) -> Result<()> {
    if count > MAX_FRAME_ITEMS
        || texture_bytes > MAX_FRAME_TEXTURE_BYTES
        || text_bytes > MAX_FRAME_TEXT_BYTES
    {
        return Err(EthornellError::Other(
            "frame presentation budget exceeded".into(),
        ));
    }
    Ok(())
}

fn image_bytes(image: &DecodedImage) -> Result<usize> {
    let bytes = (image.width as usize)
        .checked_mul(image.height as usize)
        .and_then(|n| n.checked_mul(4));
    match bytes {
        Some(bytes) if image.width > 0 && image.height > 0 && bytes == image.rgba.len() => {
            Ok(bytes)
        }
        _ => Err(EthornellError::Other(
            "invalid frame RGBA image dimensions".into(),
        )),
    }
}

fn validate_text(text: &str, size: f32) -> Result<()> {
    if !size.is_finite() || !(0.0..=1024.0).contains(&size) || text.len() > 256 * 1024 {
        return Err(EthornellError::Other(
            "frame text raster budget exceeded".into(),
        ));
    }
    Ok(())
}

/// One compositor for the window and host-driven frontends. Texture revisions,
/// flattened display priority, bitmap alpha/blending, clipped text and ruby all
/// originate in the same native display tree.
fn prepare_scene_frame(
    renderer: &mut Renderer<'_>,
    api: &mut RuntimeTraceApi,
    textures: &mut BTreeMap<String, CachedGraphTexture>,
    frame_counter: u64,
) -> Result<Vec<RenderCommand>> {
    // Validate source budgets before changing caches or submitting any work.
    // Renderer owns backend/device-specific texture-size checks.
    check_frame_budget(
        api.graph_layers.len().saturating_add(api.text_nodes.len()),
        0,
        0,
    )?;
    if !api.uses_single_copy_images() {
        api.materialize_active_draw_images();
    }
    let mut items = api.graph_output_draw_items();
    items.extend(api.native_control_draw_items());
    #[cfg(all(target_os = "macos", not(feature = "console")))]
    let filters = api.metal_filter_specs(&items).unwrap_or_default();
    #[cfg(all(target_os = "macos", not(feature = "console")))]
    let gpu_filter_keys = filters.iter().map(|(key, _, _)| key.as_str()).collect::<BTreeSet<_>>();
    for item in &items {
        let up_to_date = textures
            .get(&item.key)
            .is_some_and(|cached| cached.revision == api.graph_image_revision(&item.key));
        if !up_to_date && !api.graph_images.contains_key(&item.key) {
            api.ensure_graph_image_materialized(&item.key);
        }
    }
    #[cfg(all(target_os = "macos", not(feature = "console")))]
    for (_, _, mask) in &filters {
        if let Some(key) = mask {
            let up_to_date = textures
                .get(key)
                .is_some_and(|cached| cached.revision == api.graph_image_revision(key));
            if !up_to_date && !api.graph_images.contains_key(key) {
                api.ensure_graph_image_materialized(key);
            }
        }
    }
    let mut used = items.iter().map(|item| item.key.clone()).collect::<BTreeSet<_>>();
    #[cfg(all(target_os = "macos", not(feature = "console")))]
    used.extend(filters.iter().filter_map(|(_, _, mask)| mask.clone()));
    #[cfg(all(target_os = "macos", not(feature = "console")))]
    let crossfades = used
        .iter()
        .filter_map(|key| {
            api.metal_crossfades
                .get(key.as_str())
                .cloned()
                .map(|state| (key.clone(), state))
        })
        .collect::<BTreeMap<_, _>>();
    #[cfg(all(target_os = "macos", not(feature = "console")))]
    for fade in crossfades.values() {
        for dep in [fade.primary.clone(), fade.secondary.clone()] {
            let up_to_date = textures
                .get(&dep)
                .is_some_and(|cached| cached.revision == api.graph_image_revision(&dep));
            if !up_to_date && !api.graph_images.contains_key(&dep) {
                api.ensure_graph_image_materialized(&dep);
            }
            used.insert(dep);
        }
    }
    let mut texture_bytes = 0usize;
    for key in &used {
        #[cfg(all(target_os = "macos", not(feature = "console")))]
        if gpu_filter_keys.contains(key.as_str()) {
            continue;
        }
        if let Some(image) = api.graph_images.get(key.as_str()) {
            texture_bytes = texture_bytes.saturating_add(image_bytes(image)?);
        } else if let Some(cached) = textures.get(key.as_str()) {
            texture_bytes = texture_bytes.saturating_add(cached.bytes);
        }
    }
    #[cfg(all(target_os = "macos", not(feature = "console")))]
    for fade in crossfades.values() {
        let (width, height) = fade.dimensions;
        texture_bytes = texture_bytes.saturating_add(width as usize * height as usize * 4);
    }
    let mut text_bytes = 0usize;
    let mut command_count = items.len().saturating_add(1);
    for node in api
        .text_nodes
        .values()
        .filter(|node| api.should_draw_text_node(node))
    {
        validate_text(&node.text, node.size)?;
        if node.style_spans.len() > MAX_FRAME_ITEMS || node.ruby_spans.len() > MAX_FRAME_ITEMS {
            return Err(EthornellError::Other(
                "frame text span budget exceeded".into(),
            ));
        }
        text_bytes = text_bytes.saturating_add(node.text.len());
        command_count = command_count
            .saturating_add(2)
            .saturating_add(node.ruby_spans.len().saturating_mul(2));
        for ruby in &node.ruby_spans {
            text_bytes = text_bytes.saturating_add(ruby.reading.len());
            if ruby.reading.len() > 256 * 1024 {
                return Err(EthornellError::Other(
                    "frame ruby text budget exceeded".into(),
                ));
            }
        }
    }
    check_frame_budget(command_count, texture_bytes, text_bytes.saturating_mul(2))?;
    // Console backends have finite texture slots that can fill before the
    // byte budget is reached. Free unused slots before uploading this scene.
    // The desktop grace window avoids reuploading sprites that flicker.
    let retain_idle_textures =
        !cfg!(any(feature = "console", target_os = "horizon", target_os = "vita"));
    let obsolete = textures
        .iter()
        .filter(|(k, cached)| {
            !used.contains(k.as_str())
                && (!retain_idle_textures
                    || (!api.graph_images.contains_key(k.as_str())
                        && !api.lazy_graph_images.contains_key(k.as_str()))
                    || frame_counter.saturating_sub(cached.last_used_frame)
                        > TEXTURE_CACHE_GRACE_FRAMES)
        })
        .map(|(k, _)| k.clone())
        .collect::<Vec<_>>();
    for key in obsolete {
        if let Some(cached) = textures.remove(&key) {
            renderer.remove_texture(cached.handle.id);
        }
    }
    for key in &used {
        #[cfg(all(target_os = "macos", not(feature = "console")))]
        if gpu_filter_keys.contains(key.as_str()) {
            // This is a draw-order marker, not a CPU-rendered filter bitmap.
            if let Some(cached) = textures.get_mut(key.as_str()) {
                cached.last_used_frame = frame_counter;
            } else {
                let marker = DecodedImage { width: 1, height: 1, rgba: vec![255; 4] };
                textures.insert(key.clone(), CachedGraphTexture {
                    handle: renderer.insert_opaque_rgba(&marker)?,
                    revision: 0,
                    last_used_frame: frame_counter,
                    bytes: marker.rgba.len(),
                });
            }
            continue;
        }
        let revision = api.graph_image_revision(key);
        if let Some(cached) = textures.get_mut(key.as_str())
            && cached.revision == revision
        {
            cached.last_used_frame = frame_counter;
            api.release_uploaded_archive_image(key);
            continue;
        }
        let Some(image) = api.graph_images.get(key.as_str()) else {
            continue;
        };
        let bytes = image.rgba.len();
        match textures.get_mut(key.as_str()) {
            Some(cached) if cached.revision != revision => {
                cached.handle = renderer.update_rgba(&cached.handle, image)?;
                cached.revision = revision;
                cached.last_used_frame = frame_counter;
                cached.bytes = bytes;
            }
            Some(cached) => {
                cached.last_used_frame = frame_counter;
            }
            None => {
                textures.insert(
                    key.clone(),
                    CachedGraphTexture {
                        handle: renderer.insert_rgba(image)?,
                        revision,
                        last_used_frame: frame_counter,
                        bytes,
                    },
                );
            }
        }
        api.release_uploaded_archive_image(key);
    }
    #[cfg(all(target_os = "macos", not(feature = "console")))]
    for (key, fade) in &crossfades {
        let revision = api.graph_image_revision(key);
        if let Some(cached) = textures.get_mut(key.as_str())
            && cached.revision == revision
        {
            cached.last_used_frame = frame_counter;
            continue;
        }
        let primary = &textures[&fade.primary].handle;
        let secondary = &textures[&fade.secondary].handle;
        let previous = textures.get(key.as_str()).map(|cache| &cache.handle);
        let handle = renderer.compose_crossfade(previous, primary, secondary, fade.format, fade.level)?;
        let (width, height) = fade.dimensions;
        textures.insert(key.clone(), CachedGraphTexture {
            handle, revision, last_used_frame: frame_counter,
            bytes: width as usize * height as usize * 4,
        });
    }
    let mut cached_bytes: usize = textures.values().map(|c| c.bytes).sum();
    if cached_bytes > MAX_FRAME_TEXTURE_BYTES {
        let mut unused_lru = textures
            .iter()
            .filter(|(k, _)| !used.contains(k.as_str()))
            .map(|(k, c)| (c.last_used_frame, k.clone()))
            .collect::<Vec<_>>();
        unused_lru.sort_unstable_by_key(|(frame, _)| *frame);
        for (_, key) in unused_lru {
            if cached_bytes <= MAX_FRAME_TEXTURE_BYTES {
                break;
            }
            if let Some(cached) = textures.remove(&key) {
                cached_bytes = cached_bytes.saturating_sub(cached.bytes);
                renderer.remove_texture(cached.handle.id);
            }
        }
    }
    let commands = compose_commands(api, items, textures)?;
    #[cfg(all(target_os = "macos", not(feature = "console")))]
    let commands = {
        let mut renderer_filters = BTreeMap::new();
        for (key, mut filter, mask) in filters {
            if let Some(mask) = mask {
                filter.mask = textures.get(&mask).map(|c| c.handle.id);
                if filter.mask.is_none() {
                    filter.mode = -1;
                }
            }
            renderer_filters.insert(textures[&key].handle.id, filter);
        }
        // A native filter's input is the bitmap display prefix. Formatted text
        // has a separate host draw; a full-screen filter replaced text below it.
        let filter_depth = commands.iter().filter_map(|command| match command {
            RenderCommand::DrawTexture { texture, z, .. } if renderer_filters.contains_key(texture) => Some(*z),
            _ => None,
        }).max();
        let mut commands = commands;
        if let Some(depth) = filter_depth {
            commands.retain(|command| !matches!(command, RenderCommand::DrawText { z, .. } if *z < depth));
        }
        renderer.set_screen_filters(renderer_filters);
        commands
    };
    Ok(commands)
}

fn compose_commands(
    api: &RuntimeTraceApi,
    items: Vec<crate::graph::RuntimeGraphDrawItem>,
    textures: &BTreeMap<String, CachedGraphTexture>,
) -> Result<Vec<RenderCommand>> {
    let mut commands = vec![RenderCommand::Clear {
        color: [0.0, 0.0, 0.0, 1.0],
    }];
    let mut flattened_z = i32::MIN;
    for item in items {
        let Some(cached) = textures.get(&item.key) else {
            continue;
        };
        let texture = &cached.handle;
        // Preserve the recovered BackF exception for projected Sprite 5/6:
        // stable renderer z sorting must not undo native display-tree order.
        flattened_z = item.z.max(flattened_z);
        commands.push(texture_command(&item, texture, graph_render_z(flattened_z)));
    }
    let mut emitted_bilingual_subtitles = std::collections::BTreeSet::new();
    for node in api
        .text_nodes
        .values()
        .filter(|n| api.should_draw_text_node(n))
        .flat_map(|n| api.presentation_text_nodes(n))
    {
        // compose_commands is also exercised without a GPU in regression tests.
        validate_text(&node.text, node.size)?;
        let parent = node
            .target_surface
            .filter(|s| api.graph_surfaces.contains_key(s))
            .map(|s| {
                let (x, y) = api.surface_world_position(s);
                (x, y, api.surface_display_opacity(s))
            })
            .unwrap_or((0.0, 0.0, 1.0));
        let layout = api.formatted_text_layout(&node);
        // Laid-out (window) text starts a line every `layout.line_height`,
        // as the CPU compositor and the ruby above it do.
        let node_line_height = node.formatted_layout.then_some(layout.line_height);
        let x = parent.0 + node.x;
        let cursor_y = parent.1 + node.y;
        let y = cursor_y + layout.body_y_offset;
        let clip = node
            .target_surface
            .and_then(|s| api.surface_chain_clip(s))
            .map(|c| [c.x, c.y, c.width, c.height]);
        let size = node.size.max(12.0);
        let mut color = node.color;
        color[3] *= parent.2;
        let z = text_render_z(node.z);
        let styles = api
            .text_node_style_spans(&node)
            .iter()
            .map(|s| TextStyleSpan {
                start_char: s.start_char,
                end_char: s.end_char,
                packed_rgb: s.style.packed_rgb,
                bold: s.style.bold,
                italic: s.style.italic,
            })
            .collect::<Vec<_>>();
        let shadow_styles = styles
            .iter()
            .map(|s| TextStyleSpan {
                packed_rgb: None,
                ..*s
            })
            .collect::<Vec<_>>();
        let node_shadow = api.text_node_shadow(&node);
        let mut glow = None;
        match node_shadow {
            TextNodeShadow::Message(Some(effect)) if effect.mode == 2 => {
                glow = Some(TextGlow {
                    radius_x: effect.dx.max(0) as u32,
                    radius_y: effect.dy.max(0) as u32,
                    rgb: [
                        (effect.rgb >> 16) as u8,
                        (effect.rgb >> 8) as u8,
                        effect.rgb as u8,
                    ],
                    concentration: effect.concentration.max(0) as u32,
                });
            }
            TextNodeShadow::Message(Some(effect)) => {
                commands.push(RenderCommand::DrawText {
                    text: node.text.clone(),
                    x: x + effect.dx as f32,
                    y: y + effect.dy as f32,
                    color: [
                        ((effect.rgb >> 16) & 0xff) as f32 / 255.0,
                        ((effect.rgb >> 8) & 0xff) as f32 / 255.0,
                        (effect.rgb & 0xff) as f32 / 255.0,
                        color[3] * effect.concentration as f32 / 256.0,
                    ],
                    size,
                    line_height: node_line_height,
                    styles: shadow_styles,
                    glow: None,
                    clip,
                    z,
                });
            }
            TextNodeShadow::Message(None) => {}
            TextNodeShadow::Default(_) => {
                if let Some((dx, dy, alpha)) = api.graph_defaults.shadow_for_height(size) {
                    commands.push(RenderCommand::DrawText {
                        text: node.text.clone(),
                        x: x + dx as f32,
                        y: y + dy as f32,
                        color: [0.0, 0.0, 0.0, color[3] * alpha],
                        size,
                        line_height: node_line_height,
                        styles: shadow_styles,
                        glow: None,
                        clip,
                        z,
                    });
                }
            }
        }
        commands.push(RenderCommand::DrawText {
            text: node.text.clone(),
            x,
            y,
            color,
            size,
            line_height: node_line_height,
            styles,
            glow,
            clip,
            z,
        });
        let mut positioned = (*node).clone();
        positioned.x = x;
        positioned.y = cursor_y;
        let ruby_color = crate::bilingual::resolve_ruby_color(color, api.ruby_color_override);
        let ruby_glow = match node_shadow {
            TextNodeShadow::Message(_) => crate::bilingual::resolve_ruby_glow(color, node_shadow),
            TextNodeShadow::Default(_) => {
                if api.bilingual_dict.is_some()
                    && api.bilingual_mode != crate::bilingual::BilingualMode::Original
                {
                    crate::bilingual::resolve_ruby_glow(color, node_shadow)
                } else {
                    None
                }
            }
        };
        for (ruby, rx, ry, rsize) in text::ruby_draw_runs(&positioned, layout) {
            validate_text(&ruby, rsize)?;
            if ruby_glow.is_none()
                && let TextNodeShadow::Default(_) = node_shadow
                && let Some((dx, dy, alpha)) = api.graph_defaults.shadow_for_height(rsize)
            {
                commands.push(RenderCommand::DrawText {
                    text: ruby.clone(),
                    x: rx + dx as f32,
                    y: ry + dy as f32,
                    color: [0.0, 0.0, 0.0, color[3] * alpha],
                    size: rsize,
                    line_height: None,
                    styles: Vec::new(),
                    glow: None,
                    clip,
                    z,
                });
            }
            commands.push(RenderCommand::DrawText {
                text: ruby,
                x: rx,
                y: ry,
                color: ruby_color,
                size: rsize,
                line_height: None,
                styles: Vec::new(),
                glow: ruby_glow,
                clip,
                z,
            });
        }
        // Secondary Chinese subtitle in Bilingual mode (Japanese-primary UX).
        if api.bilingual_mode == crate::bilingual::BilingualMode::Bilingual
            && let Some(surface_id) = node.target_surface
            && emitted_bilingual_subtitles.insert(surface_id)
            && let Some(page) = api.message_pages.get(&surface_id)
            && let Some(cn) = page.active_cn_subtitle.as_deref()
            && !cn.is_empty()
            && let Some(surface) = api.graph_surfaces.get(&surface_id)
        {
            let box_width = (surface.valid_right - surface.valid_left + 1).max(320) as f32;
            let box_height = (surface.valid_bottom - surface.valid_top + 1).max(80) as f32;
            let (cn_color, cn_glow) = crate::bilingual::resolve_cn_subtitle_style(color);
            if box_height <= 350.0 {
                // ADV message box: place Chinese cleanly beneath the Japanese lines.
                // Use the full wrapped page line count so CN stays steady during reveal.
                let jp_lines = page
                    .wrapped_line_count
                    .max(node.text.split('\n').count())
                    .max(1) as f32;
                let jp_bottom = y + (jp_lines - 1.0) * layout.line_height + size;
                let box_bottom = parent.1 + surface.valid_bottom as f32 + 1.0;
                let mut cn_size = (size * 0.76).clamp(18.0, 22.0);
                let mut cn_line_height = (cn_size * 1.24).round();
                let mut gap = if jp_lines <= 1.0 { 12.0 } else { 8.0 };
                let (mut wrapped_cn, mut cn_lines) =
                    crate::bilingual::wrap_subtitle_text(cn, box_width, cn_size);
                if jp_bottom + gap + cn_lines as f32 * cn_line_height > box_bottom + 4.0 {
                    cn_size = 19.0;
                    cn_line_height = 23.0;
                    gap = 5.0;
                    let res = crate::bilingual::wrap_subtitle_text(cn, box_width, cn_size);
                    wrapped_cn = res.0;
                    cn_lines = res.1;
                }
                let cn_y = (jp_bottom + gap)
                    .min((box_bottom + 4.0 - cn_lines as f32 * cn_line_height).max(jp_bottom + 2.0));
                if validate_text(&wrapped_cn, cn_size).is_ok() {
                    commands.push(RenderCommand::DrawText {
                        text: wrapped_cn,
                        x: parent.0 + surface.valid_left as f32,
                        y: cn_y,
                        color: cn_color,
                        size: cn_size,
                        line_height: Some(cn_line_height),
                        styles: Vec::new(),
                        glow: Some(cn_glow),
                        clip: None,
                        z,
                    });
                }
            } else {
                // Full-screen NVL narration: keep the poetic JP page clean and
                // pin the active line's Chinese translation in a calm footer band.
                let cn_size = 21.5;
                let cn_line_height = 27.0;
                let (wrapped_cn, cn_lines) =
                    crate::bilingual::wrap_subtitle_text(cn, 920.0, cn_size);
                let cn_y = (896.0 - cn_lines as f32 * cn_line_height).max(800.0);
                if validate_text(&wrapped_cn, cn_size).is_ok() {
                    commands.push(RenderCommand::DrawText {
                        text: wrapped_cn,
                        x: 180.0,
                        y: cn_y,
                        color: cn_color,
                        size: cn_size,
                        line_height: Some(cn_line_height),
                        styles: Vec::new(),
                        glow: Some(cn_glow),
                        clip: None,
                        z,
                    });
                }
            }
        }
    }
    // Retina 2x GPU overlays for Graph92:9C text composited onto windows (e.g. speaker names).
    for (&window_id, overlays) in &api.window_text_overlays {
        if !api.graph_object_is_drawable(window_id) {
            continue;
        }
        let Some(surface) = api.graph_surfaces.get(&window_id) else {
            continue;
        };
        let (wx, wy) = api.surface_world_position(window_id);
        let opacity = api.surface_display_opacity(window_id);
        if opacity <= 0.001 {
            continue;
        }
        let z = text_render_z(surface.z);
        let clip = api
            .surface_chain_clip(window_id)
            .map(|c| [c.x, c.y, c.width, c.height]);
        for ov in overlays {
            if validate_text(&ov.text, ov.size).is_err() {
                continue;
            }
            let color = [ov.color[0], ov.color[1], ov.color[2], ov.color[3] * opacity];
            let glow = ov.shadow.filter(|s| s.mode == 2).map(|effect| TextGlow {
                radius_x: effect.dx.max(0) as u32,
                radius_y: effect.dy.max(0) as u32,
                rgb: [
                    (effect.rgb >> 16) as u8,
                    (effect.rgb >> 8) as u8,
                    effect.rgb as u8,
                ],
                concentration: effect.concentration.max(0) as u32,
            });
            let draw_x = wx + ov.x;
            let draw_y = wy + ov.y + ((38.0 - ov.size) * 0.35).max(0.0);
            commands.push(RenderCommand::DrawText {
                text: ov.text.clone(),
                x: draw_x,
                y: draw_y,
                color,
                size: ov.size,
                line_height: None,
                styles: Vec::new(),
                glow,
                clip,
                z,
            });
            if api.bilingual_mode != crate::bilingual::BilingualMode::Original
                && let Some(spans) = api
                    .bilingual_dict
                    .as_ref()
                    .and_then(|dict| dict.lookup_speaker(&ov.text))
            {
                let ruby_size = (ov.size * 0.40).clamp(11.5, 13.5);
                let ruby_color = crate::bilingual::resolve_ruby_color(color, api.ruby_color_override);
                let ruby_glow = crate::bilingual::resolve_ruby_glow(
                    color,
                    TextNodeShadow::Message(ov.shadow),
                );
                let mut runs: Vec<(String, f32, f32, f32)> = spans
                    .iter()
                    .map(|span| {
                        let start_w = span.start_char as f32 * ov.size;
                        let body_w = (span.end_char - span.start_char) as f32 * ov.size;
                        let reading_w = span.reading.chars().count() as f32 * ruby_size;
                        let rx = draw_x + start_w + (body_w - reading_w) * 0.5;
                        let ry = draw_y - ruby_size - 1.0;
                        (span.reading.clone(), rx, ry, ruby_size)
                    })
                    .collect();
                crate::bilingual::deoverlap_ruby_runs(&mut runs);
                for (ruby, rx, ry, rsize) in runs {
                    if validate_text(&ruby, rsize).is_ok() {
                        commands.push(RenderCommand::DrawText {
                            text: ruby,
                            x: rx,
                            y: ry,
                            color: ruby_color,
                            size: rsize,
                            line_height: None,
                            styles: Vec::new(),
                            glow: ruby_glow,
                            clip,
                            z,
                        });
                    }
                }
            }
        }
    }
    // Bilingual choice banner overlays (furigana + Chinese translation for untranslated choice images).
    if api.bilingual_mode != crate::bilingual::BilingualMode::Original
        && let Some(dict) = api.bilingual_dict.as_ref()
    {
        for (&object, input) in &api.graph_input_objects {
            if !input.is_running() || !api.graph_object_is_drawable(input.layer) {
                continue;
            }
            let Some(surface) = api.graph_surfaces.get(&input.layer) else {
                continue;
            };
            let opacity = api.surface_display_opacity(input.layer);
            if opacity <= 0.05 {
                continue;
            }
            let z = text_render_z(surface.z);
            let (wx, wy) = api.surface_world_position(input.layer);
            for region in &input.descriptor.regions {
                let Some(src_name) = api.bitmap_source_names.get(&region.normal_resource) else {
                    continue;
                };
                let Some(choice) = dict.lookup_choice(src_name) else {
                    continue;
                };
                let (ix, iy) = api
                    .graph_layers
                    .iter()
                    .find_map(|(&id, layer)| {
                        (layer.hit_id == region.ordinal
                            && api.surface_controls.contains_layer_for_owner(
                                crate::SurfaceControlOwner::InputObject(object),
                                id,
                            ))
                        .then(|| {
                            let (lx, ly, _) = api.layer_world_transform(id, layer);
                            (lx, ly)
                        })
                    })
                    .unwrap_or((wx + region.x as f32, wy + region.y as f32));
                // Printed choice banner text sits at ~(ix + 112, iy + 13) with ~32px glyph pitch.
                let text_x = ix + 112.0;
                let ruby_size = 12.5;
                let ruby_color = [156.0 / 255.0, 210.0 / 255.0, 255.0 / 255.0, opacity];
                let dark_halo = TextGlow {
                    radius_x: 1,
                    radius_y: 1,
                    rgb: [10, 14, 24],
                    concentration: 245,
                };
                let mut runs: Vec<(String, f32, f32, f32)> = choice
                    .ruby_spans
                    .iter()
                    .map(|span| {
                        let start_w = span.start_char as f32 * 32.0;
                        let body_w = (span.end_char - span.start_char) as f32 * 32.0;
                        let reading_w = span.reading.chars().count() as f32 * ruby_size;
                        let rx = text_x + start_w + (body_w - reading_w) * 0.5;
                        let ry = iy - 7.0;
                        (span.reading.clone(), rx, ry, ruby_size)
                    })
                    .collect();
                crate::bilingual::deoverlap_ruby_runs(&mut runs);
                for (ruby, rx, ry, rsize) in runs {
                    if validate_text(&ruby, rsize).is_ok() {
                        commands.push(RenderCommand::DrawText {
                            text: ruby,
                            x: rx,
                            y: ry,
                            color: ruby_color,
                            size: rsize,
                            line_height: None,
                            styles: Vec::new(),
                            glow: Some(dark_halo),
                            clip: None,
                            z,
                        });
                    }
                }
                if api.bilingual_mode == crate::bilingual::BilingualMode::Bilingual
                    && !choice.cn.is_empty()
                    && validate_text(&choice.cn, 21.0).is_ok()
                {
                    commands.push(RenderCommand::DrawText {
                        text: choice.cn.clone(),
                        x: text_x,
                        y: iy + 63.0,
                        color: [248.0 / 255.0, 250.0 / 255.0, 252.0 / 255.0, opacity * 0.96],
                        size: 21.0,
                        line_height: None,
                        styles: Vec::new(),
                        glow: Some(dark_halo),
                        clip: None,
                        z,
                    });
                }
            }
        }
    }
    for (text, x, y, size) in api.user_modeless_dialog_text_lines() {
        validate_text(&text, size)?;
        check_frame_budget(commands.len().saturating_add(2), 0, 0)?;
        commands.push(RenderCommand::DrawText {
            text: text.clone(),
            x: x + 2.0,
            y: y + 2.0,
            color: [0.0, 0.0, 0.0, 0.9],
            size,
            line_height: None,
            styles: Vec::new(),
            glow: None,
            clip: None,
            z: 29_999,
        });
        commands.push(RenderCommand::DrawText {
            text,
            x,
            y,
            color: [0.95, 0.95, 0.95, 1.0],
            size,
            line_height: None,
            styles: Vec::new(),
            glow: None,
            clip: None,
            z: 30_000,
        });
    }
    // Count generated shadows/ruby as well, before Renderer clones/rasterizes.
    let mut text_bytes = 0usize;
    for command in &commands {
        if let RenderCommand::DrawText { text, size, .. } = command {
            validate_text(text, *size)?;
            text_bytes = text_bytes.saturating_add(text.len());
        }
    }
    check_frame_budget(commands.len(), 0, text_bytes)?;
    Ok(commands)
}

fn texture_command(
    item: &crate::graph::RuntimeGraphDrawItem,
    texture: &TextureHandle,
    z: i32,
) -> RenderCommand {
    RenderCommand::DrawTexture {
        texture: texture.id,
        x: item.x,
        y: item.y,
        width: item.width,
        height: item.height,
        src_x: item.src_x / texture.width as f32,
        src_y: item.src_y / texture.height as f32,
        src_width: item.src_width / texture.width as f32,
        src_height: item.src_height / texture.height as f32,
        opacity: item.opacity,
        ignore_source_alpha: item.ignore_source_alpha,
        blend_mode: item.blend_mode,
        rotation_degrees: item.rotation_degrees,
        destination_quad: item.destination_quad,
        linear_sampling: item.linear_sampling,
        clip: item.clip.map(|c| [c.x, c.y, c.width, c.height]),
        z,
    }
}

/// Renderer depth of a graph object at native priority `z`; depths 0 and 1
/// are below every graph object.
fn graph_render_z(z: i32) -> i32 {
    2i32.saturating_add(z)
}

/// Renderer depth of a text node at priority `z`: the depth of the images at
/// that priority. Text is submitted after the images and the renderer sorts
/// stably, so a window's text lands on its own background and under objects
/// of higher priority, as in the target, where a window composes its text
/// into its own surface. Shadows and ruby keep their order by submission.
fn text_render_z(z: i32) -> i32 {
    graph_render_z(z)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{RuntimeClipRect, RuntimeGraphDrawItem};

    #[test]
    fn window_text_is_drawn_over_its_window_and_under_higher_priorities() {
        // A message window at priority 117: its background is an image at
        // that priority and its text a node at the same priority. The text
        // was drawn at depth 117, under the background at 119; through a
        // half-transparent background black text vanished.
        let window_priority = 117;
        let background = graph_render_z(window_priority);
        let text = text_render_z(window_priority);
        // Equal depth: the text, submitted later, is drawn after it.
        assert_eq!(text, background);
        assert!(text > graph_render_z(window_priority - 1));
        assert!(text < graph_render_z(window_priority + 1));
    }

    fn api() -> RuntimeTraceApi {
        RuntimeTraceApi::new(ResourceManager::open_game(env!("CARGO_MANIFEST_DIR")).unwrap())
    }

    fn item(z: i32) -> RuntimeGraphDrawItem {
        RuntimeGraphDrawItem {
            owner_object: None,
            key: "test".into(),
            x: 10.0,
            y: 20.0,
            width: 12.0,
            height: 14.0,
            src_x: 2.0,
            src_y: 3.0,
            src_width: 6.0,
            src_height: 7.0,
            opacity: 0.5,
            ignore_source_alpha: true,
            rotation_degrees: 30.0,
            destination_quad: Some([[1.0, 2.0], [1.0, 4.0], [3.0, 4.0], [3.0, 2.0]]),
            linear_sampling: false,
            clip: Some(RuntimeClipRect {
                x: 1.0,
                y: 2.0,
                width: 3.0,
                height: 4.0,
            }),
            z,
            blend_mode: 3,
            order_serial: 0,
            hit_id: 0,
        }
    }

    #[test]
    fn shared_commands_preserve_native_order_sampling_clip_and_blend() {
        let textures = BTreeMap::from([(
            "test".into(),
            CachedGraphTexture {
                handle: TextureHandle {
                    id: 7,
                    width: 20,
                    height: 30,
                },
                revision: 1,
                last_used_frame: 0,
                bytes: 20 * 30 * 4,
            },
        )]);
        let commands =
            compose_commands(&api(), vec![item(100), item(40), item(i32::MAX)], &textures).unwrap();
        let mut zs = Vec::new();
        for command in commands.into_iter().skip(1) {
            let RenderCommand::DrawTexture {
                texture,
                x,
                y,
                src_x,
                src_y,
                src_width,
                src_height,
                opacity,
                ignore_source_alpha,
                blend_mode,
                rotation_degrees,
                destination_quad,
                linear_sampling,
                clip,
                z,
                ..
            } = command
            else {
                panic!("texture command");
            };
            assert_eq!((texture, x, y), (7, 10.0, 20.0));
            assert_eq!(
                (src_x, src_y, src_width, src_height),
                (0.1, 0.1, 0.3, 7.0 / 30.0)
            );
            assert_eq!(
                (opacity, ignore_source_alpha, blend_mode, rotation_degrees),
                (0.5, true, 3, 30.0)
            );
            assert_eq!(destination_quad, item(0).destination_quad);
            assert!(!linear_sampling);
            assert_eq!(clip, Some([1.0, 2.0, 3.0, 4.0]));
            zs.push(z);
        }
        assert_eq!(zs, vec![102, 102, i32::MAX]);
    }

    #[test]
    fn malformed_images_and_frame_budgets_are_errors() {
        assert!(
            image_bytes(&DecodedImage {
                width: u32::MAX,
                height: u32::MAX,
                rgba: vec![]
            })
            .is_err()
        );
        assert!(
            image_bytes(&DecodedImage {
                width: 1,
                height: 1,
                rgba: vec![0; 3]
            })
            .is_err()
        );
        assert!(check_frame_budget(MAX_FRAME_ITEMS + 1, 0, 0).is_err());
        assert!(check_frame_budget(0, MAX_FRAME_TEXTURE_BYTES + 1, 0).is_err());
        assert!(check_frame_budget(0, 0, MAX_FRAME_TEXT_BYTES + 1).is_err());
        assert!(validate_text("test", f32::NAN).is_err());
        assert!(validate_text("test", f32::INFINITY).is_err());
    }

    #[test]
    fn window_text_lines_are_the_window_pitch_apart() {
        // Wonderful Everyday's message window: font 28 and Graph91:89
        // spacing 25 make a line every 35 pixels (sub_42C4C0); the GPU drew
        // lines at the font's own height (about 28 pixels).
        let mut api = api();
        let window = api.alloc_window_surface(1280, 300).unwrap();
        api.set_graph_object_draw_enabled(window, true);
        api.graph_surfaces.get_mut(&window).unwrap().line_spacing_percent = 25;
        api.surface_text_states.entry(window).or_default().font_size = 28;
        api.start_native_message("ab\ncd".into(), Some(window));
        api.reveal_text_on_input();
        let commands = compose_commands(&api, Vec::new(), &BTreeMap::new()).unwrap();
        let pitches = commands
            .iter()
            .filter_map(|command| match command {
                RenderCommand::DrawText {
                    text, line_height, ..
                } if text == "ab\ncd" => Some(*line_height),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert!(!pitches.is_empty());
        assert!(pitches.iter().all(|pitch| *pitch == Some(35.0)));
    }

    #[test]
    fn shared_text_keeps_surface_position_opacity_clip_shadow_and_ruby() {
        let mut api = api();
        let mut surface = crate::graph::RuntimeSurface::bitmap(1, 200.0, 100.0);
        surface.display_attached = true;
        surface.x = 10.0;
        surface.y = 20.0;
        surface.opacity = 0.5;
        api.graph_surfaces.insert(1, surface);
        api.graph_defaults.shadow_enabled = true;
        api.graph_defaults.configure_shadow(10, 10, 128);
        api.graph_defaults.text_style.ruby_height = 8;
        let node = crate::text::RuntimeTextNode {
            text: "日本".into(),
            enabled: true,
            owner_object: None,
            screen_attached: false,
            target_surface: Some(1),
            x: 4.0,
            y: 6.0,
            size: 20.0,
            line_height: 24.0,
            formatted_layout: true,
            color: [1.0, 0.8, 0.6, 0.8],
            z: 400,
            ruby_spans: vec![crate::text_anim::RuntimeRubySpan {
                start_char: 0,
                end_char: 2,
                reading: "にほん".into(),
            }],
            style_spans: Vec::new(),
        };
        let layout = api.formatted_text_layout(&node);
        api.text_nodes.insert(2, node.clone());
        let commands = compose_commands(&api, Vec::new(), &BTreeMap::new()).unwrap();
        assert_eq!(commands.len(), 5);
        let RenderCommand::DrawText {
            text,
            x,
            y,
            color,
            clip,
            z,
            ..
        } = &commands[2]
        else {
            panic!("body command");
        };
        assert_eq!(text, "日本");
        assert_eq!((*x, *y), (14.0, 26.0 + layout.body_y_offset));
        assert_eq!(color[3], 0.4);
        assert_eq!(*clip, Some([10.0, 20.0, 200.0, 100.0]));
        // Text, its shadow and its ruby share the depth of the images at
        // its priority and keep their order by submission.
        assert_eq!(*z, text_render_z(400));
        assert!(matches!(
            &commands[1],
            RenderCommand::DrawText { z: 402, .. }
        ));
        assert!(matches!(
            &commands[3],
            RenderCommand::DrawText { z: 402, .. }
        ));
        let RenderCommand::DrawText {
            text,
            color,
            clip,
            z,
            size,
            ..
        } = &commands[4]
        else {
            panic!("ruby command");
        };
        assert_eq!(text, "にほん");
        assert_eq!(color[3], 0.4);
        assert_eq!(*clip, Some([10.0, 20.0, 200.0, 100.0]));
        assert_eq!((*z, *size), (402, 8.0));
    }
}

#[cfg(all(test, feature = "console"))]
mod native_texture_cache_tests {
    use super::*;
    use ethornell_render::{FontProvider, NativeDraw, NativeGpu};
    use std::cell::Cell;

    const SWITCH_TEXTURE_SLOTS: u64 = 4096;
    thread_local! {
        static LIVE: Cell<u64> = const { Cell::new(0) };
        static NEXT: Cell<u64> = const { Cell::new(1) };
    }

    unsafe extern "C" fn create(_: u32, _: u32, _: *const u8) -> u64 {
        if LIVE.get() >= SWITCH_TEXTURE_SLOTS {
            return 0;
        }
        LIVE.set(LIVE.get() + 1);
        let current = NEXT.get();
        NEXT.set(current + 1);
        current
    }

    unsafe extern "C" fn update(_: u64, _: u32, _: u32, _: *const u8) -> i32 {
        0
    }
    unsafe extern "C" fn destroy(_: u64) {
        LIVE.set(LIVE.get() - 1);
    }
    unsafe extern "C" fn begin(_: *const f32) -> i32 {
        0
    }
    unsafe extern "C" fn draw(_: *const NativeDraw) -> i32 {
        0
    }
    unsafe extern "C" fn end() -> i32 {
        0
    }

    #[test]
    fn reclaims_idle_native_textures_before_upload_when_backend_is_full() {
        let manager = ResourceManager::open_game(env!("CARGO_MANIFEST_DIR")).unwrap();
        let mut api = RuntimeTraceApi::new(manager);
        let font = FontProvider::load_system_cjk_font().unwrap();
        let backend = NativeGpu {
            create,
            update,
            destroy,
            begin,
            draw,
            end,
        };
        let mut renderer = Renderer::new_native(1, 1, font, backend).unwrap();
        let mut textures = BTreeMap::new();
        let image = DecodedImage {
            width: 1,
            height: 1,
            rgba: vec![16, 32, 64, 255],
        };

        for id in 0..SWITCH_TEXTURE_SLOTS {
            let key = format!("verify:old:{id}");
            textures.insert(
                key.clone(),
                CachedGraphTexture {
                    handle: renderer.insert_rgba(&image).unwrap(),
                    revision: api.graph_image_revision(&key),
                    last_used_frame: 1,
                    bytes: 4,
                },
            );
            api.store_graph_image(key, image.clone());
        }

        api.store_graph_image("verify:new".into(), image);
        api.install_native_map_filter_layer(42, "verify:new".into(), 1, 1);
        assert_eq!(api.graph_output_draw_items().len(), 1);
        let commands = prepare_scene_frame(&mut renderer, &api, &mut textures, 2).unwrap();
        assert!(!commands.is_empty());
        assert!(textures.contains_key("verify:new"));
        assert_eq!(LIVE.get(), 1);
    }
}
