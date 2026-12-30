//! Studio gallery export. Only GTK accesses the window and GSK renderer.
//! Each route must invalidate its paintable after navigation. Expiring a deadline
//! is an error, never a reason to encode the previous page. No live IPC or writes
//! to user preferences are needed for this dedicated read-only window.

mod manifest;
mod output;

use std::path::PathBuf;
use std::time::Duration;

use gdk4::prelude::*;
use gtk4::gsk::prelude::*;
use libadwaita::prelude::*;
use niridesk_design::{UiLocale, tr};

use self::manifest::{Step, steps};
use self::output::Gallery;
use super::nav_history::{STUDIO_WINDOW_HEIGHT, STUDIO_WINDOW_WIDTH, StudioShell};

const FRAME_DEADLINE: Duration = Duration::from_secs(6);

fn ready(shell: &StudioShell, step: Step) -> bool {
    shell.window.is_mapped()
        && shell.coord.locale.get() == step.locale
        && *shell.coord.active_tab.borrow() == step.tab
        && shell.stack.visible_child_name().as_deref() == Some(step.tab.as_slug())
        && !shell.stack.is_transition_running()
        && shell
            .stack
            .visible_child()
            .is_some_and(|child| child.is_mapped() && child.width() > 0)
        && step.anchor.is_none_or(|id| shell.coord.mapped_card(id))
}

fn snapshot(shell: &StudioShell, paintable: &gtk4::WidgetPaintable) -> Option<gdk4::Texture> {
    let (w, h) = (shell.window.width(), shell.window.height());
    // Bound the renderer allocation before asking GSK to create a texture.
    if w <= 0 || h <= 0 || i64::from(w) * i64::from(h) > 4 * 1024 * 1024 {
        return None;
    }
    let snapshot = gtk4::Snapshot::new();
    paintable.snapshot(&snapshot, f64::from(w), f64::from(h));
    let node = snapshot.to_node()?;
    let viewport = gtk4::graphene::Rect::new(0.0, 0.0, w as f32, h as f32);
    let renderer = shell.window.renderer()?;
    Some(renderer.render_texture(&node, Some(&viewport)))
}

async fn capture(shell: &StudioShell, step: Step) -> Option<gdk4::Texture> {
    if shell.coord.locale.get() != step.locale {
        shell.set_locale(step.locale);
    }
    shell.switch_tab(step.tab);
    if let Some(anchor) = step.anchor {
        shell.coord.reveal_card_subtab_silent(anchor);
    }
    GtkWindowExt::set_focus(&shell.window, gtk4::Widget::NONE);

    // A new paintable and capacity-one receiver per step keep pending
    // invalidations from an earlier locale/subpage out of this frame.
    let paintable = gtk4::WidgetPaintable::new(Some(&shell.window));
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let id = paintable.connect_invalidate_contents(move |_| {
        let _ = tx.try_send(());
    });
    shell.window.queue_resize();
    shell.window.queue_draw();
    let frame = async {
        while rx.recv().await.is_some() {
            // Yield to the main loop before snapshotting. GTK can emit the
            // invalidation while the frame clock is still in its paint phase.
            glib::timeout_future(Duration::from_millis(1)).await;
            if ready(shell, step)
                && let Some(texture) = snapshot(shell, &paintable)
            {
                return Some(texture);
            }
            shell.window.queue_draw();
        }
        None
    };
    let result = tokio::select! {
        texture = frame => texture,
        _ = glib::timeout_future(FRAME_DEADLINE) => None,
    };
    paintable.disconnect(id);
    paintable.set_widget(gtk4::Widget::NONE);
    result
}

fn file_error(loc: UiLocale, err: &std::io::Error, writing: bool) -> &'static str {
    use std::io::ErrorKind;
    match err.kind() {
        ErrorKind::AlreadyExists => tr(
            loc,
            "目标已变化或存在同名文件，请改用新目录。",
            "The destination changed or a file already exists. Choose a new folder.",
        ),
        ErrorKind::WouldBlock => tr(
            loc,
            "该目录正在写入，请稍后重试。",
            "Another writer is using this folder. Try again later.",
        ),
        ErrorKind::StorageFull => tr(
            loc,
            "存储空间不足，未能完成导出。",
            "There is not enough space to finish the export.",
        ),
        _ if writing => tr(
            loc,
            "无法确认全部截图已写入，请检查目标目录。",
            "Could not verify all screenshots. Check the destination folder.",
        ),
        _ => tr(
            loc,
            "请选择自己拥有的可写目录，路径中不能包含符号链接或上级目录。",
            "Choose a writable folder you own, without symbolic links or parent directory components.",
        ),
    }
}

pub(crate) async fn render_gallery(shell: &StudioShell, out_dir: PathBuf) -> Result<(), String> {
    let loc = UiLocale::from_env();
    let interrupted = tr(
        loc,
        "写入任务中断，未能确认导出。",
        "The writer stopped before it could verify the export.",
    );
    let mut gallery = gio::spawn_blocking(move || Gallery::open(&out_dir))
        .await
        .map_err(|_| interrupted)?
        .map_err(|err| file_error(loc, &err, false))?;

    shell
        .window
        .set_size_request(STUDIO_WINDOW_WIDTH, STUDIO_WINDOW_HEIGHT);
    shell.window.set_resizable(false);
    shell.coord.set_reduced_motion(true);
    shell
        .stack
        .set_transition_type(gtk4::StackTransitionType::None);
    // Avoid accidental clicks or key bindings when the compositor focuses
    // this temporary window. This keeps demo state stable across the series.
    let guard = gtk4::EventControllerLegacy::new();
    guard.set_propagation_phase(gtk4::PropagationPhase::Capture);
    guard.connect_event(|_, _| glib::Propagation::Stop);
    shell.window.add_controller(guard);
    shell.window.set_visible(true);

    for step in steps() {
        let texture = capture(shell, step).await.ok_or_else(|| {
            format!(
                "{} {}",
                tr(loc, "未等到页面完成绘制", "Page did not finish painting"),
                step.name
            )
        })?;
        // Immutable GdkTexture is Send + Sync. Never send the renderer or
        // a GTK widget to the worker, even on software-rendered displays.
        gallery = gio::spawn_blocking(move || {
            let bytes = texture.save_to_png_bytes();
            gallery.collect(step, bytes.as_ref()).ok().map(|()| gallery)
        })
        .await
        .ok()
        .flatten()
        .ok_or_else(|| {
            format!(
                "{} {}",
                tr(
                    loc,
                    "页面重复或无法编码",
                    "Duplicate page or PNG encoding error"
                ),
                step.name
            )
        })?;
    }
    if !shell.window.is_mapped() {
        return Err(tr(loc, "导出窗口已关闭。", "The export window closed.").into());
    }
    gio::spawn_blocking(move || gallery.publish())
        .await
        .map_err(|_| interrupted)?
        .map_err(|err| file_error(loc, &err, true))?;
    println!(
        "{} {}",
        tr(loc, "已导出页面截图", "Page screenshots exported"),
        steps().count()
    );
    Ok(())
}
