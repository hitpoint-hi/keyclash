//! Native window placement in desktop coordinates.

use crate::i18n::messages as tr;
use eframe::egui::{self, Pos2, Rect, Vec2};

#[cfg(target_os = "macos")]
pub struct LookupModifierEvents {
    monitor: objc2::rc::Retained<objc2::runtime::AnyObject>,
    flags: std::rc::Rc<std::cell::RefCell<Vec<(u8, u8)>>>,
}

#[cfg(target_os = "macos")]
impl LookupModifierEvents {
    pub fn start() -> Option<Self> {
        use objc2_app_kit::{NSEvent, NSEventMask, NSEventModifierFlags};
        use std::{cell::RefCell, ptr::NonNull, rc::Rc};

        objc2::MainThreadMarker::new()?;
        let flags = Rc::new(RefCell::new(Vec::new()));
        let observed = Rc::clone(&flags);
        let inspect = block2::RcBlock::new(move |event: NonNull<NSEvent>| {
            // AppKit supplies a live event for the duration of the callback.
            let input = unsafe { event.as_ref() };
            if let Some(bit) = crate::keys::keycode_modifier(i64::from(input.keyCode()))
                && bit != crate::model::FN
            {
                let function = if input.modifierFlags().contains(NSEventModifierFlags::Function) { crate::model::FN } else { 0 };
                observed.borrow_mut().push((bit, function));
            }
            event.as_ptr()
        });
        // Return each event to AppKit unchanged. Winit omits Fn from its modifier state.
        let monitor = unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::FlagsChanged, &inspect) }?;
        Some(Self { monitor, flags })
    }

    pub fn take(&self) -> Vec<(u8, u8)> {
        std::mem::take(&mut *self.flags.borrow_mut())
    }
}

#[cfg(target_os = "macos")]
impl Drop for LookupModifierEvents {
    fn drop(&mut self) {
        // The handle comes from the local monitor registration above.
        unsafe { objc2_app_kit::NSEvent::removeMonitor(&self.monitor) };
    }
}

#[cfg(target_os = "macos")]
pub fn pick_rayconfig_file() -> Option<std::path::PathBuf> {
    use objc2_app_kit::{NSModalResponseOK, NSOpenPanel};
    use objc2_foundation::NSString;

    let mtm = objc2::MainThreadMarker::new()?;
    let panel = NSOpenPanel::openPanel(mtm);
    panel.setCanChooseFiles(true);
    panel.setCanChooseDirectories(false);
    panel.setAllowsMultipleSelection(false);
    let title = NSString::from_str(tr::raycast_panel_title());
    let message = NSString::from_str(tr::raycast_panel_help());
    panel.setTitle(Some(&title));
    panel.setMessage(Some(&message));
    if panel.runModal() == NSModalResponseOK {
        panel
            .URL()
            .and_then(|url| url.path())
            .map(|path| std::path::PathBuf::from(path.to_string()))
    } else {
        None
    }
}

#[cfg(not(target_os = "macos"))]
pub fn pick_rayconfig_file() -> Option<std::path::PathBuf> {
    None
}

pub fn peek_builder(rect: Rect, wants_focus: bool) -> egui::ViewportBuilder {
    egui::ViewportBuilder::default()
        .with_title(format!("Keyclash — {}", crate::panel::NAME))
        .with_inner_size(rect.size())
        .with_position(rect.min)
        .with_active(wants_focus)
        .with_decorations(false)
        .with_always_on_top()
        .with_resizable(true)
}

pub fn work_areas(ctx: &egui::Context) -> Vec<Rect> {
    #[cfg(target_os = "macos")]
    if let Some(mtm) = objc2::MainThreadMarker::new() {
        let screens = objc2_app_kit::NSScreen::screens(mtm);
        if let Some(primary) = screens.firstObject() {
            let frame = primary.frame();
            let top = frame.origin.y + frame.size.height;
            let areas: Vec<_> = screens.iter().map(|screen| {
                let frame = screen.visibleFrame();
                Rect::from_min_size(
                    egui::pos2(frame.origin.x as f32, (top - frame.origin.y - frame.size.height) as f32),
                    egui::vec2(frame.size.width as f32, frame.size.height as f32),
                ) / ctx.zoom_factor()
            }).filter(|r| r.is_finite() && r.is_positive()).collect();
            if !areas.is_empty() {
                return areas;
            }
        }
    }
    let size = ctx.input(|i| i.viewport().monitor_size).unwrap_or(egui::vec2(1512.0, 982.0));
    vec![Rect::from_min_size(Pos2::ZERO, size)]
}

