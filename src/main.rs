#![cfg_attr(not(test), windows_subsystem = "windows")]

mod assets;
mod ui;
mod win32;

use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::prelude::*;
use gpui_kit::{Bounds, KeyBinding, WindowBounds, WindowOptions, px, rgb, size};

use crate::assets::AppAssets;
use crate::ui::main_view::MainView;
use crate::win32::{apply_window_icon, extract_hwnd};

gpui_kit::actions!(
    code_konpo_kun,
    [
        Refresh,
        Generate,
        CopyOutput,
        SaveOutput,
        ToggleSettings,
        EscapeAction,
    ]
);

#[cfg(target_os = "macos")]
macro_rules! primary_shortcut {
    ($key:literal) => {
        concat!("cmd-", $key)
    };
}

#[cfg(not(target_os = "macos"))]
macro_rules! primary_shortcut {
    ($key:literal) => {
        concat!("ctrl-", $key)
    };
}

fn main() {
    gpui_kit::application()
        .with_assets(AppAssets::default())
        .run(|cx| {
            gpui_kit::init(cx);
            gpui_kit::component::set_locale("ja");
            Theme::change(ThemeMode::Light, None, cx);
            Theme::update(cx, |theme| {
                #[cfg(windows)]
                {
                    theme.font_family = "Yu Gothic UI".into();
                    theme.mono_font_family = "Cascadia Mono".into();
                }
                #[cfg(target_os = "macos")]
                {
                    theme.font_family = "Hiragino Sans".into();
                    theme.mono_font_family = "Menlo".into();
                }
                theme.colors.primary = rgb(0x303F9F).into();
                theme.colors.primary_hover = rgb(0x3949AB).into();
                theme.colors.primary_active = rgb(0x283593).into();
                theme.colors.primary_foreground = rgb(0xFFFFFF).into();
                theme.colors.button_primary = rgb(0x303F9F).into();
                theme.colors.button_primary_hover = rgb(0x3949AB).into();
                theme.colors.button_primary_active = rgb(0x283593).into();
                theme.colors.button_primary_foreground = rgb(0xFFFFFF).into();
            });

            cx.bind_keys([
                KeyBinding::new("f5", Refresh, None),
                KeyBinding::new(primary_shortcut!("enter"), Generate, None),
                KeyBinding::new(primary_shortcut!("shift-c"), CopyOutput, None),
                KeyBinding::new(primary_shortcut!("s"), SaveOutput, None),
                KeyBinding::new(primary_shortcut!(","), ToggleSettings, None),
                KeyBinding::new("escape", EscapeAction, None),
            ]);

            let mut width = 1200.0f32;
            let mut height = 700.0f32;
            if let Some(display) = cx.primary_display() {
                let bounds = display.bounds();
                let max_w = (f32::from(bounds.size.width) - 48.0).max(900.0);
                let max_h = (f32::from(bounds.size.height) - 72.0).max(560.0);
                width = width.min(max_w);
                height = height.min(max_h);
            }

            let window_bounds = WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(width), px(height)),
                cx,
            ));

            let options = WindowOptions {
                window_bounds: Some(window_bounds),
                window_min_size: Some(size(px(900.0), px(560.0))),
                titlebar: Some(gpui_kit::TitlebarOptions {
                    title: Some("コード梱包くん".into()),
                    ..Default::default()
                }),
                ..Default::default()
            };

            gpui_kit::open_window(options, cx, |window, cx| {
                let hwnd = extract_hwnd(window);
                if let Some(h) = hwnd {
                    apply_window_icon(h);
                }
                cx.new(|cx| MainView::new(hwnd, window, cx))
            })
            .detach_and_log_err(cx);
        });
}
