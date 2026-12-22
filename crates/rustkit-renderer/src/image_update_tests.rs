//! MEDIA-AVF §3.3, frames step 1a: `Renderer::update_image` writes a video's new frame
//! into the texture already under its key when the size is the same, and makes a new
//! texture only when the size differs. The test skips, loudly, where no adapter exists.

use super::*;

fn renderer() -> Option<Renderer> {
    let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
        backends: wgpu::Backends::all(),
        ..Default::default()
    });
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))?;
    let (device, queue) =
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default(), None))
            .ok()?;
    Renderer::new(
        Arc::new(device),
        Arc::new(queue),
        wgpu::TextureFormat::Bgra8Unorm,
    )
    .ok()
}

/// A 2x2 repeating image used to queue 86,400 quads for this viewport,
/// before any clip. A change of sampling mode must still split batches
/// even when both draws use the same URL.
#[test]
fn repeating_images_and_masks_do_not_expand_into_per_tile_geometry() {
    let Some(mut r) = renderer() else {
        eprintln!("SKIPPED: no wgpu adapter");
        return;
    };
    let key = "pattern.png";
    r.set_viewport_size(720, 480);
    let pixels = solid(2, 2, [40, 80, 160]);
    r.upload_image(key, 2, 2, &pixels).unwrap();
    r.upload_mask_image(key, 2, 2, &pixels).unwrap();
    let area = Rect::new(0.0, 0.0, 720.0, 480.0);
    let origin = (0.0, 0.0);
    for repeat in [BackgroundRepeat::Repeat, BackgroundRepeat::RepeatX, BackgroundRepeat::RepeatY, BackgroundRepeat::Round] {
        r.clear_batches();
        let start = std::time::Instant::now();
        r.draw_background_image(key, area, &BackgroundSize::Auto, origin, origin, &repeat);
        let count = r.image_vertices.len();
        eprintln!("{repeat:?} generated {count} vertices in {:?}", start.elapsed());
        assert_eq!(count, 4, "a repeated background is one quad");
        r.draw_background_image(key, area, &BackgroundSize::Auto, origin, origin, &BackgroundRepeat::NoRepeat);
        assert_eq!(r.image_runs.len(), 2, "the single image clamps its edges");
        r.draw_masked_color(key, Color::from_rgb(50, 100, 150), area, &BackgroundSize::Auto, origin, origin, repeat);
        assert_eq!(r.image_vertices.len(), 12, "the mask also adds just one quad");
    }
}

fn solid(w: u32, h: u32, rgb: [u8; 3]) -> Vec<u8> {
    (0..w * h)
        .flat_map(|_| [rgb[0], rgb[1], rgb[2], 255])
        .collect()
}

#[test]
fn a_frame_of_the_same_size_is_written_into_the_same_texture() {
    let Some(mut r) = renderer() else {
        eprintln!("SKIPPED: no wgpu adapter");
        return;
    };
    let key = "rustkit-video:7@1";
    r.update_image(key, 64, 48, &solid(64, 48, [255, 0, 0]))
        .unwrap();
    let first = r.texture_cache().get(key).unwrap().texture.clone();
    r.update_image(key, 64, 48, &solid(64, 48, [0, 255, 0]))
        .unwrap();
    assert!(
        r.texture_cache().get(key).unwrap().texture == first,
        "written in place"
    );
    // A resolution switch is a new texture, of the new size.
    r.update_image(key, 32, 24, &solid(32, 24, [0, 0, 255]))
        .unwrap();
    let cached = r.texture_cache().get(key).unwrap();
    assert!(cached.texture != first);
    assert_eq!((cached.width, cached.height), (32, 24));
    assert_eq!(cached.texture.size().width, 32);
    // A frame whose bytes do not match its size is refused, and the texture kept.
    assert!(r
        .update_image(key, 64, 48, &solid(32, 24, [0, 0, 0]))
        .is_err());
    assert_eq!(r.texture_cache().get(key).unwrap().width, 32);
}
