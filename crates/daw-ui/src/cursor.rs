//! Place de la souris pendant un dépôt de fichiers, que la fenêtre n'annonce pas.

use eframe::egui::{Context, Pos2};

/// Position dans la fenêtre, `None` si le système ne la donne pas.
#[cfg(windows)]
pub fn position(ctx: &Context) -> Option<Pos2> {
    use eframe::egui::pos2;
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;

    let mut point = POINT { x: 0, y: 0 };
    // SAFETY: `point` est valide et n'est écrit que pendant l'appel.
    if unsafe { GetCursorPos(&mut point) } == 0 {
        return None;
    }
    let window = ctx.input(|input| input.viewport().inner_rect)?;
    let scale = ctx.pixels_per_point();
    let on_screen = pos2(point.x as f32 / scale, point.y as f32 / scale);
    Some((on_screen - window.min).to_pos2())
}

#[cfg(not(windows))]
pub fn position(_ctx: &Context) -> Option<Pos2> {
    None
}
