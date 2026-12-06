//! Scoped GTK3 input regions for Eww 0.6; no external Rust crates.
//! Bindings use GTK/GDK's public C ABI. Applied only to our capsule classes.
use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_ulong, c_void};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;
use std::{env, fs, path::PathBuf};

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
struct Rect {
    x: c_int,
    y: c_int,
    width: c_int,
    height: c_int,
}
#[repr(C)]
struct List {
    data: *mut c_void,
    next: *mut List,
    prev: *mut List,
}
#[repr(C)]
struct Color {
    r: f64,
    g: f64,
    b: f64,
    a: f64,
}
#[derive(PartialEq, Eq)]
struct CachedSignature {
    kind: &'static str,
    width: c_int,
    height: c_int,
    preferred: c_int,
    exclusive_zone: c_int,
    rects: Vec<(Rect, i32)>,
}
struct WindowState {
    sig: Option<CachedSignature>,
    last_requested_height: c_int,
    geometry_written: bool,
}
struct ExclusiveZoneCache {
    mtime: Option<SystemTime>,
    value: Option<i32>,
}

static CACHE: OnceLock<Mutex<HashMap<usize, WindowState>>> = OnceLock::new();
static EZ_CACHE: OnceLock<Mutex<ExclusiveZoneCache>> = OnceLock::new();
static ORIG_SHOW_ALL: OnceLock<usize> = OnceLock::new();
static ORIG_SHOW: OnceLock<usize> = OnceLock::new();
static ORIG_WINDOW_NEW: OnceLock<usize> = OnceLock::new();

unsafe extern "C" {
    fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
    fn gtk_widget_get_style_context(widget: *mut c_void) -> *mut c_void;
    fn gtk_style_context_has_class(context: *mut c_void, name: *const c_char) -> c_int;
    fn gtk_style_context_get_background_color(context: *mut c_void, state: c_int, color: *mut Color);
    fn gtk_widget_get_visible(widget: *mut c_void) -> c_int;
    fn gtk_widget_get_child_visible(widget: *mut c_void) -> c_int;
    fn gtk_widget_get_allocated_width(widget: *mut c_void) -> c_int;
    fn gtk_widget_get_allocated_height(widget: *mut c_void) -> c_int;
    fn gtk_widget_translate_coordinates(
        widget: *mut c_void,
        destination: *mut c_void,
        x: c_int,
        y: c_int,
        out_x: *mut c_int,
        out_y: *mut c_int,
    ) -> c_int;
    fn gtk_widget_get_window(widget: *mut c_void) -> *mut c_void;
    fn gtk_container_get_type() -> usize;
    fn gtk_window_get_type() -> usize;
    fn gtk_bin_get_child(widget: *mut c_void) -> *mut c_void;
    fn gtk_widget_get_preferred_height_for_width(
        widget: *mut c_void,
        width: c_int,
        minimum: *mut c_int,
        natural: *mut c_int,
    );
    fn gtk_window_resize(widget: *mut c_void, width: c_int, height: c_int);
    fn gtk_widget_set_size_request(widget: *mut c_void, width: c_int, height: c_int);
    fn gtk_stack_get_type() -> usize;
    fn gtk_stack_get_visible_child_name(widget: *mut c_void) -> *const c_char;
    fn gtk_stack_get_homogeneous(widget: *mut c_void) -> c_int;
    fn g_object_get_data(object: *mut c_void, key: *const c_char) -> *mut c_void;
    fn g_object_set_data(object: *mut c_void, key: *const c_char, data: *mut c_void);
    fn g_type_check_instance_is_a(instance: *mut c_void, kind: usize) -> c_int;
    fn gtk_container_get_children(container: *mut c_void) -> *mut List;
    fn g_list_free(list: *mut List);
    fn g_signal_connect_data(
        instance: *mut c_void,
        signal: *const c_char,
        callback: unsafe extern "C" fn(),
        data: *mut c_void,
        destroy: *mut c_void,
        flags: c_int,
    ) -> c_ulong;
    fn cairo_region_create() -> *mut c_void;
    fn cairo_region_union_rectangle(region: *mut c_void, rectangle: *const Rect) -> c_int;
    fn cairo_region_destroy(region: *mut c_void);
    fn gdk_window_input_shape_combine_region(
        window: *mut c_void,
        region: *mut c_void,
        x: c_int,
        y: c_int,
    );
    fn gtk_layer_is_layer_window(window: *mut c_void) -> c_int;
    fn gtk_layer_get_exclusive_zone(window: *mut c_void) -> c_int;
    fn gtk_layer_set_exclusive_zone(window: *mut c_void, exclusive_zone: c_int);
}

