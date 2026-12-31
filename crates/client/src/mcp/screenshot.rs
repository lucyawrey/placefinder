use std::collections::VecDeque;
use std::time::Duration;

use bevy::camera::{ImageRenderTarget, RenderTarget};
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy::render::render_resource::TextureFormat;
use bevy::render::view::screenshot::{Screenshot, ScreenshotCaptured};
use bevy::ui::IsDefaultUiCamera;
use bevy::window::{PrimaryWindow, WindowOccluded};
use ui::UiRoot;

use super::scene::Scene;
use super::{Headless, Reply, Shot, TIMEOUT};
use crate::sheets::{OpenSheet, Sheet};
use crate::sky;
use crate::top_bar::Pieces;
use crate::views::Viewer;

/// What taking a screenshot needs.
#[derive(SystemParam)]
pub struct View<'w, 's> {
    window: Query<'w, 's, (Entity, &'static Window), With<PrimaryWindow>>,
    occluded: MessageReader<'w, 's, WindowOccluded>,
    /// Whether the window is fully covered, as winit last said. It says so on macOS and X11.
    covered: Local<'s, bool>,
    images: ResMut<'w, Assets<Image>>,
    offscreen: Query<'w, 's, (Entity, &'static mut Offscreen)>,
    /// Places' pages, which can be drawn without the app's own UI.
    pages: Query<'w, 's, Entity, (With<UiRoot>, Without<Pieces>, Without<UiTargetCamera>)>,
    sheet: Option<Res<'w, OpenSheet>>,
    headless: Option<Res<'w, Headless>>,
    time: Res<'w, Time>,
}

impl View<'_, '_> {
    /// Takes the waiting screenshots, each capturing the window as it shows. They wait
    /// while another camera borrows the UI, so the window and the screenshots get it back first,
    /// and while an agent is using it.
    pub fn screenshot(
        &mut self,
        commands: &mut Commands,
        waiting: &mut VecDeque<Shot>,
        scene: &Scene,
        ui_busy: bool,
    ) {
        let window = self.window.single().ok();
        for occluded in self.occluded.read() {
            if window.is_some_and(|(entity, _)| entity == occluded.window) {
                *self.covered = occluded.occluded;
            }
        }
        // A capture that never arrives would leave its camera rendering for good.
        for (camera, mut offscreen) in &mut self.offscreen {
            if self.time.elapsed() - offscreen.spawned > TIMEOUT {
                commands.entity(camera).despawn();
                for &page in &offscreen.pages {
                    commands.entity(page).try_remove::<UiTargetCamera>();
                }
                continue;
            }
            offscreen.frames += 1;
            if offscreen.frames < VIEWS_READY {
                continue;
            }
            let Some((target, reply)) = offscreen.capture.take() else {
                continue;
            };
            let mut send = sender(reply);
            let pages = std::mem::take(&mut offscreen.pages);
            // Bevy finds what draws to the target by its scale too, which `Screenshot::image` sets to 1.
            commands.spawn(Screenshot(target)).observe(
                move |captured: On<ScreenshotCaptured>, mut commands: Commands| {
                    send(&captured);
                    // The UI goes back to the window's camera.
                    commands.entity(camera).try_despawn();
                    for &page in &pages {
                        commands.entity(page).try_remove::<UiTargetCamera>();
                    }
                },
            );
        }
        let mut borrowed = ui_busy || !self.offscreen.is_empty();
        while !borrowed && let Some(Shot { chat, reply }) = waiting.pop_front() {
            let (Some((_, window)), Ok(eye)) = (window, scene.camera.single()) else {
                _ = reply.send(Err(place::Text::mcp_no_view.get().into()));
                continue;
            };
            if window.physical_width() == 0 || window.physical_height() == 0 {
                _ = reply.send(Err(place::Text::mcp_minimized.get().into()));
                continue;
            }
            // The Place's page is drawn without the chat, which leaves the window for a moment.
            let clean = chat && self.sheet.as_ref().is_some_and(|s| s.is(Sheet::Chat));
            if !*self.covered && !clean && self.headless.is_none() {
                let mut send = sender(reply);
                commands
                    .spawn(Screenshot::primary_window())
                    .observe(move |captured: On<ScreenshotCaptured>| send(&captured));
                continue;
            }
            // macOS doesn't draw a covered window, so a window capture would come back empty, and
            // without a window there's nothing to capture.
            // A camera following the player's renders into an image instead, borrowing the UI
            // while nobody can see the window.
            let image = self.images.add(Image::new_target_texture(
                window.physical_width(),
                window.physical_height(),
                TextureFormat::Rgba8UnormSrgb,
                None,
            ));
            let pages = match clean {
                true => self.pages.iter().collect(),
                false => Vec::new(),
            };
            // The window's own scale, so the UI is drawn at the size it has there.
            let target = RenderTarget::Image(ImageRenderTarget {
                handle: image,
                scale_factor: window.scale_factor(),
            });
            let mut camera = commands.spawn((
                Viewer,
                sky::camera(default()),
                Projection::custom(PerspectiveProjection::default()),
                target.clone(),
                eye.compute_transform(),
                scene.layers.single().cloned().unwrap_or_default(),
                Offscreen {
                    spawned: self.time.elapsed(),
                    frames: 0,
                    capture: Some((target, reply)),
                    pages: pages.clone(),
                },
            ));
            if !clean {
                camera.insert(IsDefaultUiCamera);
            }
            let camera = camera.id();
            for page in pages {
                commands.entity(page).insert(UiTargetCamera(camera));
            }
            borrowed = true;
        }
    }
}

/// The camera a screenshot renders with.
#[derive(Component)]
pub struct Offscreen {
    spawned: Duration,
    frames: u32,
    /// What to capture and who asked, until it's captured.
    capture: Option<(RenderTarget, Reply<Vec<u8>>)>,
    /// The pages it draws, which the window gets back.
    pages: Vec<Entity>,
}

/// Frames until a new camera's Portal views draw: they're made in the frame after the camera is.
const VIEWS_READY: u32 = 2;

/// Sends a capture to whoever asked for it.
fn sender(reply: Reply<Vec<u8>>) -> impl FnMut(&ScreenshotCaptured) + Send + Sync + 'static {
    let mut reply = Some(reply);
    move |captured| {
        if let Some(reply) = reply.take() {
            _ = reply.send(png(captured.image.clone()));
        }
    }
}

fn png(image: Image) -> Result<Vec<u8>, String> {
    let rgba = image
        .try_into_dynamic()
        .map_err(|e| e.to_string())?
        .to_rgba8();
    let mut bytes = Vec::new();
    rgba.write_to(
        &mut std::io::Cursor::new(&mut bytes),
        image::ImageFormat::Png,
    )
    .map_err(|e| e.to_string())?;
    Ok(bytes)
}