pub fn peek_rect(saved: Option<Rect>, size_hint: Vec2, screens: &[Rect], anchor: Pos2) -> Rect {
    let fallback = screens.iter().find(|r| r.contains(anchor)).copied().unwrap_or(screens[0]);
    let saved = saved.filter(|r| r.is_finite() && r.is_positive());
    let screen = saved.and_then(|saved| {
        screens.iter().copied()
            .filter(|screen| screen.intersects(saved))
            .max_by(|a, b| a.intersect(saved).area().total_cmp(&b.intersect(saved).area()))
    }).unwrap_or(fallback);
    let size = match saved {
        Some(r) => r.size().min(screen.size()),
        None => size_hint.min(screen.size() * egui::vec2(crate::panel::WIDTH_SHARE, crate::panel::HEIGHT_SHARE)).round(),
    };
    let centered = screen.min + egui::vec2((screen.width() - size.x) / 2.0, (screen.height() - size.y) / 2.5);
    let pos = saved.filter(|r| screen.intersects(*r)).map(|r| r.min).unwrap_or(centered);
    let pos = egui::pos2(
        pos.x.clamp(screen.left(), screen.right() - size.x),
        pos.y.clamp(screen.top(), screen.bottom() - size.y),
    );
    Rect::from_min_size(pos, size)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RendererChoice {
    Auto,
    Wgpu,
    Glow,
}

fn parse_renderer_choice(value: &str) -> Result<RendererChoice, String> {
    match value.trim().to_ascii_lowercase().as_str() {
        "auto" => Ok(RendererChoice::Auto),
        "wgpu" | "metal" => Ok(RendererChoice::Wgpu),
        "glow" | "opengl" | "gl" => Ok(RendererChoice::Glow),
        other => Err(tr::unknown_renderer(&format!("{other:?}"))),
    }
}

pub fn renderer_choice_from_args(args: &[String], env_value: Option<&str>) -> Result<RendererChoice, String> {
    let mut found = None;
    let mut i = 1;
    while i < args.len() {
        if args[i] == "--renderer" {
            let value = args
                .get(i + 1)
                .filter(|v| !v.starts_with("--"))
                .ok_or_else(|| tr::renderer_usage().to_owned())?;
            found = Some(parse_renderer_choice(value)?);
            i += 2;
        } else if let Some(value) = args[i].strip_prefix("--renderer=") {
            found = Some(parse_renderer_choice(value)?);
            i += 1;
        } else {
            i += 1;
        }
    }
    if let Some(choice) = found {
        return Ok(choice);
    }
    if let Some(value) = env_value.map(str::trim).filter(|s| !s.is_empty()) {
        return parse_renderer_choice(value);
    }
    Ok(RendererChoice::Auto)
}

#[cfg(target_os = "macos")]
pub fn has_metal_device() -> bool {
    #[link(name = "Metal", kind = "framework")]
    unsafe extern "C" {
        fn MTLCreateSystemDefaultDevice() -> *mut objc2::runtime::AnyObject;
    }
    // SAFETY: `MTLCreateSystemDefaultDevice` returns a +1 retained `id<MTLDevice>` or null.
    // Wrapping it in `Retained::from_raw` releases it immediately if non-null.
    let device = unsafe { objc2::rc::Retained::from_raw(MTLCreateSystemDefaultDevice()) };
    device.is_some()
}

#[cfg(not(target_os = "macos"))]
pub fn has_metal_device() -> bool {
    true
}

pub fn renderer_plan(choice: RendererChoice, metal_available: bool) -> Vec<eframe::Renderer> {
    match choice {
        RendererChoice::Wgpu => vec![eframe::Renderer::Wgpu],
        RendererChoice::Glow => vec![eframe::Renderer::Glow],
        RendererChoice::Auto => {
            if metal_available {
                vec![eframe::Renderer::Wgpu, eframe::Renderer::Glow]
            } else {
                vec![eframe::Renderer::Glow]
            }
        }
    }
}

pub fn should_fallback_to_glow(err: &eframe::Error) -> bool {
    matches!(err, eframe::Error::Wgpu(_))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn held_peek_never_requests_initial_activation() {
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(900.0, 420.0));
        assert_eq!(peek_builder(rect, false).active, Some(false), "Held Peek must open without activating Keyclash");
        assert_eq!(peek_builder(rect, true).active, Some(true), "Quick-tap Peek must accept keyboard input");
    }

    #[test]
    fn peek_returns_to_the_laptop_after_disconnect() {
        let laptop = Rect::from_min_size(egui::pos2(0.0, 38.0), egui::vec2(1512.0, 920.0));
        let saved = Rect::from_min_size(egui::pos2(1950.0, 55.0), egui::vec2(1412.0, 412.0));
        let restored = peek_rect(Some(saved), saved.size(), &[laptop], laptop.center());
        assert!(laptop.contains_rect(restored), "Peek must be visible on the laptop: {restored:?}");
    }

    #[test]
    fn a_connected_external_display_keeps_the_saved_placement() {
        let laptop = Rect::from_min_size(egui::pos2(0.0, 38.0), egui::vec2(1512.0, 920.0));
        let external = Rect::from_min_size(egui::pos2(1512.0, 38.0), egui::vec2(2560.0, 1400.0));
        let saved = Rect::from_min_size(egui::pos2(1950.0, 55.0), egui::vec2(1412.0, 412.0));
        assert_eq!(peek_rect(Some(saved), saved.size(), &[laptop, external], laptop.center()), saved);
    }

    #[test]
    fn oversized_and_partial_windows_fit_the_visible_area() {
        let laptop = Rect::from_min_size(egui::pos2(0.0, 38.0), egui::vec2(1280.0, 720.0));
        for (pos, size) in [(egui::pos2(1950.0, 55.0), egui::vec2(1800.0, 1000.0)), (egui::pos2(1100.0, 700.0), egui::vec2(700.0, 500.0))] {
            let saved = Rect::from_min_size(pos, size);
            assert!(laptop.contains_rect(peek_rect(Some(saved), size, &[laptop], laptop.center())));
        }
    }

    #[test]
    fn new_panels_center_on_displays_left_of_or_above_the_primary() {
        let primary = Rect::from_min_size(egui::pos2(0.0, 38.0), egui::vec2(1512.0, 920.0));
        for origin in [egui::pos2(-1920.0, 0.0), egui::pos2(0.0, -1080.0)] {
            let external = Rect::from_min_size(origin, egui::vec2(1920.0, 1080.0));
            let rect = peek_rect(None, egui::vec2(900.0, 500.0), &[primary, external], external.center());
            assert!(external.contains_rect(rect));
            assert_eq!(peek_rect(Some(rect), rect.size(), &[primary, external], primary.center()), rect);
        }
    }

    #[test]
    fn auto_renderer_picks_glow_when_metal_is_unavailable() {
        assert_eq!(renderer_plan(RendererChoice::Auto, false), vec![eframe::Renderer::Glow]);
        assert_eq!(
            renderer_plan(RendererChoice::Auto, true),
            vec![eframe::Renderer::Wgpu, eframe::Renderer::Glow]
        );
        assert_eq!(renderer_plan(RendererChoice::Wgpu, false), vec![eframe::Renderer::Wgpu]);
        assert_eq!(renderer_plan(RendererChoice::Glow, true), vec![eframe::Renderer::Glow]);
    }

    #[test]
    fn renderer_choice_parses_cli_and_env_overrides() {
        let args = |xs: &[&str]| xs.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(renderer_choice_from_args(&args(&["keyclash"]), None), Ok(RendererChoice::Auto));
        assert_eq!(renderer_choice_from_args(&args(&["keyclash"]), Some("opengl")), Ok(RendererChoice::Glow));
        assert_eq!(renderer_choice_from_args(&args(&["keyclash", "--renderer", "glow"]), Some("wgpu")), Ok(RendererChoice::Glow));
        assert_eq!(renderer_choice_from_args(&args(&["keyclash", "--renderer=metal"]), None), Ok(RendererChoice::Wgpu));
        assert!(renderer_choice_from_args(&args(&["keyclash", "--renderer"]), None).is_err());
        assert!(renderer_choice_from_args(&args(&["keyclash", "--renderer", "vulkan"]), None).is_err());
    }
}