fn read_exclusive_zone_cached() -> i32 {
    if let Some(root) = env::var_os("SELANDIA_EWW_GEOMETRY")
        && let Some(path) = PathBuf::from(root).parent().map(|p| p.join("exclusive_zone"))
    {
        let mtime = fs::metadata(&path).and_then(|m| m.modified()).ok();
        let lock = EZ_CACHE.get_or_init(|| {
            Mutex::new(ExclusiveZoneCache {
                mtime: None,
                value: None,
            })
        });
        if let Ok(mut guard) = lock.lock() {
            if mtime.is_some() && guard.mtime == mtime {
                if let Some(cached) = guard.value {
                    return cached;
                }
            } else {
                let parsed = mtime.and_then(|_| {
                    fs::read_to_string(&path)
                        .ok()
                        .and_then(|v| v.trim().parse::<i32>().ok())
                        .filter(|&v| v > 0)
                });
                guard.mtime = mtime;
                guard.value = parsed;
                if let Some(value) = parsed {
                    return value;
                }
            }
        }
    }
    env::var("SELANDIA_EWW_EXCLUSIVE_ZONE")
        .ok()
        .and_then(|v| v.parse::<i32>().ok())
        .filter(|&v| v > 0)
        .unwrap_or(0)
}

fn finite_or_zero(value: f64) -> f64 {
    if value.is_finite() { value } else { 0.0 }
}

