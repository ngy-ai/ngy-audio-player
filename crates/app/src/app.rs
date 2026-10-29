//! 应用启动。窗口装配只做三件事：初始化 gpui-kit、跟随系统外观、把主视图塞进 Root。

use std::borrow::Cow;
use std::sync::Arc;

use gpui_kit::component::*;
use gpui_kit::*;
use gpui_kit::{AssetSource, Result as AssetResult, SharedString};

use crate::instance::{self, Claim};
use crate::ui::PlayerView;

const APP_NAME: &str = "声波";
const DEFAULT_SIZE: (f32, f32) = (1120.0, 760.0);
/// 标题栏和 X11 窗口图标共用这一张；Windows 的任务栏 / exe 图标由 build.rs 嵌入。
const APP_ICON_PNG: &[u8] = include_bytes!("../assets/icon.png");

/// 首帧占位页：窗口一出现就画这张，别让用户先看见白屏。
///
/// 主界面装配里有同步 IO（探测 ffmpeg、读播放列表、查注册表、维护文件关联），
/// 放在首帧之前跑，窗口就已经可见了——那段时间用户看到的就是白底。
/// 所以先画这一页，画完再装主界面，把那几百毫秒挡在加载提示后面。
struct Loading;

impl Render for Loading {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_3()
            .bg(theme.background)
            .child(img("app-icon.png").size(px(56.0)))
            .child(div().text_lg().text_color(theme.foreground).child(APP_NAME))
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("正在加载…"),
            )
    }
}

/// 资源源：先用完整 Lucide 图标目录，再退回 gpui-kit 的默认资源。
///
/// 为什么要包一层：`gpui_kit::assets::Assets` 只打包了约 100 个「默认图标」，
/// 像 `music` / `skip-forward` / `volume-2` 这些都不在里头 —— 用了它们会**静默**渲染成空白
/// （不报错，只是那个位置什么都没有）。`AllAssets` 有全部 1900 个图标但没有默认资源，
/// 所以两个都要。
struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> AssetResult<Option<Cow<'static, [u8]>>> {
        if path == "app-icon.png" {
            return Ok(Some(Cow::Borrowed(APP_ICON_PNG)));
        }
        match gpui_kit::assets::AllAssets.load(path) {
            Ok(Some(data)) => Ok(Some(data)),
            _ => gpui_kit::assets::Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> AssetResult<Vec<SharedString>> {
        let mut names = gpui_kit::assets::Assets.list(path).unwrap_or_default();
        names.extend(gpui_kit::assets::AllAssets.list(path).unwrap_or_default());
        names.sort();
        names.dedup();
        Ok(names)
    }
}

pub fn run() -> anyhow::Result<()> {
    // 已经有一个「声波」在跑：这次的文件交给它打开，本进程不开窗口、直接退出。
    // 放在 GPUI 初始化之前，第二个实例才不会闪一下窗口再消失。
    if instance::claim() == Claim::Forwarded {
        return Ok(());
    }

    let app = gpui_kit::application().with_assets(AppAssets);

    app.run(|cx| {
        // gpui-kit 约定：必须在最早期初始化主题与全局配置。
        gpui_kit::init(cx);

        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(initial_bounds(cx))),
            icon: window_icon(),
            titlebar: Some(TitlebarOptions {
                title: Some(APP_NAME.into()),
                appears_transparent: true,
                // macOS 红绿灯按钮位置；自绘标题栏 56pt，系统默认位置会顶到边上。
                traffic_light_position: Some(point(px(12.0), px(18.0))),
            }),
            ..WindowOptions::default()
        };

        let opened = cx.open_window(options, |window, cx| {
            // 跟随系统外观：Windows / macOS / Linux 的深色模式都通过这里读。
            let dark = matches!(
                window.appearance(),
                WindowAppearance::Dark | WindowAppearance::VibrantDark
            );
            Theme::change(
                if dark {
                    ThemeMode::Dark
                } else {
                    ThemeMode::Light
                },
                Some(window),
                cx,
            );

            // 第一层先放加载页：`open_window` 会在返回前把这一帧画出来。
            cx.new(|_| Loading)
        });

        match opened {
            Ok(handle) => {
                cx.activate(true);
                // 加载页虽然是首帧画出来的，但提交上屏还得让事件循环转一圈；
                // 同步接着装主界面会把这一帧堵在屏幕外，用户看到的还是白底。
                handle
                    .update(cx, |_, window, cx| {
                        cx.spawn_in(window, async move |_, cx| {
                            // 让出一帧，等窗口把加载页画出去。
                            cx.background_executor()
                                .timer(std::time::Duration::from_millis(16))
                                .await;
                            cx.update(|window, cx| {
                                window.replace_root(cx, |window, cx| {
                                    let view = cx.new(|cx| PlayerView::new(window, cx));
                                    // 约定：每个窗口的第一层必须是 Root
                                    //（对话框 / 通知 / 文字选中都挂在它上面）。
                                    Root::new(view, window, cx)
                                });
                            })
                            .ok();
                        })
                        .detach();
                    })
                    .ok();
            }
            Err(error) => {
                eprintln!("[fatal] 创建窗口失败: {error:#}");
            }
        }
    });

    Ok(())
}

/// X11 的窗口图标（Windows / macOS 会忽略这个字段）。
fn window_icon() -> Option<Arc<image::RgbaImage>> {
    let icon = image::load_from_memory_with_format(APP_ICON_PNG, image::ImageFormat::Png)
        .ok()?
        .to_rgba8();
    Some(Arc::new(icon))
}

/// 首次打开的窗口位置：屏幕中央，且不超过屏幕的 90%。
fn initial_bounds(cx: &App) -> Bounds<Pixels> {
    let preferred = size(px(DEFAULT_SIZE.0), px(DEFAULT_SIZE.1));
    let Some(display) = cx.primary_display() else {
        return Bounds::new(point(px(80.0), px(80.0)), preferred);
    };
    let screen = display.default_bounds();
    // 不超过屏幕的 92%，小屏笔记本上不会把窗口顶出可视区。
    let width = preferred.width.min(screen.size.width * 0.92);
    let height = preferred.height.min(screen.size.height * 0.92);
    let origin = point(
        screen.origin.x + (screen.size.width - width) / 2.0,
        screen.origin.y + (screen.size.height - height) / 2.0,
    );
    Bounds::new(origin, size(width, height))
}