fn escape_json_controls(escaped: String) -> String {
    if !escaped.bytes().any(|b| b < 0x20) {
        return escaped;
    }
    let mut out = String::with_capacity(escaped.len());
    for ch in escaped.chars() {
        match ch {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

unsafe fn class(widget: *mut c_void, name: &[u8]) -> bool {
    unsafe {
        if widget.is_null() {
            return false;
        }
        let ctx = gtk_widget_get_style_context(widget);
        !ctx.is_null() && gtk_style_context_has_class(ctx, name.as_ptr().cast()) != 0
    }
}

unsafe fn colors(widget: *mut c_void, values: &mut Vec<String>) {
    unsafe {
        if widget.is_null() || gtk_widget_get_visible(widget) == 0 || gtk_widget_get_child_visible(widget) == 0 {
            return;
        }
        if class(widget, b"island\0") || class(widget, b"pill\0") || class(widget, b"segment\0") {
            let ctx = gtk_widget_get_style_context(widget);
            if !ctx.is_null() {
                let mut c = Color {
                    r: 0.,
                    g: 0.,
                    b: 0.,
                    a: 0.,
                };
                gtk_style_context_get_background_color(ctx, 0, &mut c);
                values.push(format!(
                    "[{},{},{},{}]",
                    finite_or_zero(c.r),
                    finite_or_zero(c.g),
                    finite_or_zero(c.b),
                    finite_or_zero(c.a)
                ));
            }
        }
        if g_type_check_instance_is_a(widget, gtk_container_get_type()) != 0 {
            let list = gtk_container_get_children(widget);
            let mut item = list;
            while !item.is_null() {
                colors((*item).data, values);
                item = (*item).next;
            }
            g_list_free(list);
        }
    }
}

unsafe fn stacks(widget: *mut c_void, values: &mut Vec<String>) {
    unsafe {
        if g_type_check_instance_is_a(widget, gtk_stack_get_type()) != 0 {
            let name = gtk_stack_get_visible_child_name(widget);
            let selected = if name.is_null() {
                String::new()
            } else {
                escape_json_controls(
                    std::ffi::CStr::from_ptr(name).to_string_lossy().replace('\\',"\\\\").replace('"',"\\\"")
                )
            };
            let (mut min, mut nat) = (0, 0);
            gtk_widget_get_preferred_height_for_width(
                widget,
                gtk_widget_get_allocated_width(widget),
                &mut min,
                &mut nat,
            );
            values.push(format!(
                "{{\"selected\":\"{}\",\"homogeneous\":{},\"min\":{},\"nat\":{}}}",
                selected,
                gtk_stack_get_homogeneous(widget),
                min,
                nat
            ));
        }
        if g_type_check_instance_is_a(widget, gtk_container_get_type()) != 0 {
            let list = gtk_container_get_children(widget);
            let mut item = list;
            while !item.is_null() {
                stacks((*item).data, values);
                item = (*item).next;
            }
            g_list_free(list);
        }
    }
}

unsafe fn walk(
    widget: *mut c_void,
    window: *mut c_void,
    rectangles: &mut Vec<(Rect, i32)>,
    kind: &mut &'static str,
    stop_at_island: bool,
) {
    unsafe {
        if gtk_widget_get_visible(widget) == 0 || gtk_widget_get_child_visible(widget) == 0 {
            return;
        }
        let island = class(widget, b"island\0");
        let pill = class(widget, b"pill\0") || class(widget, b"workspace\0");
        if island || pill {
            if island {
                *kind = "island";
            } else if class(widget, b"clock\0") || class(widget, b"bar-right\0") {
                *kind = "right";
            }
            let (mut x, mut y) = (0, 0);
            if gtk_widget_translate_coordinates(widget, window, 0, 0, &mut x, &mut y) != 0 {
                rectangles.push((
                    Rect {
                        x,
                        y,
                        width: gtk_widget_get_allocated_width(widget),
                        height: gtk_widget_get_allocated_height(widget),
                    },
                    if island { 6 } else { 4 },
                ));
            }
            if island && stop_at_island {
                return; // The whole capsule contains all of its controls.
            }
        }
        if g_type_check_instance_is_a(widget, gtk_container_get_type()) != 0 {
            let list = gtk_container_get_children(widget);
            let mut item = list;
            while !item.is_null() {
                walk((*item).data, window, rectangles, kind, stop_at_island);
                item = (*item).next;
            }
            g_list_free(list);
        }
    }
}

unsafe fn union_rounded_rect(region: *mut c_void, rectangle: &Rect, radius: i32) {
    unsafe {
        if rectangle.width <= 0 || rectangle.height <= 0 {
            return;
        }
        let r_int = radius.min(rectangle.width / 2).min(rectangle.height / 2).max(0);
        if r_int == 0 {
            cairo_region_union_rectangle(region, rectangle);
            return;
        }
        let r = r_int as f64;
        // Top rounded rows
        for row in 0..r_int {
            let distance = r - row as f64 - 0.5;
            let inset = if distance > 0.0 {
                (r - (r * r - distance * distance).max(0.0).sqrt()).ceil() as i32
            } else {
                0
            };
            let width = rectangle.width.saturating_sub(inset.saturating_mul(2)).max(0);
            if width > 0 {
                let stripe = Rect {
                    x: rectangle.x.saturating_add(inset),
                    y: rectangle.y.saturating_add(row),
                    width,
                    height: 1,
                };
                cairo_region_union_rectangle(region, &stripe);
            }
        }
        // Coalesced flat interior block
        let mid_height = rectangle.height.saturating_sub(r_int.saturating_mul(2));
        if mid_height > 0 {
            let middle = Rect {
                x: rectangle.x,
                y: rectangle.y.saturating_add(r_int),
                width: rectangle.width,
                height: mid_height,
            };
            cairo_region_union_rectangle(region, &middle);
        }
        // Bottom rounded rows
        for row in (rectangle.height.saturating_sub(r_int))..rectangle.height {
            let distance = row as f64 + 0.5 - (rectangle.height as f64 - r);
            let inset = if distance > 0.0 {
                (r - (r * r - distance * distance).max(0.0).sqrt()).ceil() as i32
            } else {
                0
            };
            let width = rectangle.width.saturating_sub(inset.saturating_mul(2)).max(0);
            if width > 0 {
                let stripe = Rect {
                    x: rectangle.x.saturating_add(inset),
                    y: rectangle.y.saturating_add(row),
                    width,
                    height: 1,
                };
                cairo_region_union_rectangle(region, &stripe);
            }
        }
    }
}

unsafe fn update(widget: *mut c_void) {
    unsafe {
        let native = gtk_widget_get_window(widget);
        if native.is_null() {
            return;
        }
        let mut rectangles = Vec::new();
        let mut kind = "left";
        walk(widget, widget, &mut rectangles, &mut kind, true);
        if rectangles.is_empty() {
            return; // Leave menus/tooltips and foreign windows alone.
        }
        let mut actual_exclusive_zone = 0;
        if gtk_layer_is_layer_window(widget) != 0 {
            let target = if kind == "island" {
                read_exclusive_zone_cached()
            } else {
                -1
            };
            if gtk_layer_get_exclusive_zone(widget) != target {
                gtk_layer_set_exclusive_zone(widget, target);
            }
            actual_exclusive_zone = gtk_layer_get_exclusive_zone(widget);
        }
        let alloc_w = gtk_widget_get_allocated_width(widget);
        let alloc_h = gtk_widget_get_allocated_height(widget);
        let map = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
        let key = widget as usize;
        let mut preferred = 0;
        if kind == "island" {
            // GTK toplevels grow for an expanded page but do not automatically
            // shrink again. Guard against repeating an identical request when
            // the compositor caps height or CSS adds extra vertical margins.
            let child = gtk_bin_get_child(widget);
            if !child.is_null() {
                let (mut minimum, mut natural) = (0, 0);
                gtk_widget_get_preferred_height_for_width(child, alloc_w, &mut minimum, &mut natural);
                let height = natural.max(44);
                preferred = height;
                let should_resize = if height != alloc_h {
                    if let Ok(mut guard) = map.lock() {
                        let entry = guard.entry(key).or_insert(WindowState {
                            sig: None,
                            last_requested_height: 0,
                            geometry_written: false,
                        });
                        if entry.last_requested_height != height {
                            entry.last_requested_height = height;
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                } else {
                    false
                };
                if should_resize {
                    gtk_widget_set_size_request(widget, -1, height);
                    gtk_window_resize(widget, 1, 1);
                }
            }
        }
        let probe = env::var("SELANDIA_PRIVATE_PROBE").ok().as_deref() == Some("1");
        let sig = CachedSignature {
            kind,
            width: alloc_w,
            height: alloc_h,
            preferred,
            exclusive_zone: actual_exclusive_zone,
            rects: rectangles.clone(),
        };
        let mut changed = true;
        let mut should_write_geometry = probe;
        if let Ok(mut guard) = map.lock() {
            let entry = guard.entry(key).or_insert(WindowState {
                sig: None,
                last_requested_height: 0,
                geometry_written: false,
            });
            if !probe && entry.sig.as_ref() == Some(&sig) {
                changed = false;
            } else {
                entry.sig = Some(sig);
            }
            if !entry.geometry_written {
                should_write_geometry = true;
                entry.geometry_written = true;
            }
        }
        if !changed && !should_write_geometry {
            return;
        }
        if changed {
            let region = cairo_region_create();
            if !region.is_null() {
                for (rectangle, radius) in &rectangles {
                    union_rounded_rect(region, rectangle, *radius);
                }
                gdk_window_input_shape_combine_region(native, region, 0, 0);
                cairo_region_destroy(region);
            }
        }
        if let Some(root) = env::var_os("SELANDIA_EWW_GEOMETRY") {
            let root = PathBuf::from(root);
            let final_path = root.join(format!("{}.json", kind));
            if should_write_geometry || !final_path.exists() {
                let _ = fs::create_dir_all(&root);
                let rects = rectangles
                    .iter()
                    .map(|(r, _)| {
                        format!(
                            "{{\"x\":{},\"y\":{},\"width\":{},\"height\":{}}}",
                            r.x, r.y, r.width, r.height
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(",");
                let mut palette = Vec::new();
                let mut debug = Vec::new();
                let mut controls = Vec::new();
                if probe {
                    colors(widget, &mut palette);
                    stacks(widget, &mut debug);
                    let mut unused = "left";
                    walk(widget, widget, &mut controls, &mut unused, false);
                }
                let control_rects = controls
                    .iter()
                    .map(|(r, _)| {
                        format!(
                            "{{\"x\":{},\"y\":{},\"width\":{},\"height\":{}}}",
                            r.x, r.y, r.width, r.height
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(",");
                let text = format!(
                    "{{\"kind\":\"{}\",\"width\":{},\"height\":{},\"preferred_height\":{},\"exclusive_zone\":{},\"capsules\":[{}],\"colors\":[{}],\"stacks\":[{}],\"controls\":[{}]}}",
                    kind,
                    alloc_w,
                    alloc_h,
                    preferred,
                    actual_exclusive_zone,
                    rects,
                    palette.join(","),
                    debug.join(","),
                    control_rects
                );
                let temporary = root.join(format!("{}.{}.partial", kind, key));
                if fs::write(&temporary, text).is_ok() {
                    if fs::rename(&temporary, &final_path).is_err() {
                        let _ = fs::remove_file(&temporary);
                    }
                } else {
                    let _ = fs::remove_file(&temporary);
                }
            }
        }
    }
}

unsafe extern "C" fn allocated(widget: *mut c_void, _allocation: *mut c_void, _data: *mut c_void) {
    unsafe {
        update(widget);
    }
}
unsafe extern "C" fn mapped(widget: *mut c_void, _event: *mut c_void, _data: *mut c_void) -> c_int {
    unsafe {
        update(widget);
    }
    0
}
unsafe extern "C" fn destroyed(widget: *mut c_void, _data: *mut c_void) {
    if let Some(map) = CACHE.get()
        && let Ok(mut guard) = map.lock()
    {
        guard.remove(&(widget as usize));
    }
}

unsafe fn attach(window: *mut c_void) {
    unsafe {
        if window.is_null() || g_type_check_instance_is_a(window, gtk_window_get_type()) == 0 {
            return;
        }
        let key = b"selandia-input-attached\0".as_ptr().cast();
        if g_object_get_data(window, key).is_null() {
            g_object_set_data(window, key, 1usize as *mut c_void);
            g_signal_connect_data(
                window,
                b"size-allocate\0".as_ptr().cast(),
                std::mem::transmute::<
                    unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void),
                    unsafe extern "C" fn(),
                >(allocated),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                1,
            );
            g_signal_connect_data(
                window,
                b"map-event\0".as_ptr().cast(),
                std::mem::transmute::<
                    unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> c_int,
                    unsafe extern "C" fn(),
                >(mapped),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                1,
            );
            g_signal_connect_data(
                window,
                b"destroy\0".as_ptr().cast(),
                std::mem::transmute::<
                    unsafe extern "C" fn(*mut c_void, *mut c_void),
                    unsafe extern "C" fn(),
                >(destroyed),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
            );
        }
        update(window);
    }
}

fn next_symbol(slot: &OnceLock<usize>, name: &'static [u8]) -> *mut c_void {
    let addr = *slot.get_or_init(|| unsafe {
        dlsym((-1isize) as *mut c_void, name.as_ptr().cast()) as usize
    });
    addr as *mut c_void
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gtk_widget_show_all(widget: *mut c_void) {
    unsafe {
        let pointer = next_symbol(&ORIG_SHOW_ALL, b"gtk_widget_show_all\0");
        if !pointer.is_null() {
            let original: unsafe extern "C" fn(*mut c_void) = std::mem::transmute(pointer);
            original(widget);
            attach(widget);
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gtk_widget_show(widget: *mut c_void) {
    unsafe {
        let pointer = next_symbol(&ORIG_SHOW, b"gtk_widget_show\0");
        if !pointer.is_null() {
            let original: unsafe extern "C" fn(*mut c_void) = std::mem::transmute(pointer);
            original(widget);
            attach(widget);
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gtk_window_new(kind: c_int) -> *mut c_void {
    unsafe {
        let pointer = next_symbol(&ORIG_WINDOW_NEW, b"gtk_window_new\0");
        if pointer.is_null() {
            return std::ptr::null_mut();
        }
        let original: unsafe extern "C" fn(c_int) -> *mut c_void = std::mem::transmute(pointer);
        let window = original(kind);
        if !window.is_null() {
            attach(window);
        }
        window
    }
}
