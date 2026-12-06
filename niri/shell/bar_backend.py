#!/usr/bin/env python3
"""Three bounded Eww layers, supervised by the existing managed bar service."""
from __future__ import annotations

from functools import lru_cache
import hashlib
import json
import os
from pathlib import Path
import shlex
import signal
import subprocess
import sys
import tempfile
import threading
import time

import _desktop_event_loop as _event_loop
from appearance import BASE, load_settings
import component_preferences
import domain_art
import eww_input
import i18n
from i18n import tr
import io_utils


@lru_cache(maxsize=32)
def _measure_capsule_height(_font_family, size):
    # Pure-math line height avoids loading GTK/Pango/Cairo into the resident
    # Python supervisor (~45 MiB RSS saved) while matching GTK font metrics.
    return max(44, round(size * 1.35) + 22)


def capsule_height(size):
    return _measure_capsule_height(load_settings()['font'], size)


def reserved_height(size):
    return max(round(size*2.8+22),capsule_height(size)+12)


def _geometry_with_height(width, size=12, *, height=None):
    width=max(320,int(width));factor=max(1,size/12)
    compact=width<1500 or (size>=15 and width<2400)
    left=min(round(250*factor),round(width*.27))
    right=min(round(820*factor),round(width*(.35 if compact else .38)))
    maximum=max(160,min(round(460*factor),int(2*min(width/2-left-12,width/2-right-12)-24)))
    # Keep a real gap on both sides even when the output is very narrow.
    right=min(right,max(96,int(width/2-12-maximum/2)))
    # Added software gets its own bounded space; existing capsule widths and island limit stay unchanged.
    left=min(left+round(250*factor),max(left,int(width/2-maximum/2-24)))
    target_collapsed=round((144 if compact else 214)*factor)
    collapsed=min(target_collapsed,max(96,maximum-36)) if maximum>132 else min(target_collapsed,maximum)
    return {'left':left,'right':right,'island':maximum,'collapsed':collapsed,
            'height':capsule_height(size) if height is None else height,'compact':compact}


def geometry(width, size=12):
    return _geometry_with_height(width, size)


_DEFAULT_GEOMETRY = geometry
_DEFAULT_CAPSULE_HEIGHT = capsule_height


def outputs():
    from niri_events import request
    values=request('Outputs')
    connected=[(key,item) for key,item in values.items() if item.get('logical')]
    # Single-monitor setups (the common case) skip importing GTK/GDK altogether,
    # keeping the resident bar supervisor lean (~18 MiB instead of ~64 MiB).
    if len(connected) > 1:
        try:
            import gi
            gi.require_version('Gdk','3.0')
            from gi.repository import Gdk,GLib
            context=GLib.MainContext.default()
            for _ in range(20):
                if not context.pending():break
                context.iteration(False)
            display=Gdk.Display.get_default()
            if display is not None:
                ordered=[];used_indices=set()
                for index in range(display.get_n_monitors()):
                    rectangle=display.get_monitor(index).get_geometry()
                    match=next(((idx,entry) for idx,entry in enumerate(connected) if idx not in used_indices and all(entry[1]['logical'][field]==getattr(rectangle,field) for field in ('x','y','width','height'))),None)
                    if match:
                        used_indices.add(match[0])
                        ordered.append(match[1])
                if len(ordered)==len(connected):connected=ordered
        except (ImportError,AttributeError,ValueError):pass
    return [(key,item['logical']['width']) for key,item in connected]


def _yuck_q(value) -> str:
    return json.dumps(value, ensure_ascii=False)


def _yuck_node(name: str, attrs: dict | None = None, *children: str) -> str:
    properties = ' '.join(':' + key + ' ' + value for key, value in (attrs or {}).items())
    return '(' + name + (' ' + properties if properties else '') + (' ' + ' '.join(children) if children else '') + ')'


def _yuck_label(value: str, **attrs: str) -> str:
    return _yuck_node('label', {'text': value, **attrs})


def _yuck_box(*children: str, **attrs: str) -> str:
    return _yuck_node('box', {'space-evenly': 'false', **attrs}, *children)


def _yuck_button(text: str, command: str, tooltip: str | None = None, enabled: str = 'true', css: str = 'pill', *, right: str | None = None, middle: str | None = None) -> str:
    attrs = {'class': _yuck_q(css), 'onclick': _yuck_q(command), 'timeout': _yuck_q('5s'), 'tooltip': _yuck_q(tooltip or text), 'active': enabled}
    if right:
        attrs['onrightclick'] = _yuck_q(right)
    if middle:
        attrs['onmiddleclick'] = _yuck_q(middle)
    return _yuck_node('button', attrs, _yuck_label(_yuck_q(text)))


def _yuck_wheel(scroll_cmd: str, child: str, *, right: str | None = None, middle: str | None = None) -> str:
    attrs = {'onscroll': _yuck_q(scroll_cmd), 'timeout': _yuck_q('5s')}
    if right:
        attrs['onrightclick'] = _yuck_q(right)
    if middle:
        attrs['onmiddleclick'] = _yuck_q(middle)
    return _yuck_node('eventbox', attrs, child)


def _initial_state(monitors, *, reduced_motion: bool) -> dict:
    return {
        'kind': 'idle', 'width': 96, 'open': False, 'title': '', 'summary': '', 'cover': '',
        'can_next': False, 'can_previous': False, 'can_toggle': False, 'media': False, 'playing': False, 'player': '', 'progress': 0, 'has_progress': False,
        'volume': 0, 'volume_max': 100, 'has_audio': False, 'muted': False, 'brightness': 0, 'has_brightness': False,
        'clock': '', 'clock_short': '', 'clock_time': '', 'clock_date': '', 'app_name': tr('Desktop', '桌面'), 'window_title': tr('No focused window', '没有当前窗口'), 'app_id': '', 'window_id': None, 'workspaces': {key: [] for key, _ in monitors}, 'network': '', 'battery': '', 'bt_on': False, 'bt_icon': '󰂲', 'bt_tooltip': tr('Bluetooth', '蓝牙'),
        'perf_mode': 'balanced', 'perf_icon': '󰾅', 'perf_label': tr('Bal', '平衡'), 'perf_title': tr('Balanced', '平衡模式'), 'perf_desc': '', 'perf_auto': True, 'perf_auto_tag': 'AUTO', 'perf_tooltip': tr('Performance mode', '性能模式'),
        'bar_show_perf': True, 'bar_show_telemetry': True, 'bar_show_network': True, 'bar_show_bt': True, 'bar_show_tray': True, 'island_show_date': True,
        'cpu_text': '—', 'memory_text': '—', 'network_text': '—', 'temperature_text': '—', 'gpu_text': '—', 'metrics_detail': '', 'metrics_available': False,
        'notification_icon': 'dialog-information-symbolic', 'notification_app': 'NOTIFICATION', 'reduced': reduced_motion, 'tray': False,
    }


def _render_left_capsule(*, key: str, narrow: bool, segment: str, is_zh: bool, height: int, avatar_path: str, desktop: str, bridge: str, host_class: str) -> str:
    q, node, label, box, wheel = _yuck_q, _yuck_node, _yuck_label, _yuck_box, _yuck_wheel
    workspace = '(for item in {state.workspaces[' + key + ']} ' + node('button', {'class': '{item.active ? "workspace active" : "workspace"}', 'onclick': q(bridge + ' workspace ${item.id}'), 'timeout': q('5s'), 'tooltip': '{item.name}'}, box(label('{item.name}', **{'limit-width': '2' if narrow else '3'}), label(q('•'), **{'class': q('ws-dot'), 'visible': '{item.active}'}), spacing='2')) + ')'
    workspaces_box = wheel(bridge + ' workspace-step {}', box(workspace, spacing='3' if narrow else '6'))
    app_limit = '5' if (narrow and is_zh) else '8' if narrow else '16' if is_zh else '20'
    application = node(
        'button',
        {'class': q('pill current-app'), 'hexpand': 'false',
         'onclick': q('niri msg action toggle-overview'),
         'onrightclick': q('niri msg action toggle-window-floating'),
         'onmiddleclick': q('niri msg action close-window'),
         'timeout': q('5s'), 'tooltip': '{state.window_title}'},
        box(label(q('▪'), **{'class': q('app-dot')}),
            label('{state.app_name}', **{'class': q('app-label'), 'limit-width': q(app_limit), 'xalign': '0'}),
            spacing='2'),
    )
    avatar_size = str(max(24, min(28, height - 16)))
    launcher = node(
        'button',
        {'class': q('pill launcher-btn'), 'onclick': q(desktop + ' launcher'),
         'onrightclick': q(desktop + ' control'), 'onmiddleclick': q(desktop + ' ai'),
         'timeout': q('5s'), 'tooltip': q(tr('Apps · Right-click Control Center · Middle-click AI', '应用启动器 · 右键控制中心 · 中键AI侧栏'))},
        node('image', {'class': q('launcher-avatar'), 'path': q(avatar_path), 'image-width': avatar_size, 'image-height': avatar_size}),
    )
    left = box(
        launcher, node('box', {'class': q('separator')}),
        workspaces_box, node('box', {'class': q('separator')}),
        application, **{'class': segment, 'spacing': '4' if narrow else '6', 'halign': q('start'), 'hexpand': 'false'},
    )
    return box(left, halign=q('start'), hexpand='true', **{'class': host_class})


def _render_right_capsule(*, narrow: bool, very_narrow: bool, segment: str, desktop: str, bridge: str, swaync_dnd: str, host_class: str) -> str:
    q, node, label, box, button, wheel = _yuck_q, _yuck_node, _yuck_label, _yuck_box, _yuck_button, _yuck_wheel

    def resource(icon, value, label_text, kind):
        return node('box', {'class': q('resource ' + kind), 'tooltip': q(label_text)},
                    label(q(icon), **{'class': q('resource-icon')}),
                    label(value, **{'class': q('resource-value')}))

    telemetry_items = [resource('󰻠 CPU', '{state.cpu_text}', tr('Processor', '处理器'), 'cpu')]
    if not very_narrow:
        telemetry_items.append(resource('󰍛 RAM', '{state.memory_text}', tr('Memory', '内存'), 'ram'))
    if not narrow:
        telemetry_items.append(resource('󰢮 GPU', '{state.gpu_text}', tr('Graphics', '显卡'), 'gpu'))
        telemetry_items.append(resource('󰔏 TEMP', '{state.temperature_text}', tr('Temperature', '温度'), 'temp'))
    telemetry = node(
        'button',
        {'class': q('pill resources bar-right'), 'onclick': q(desktop + ' system'),
         'onrightclick': q(desktop + ' system-monitor'),
         'visible': '{state.bar_show_telemetry}',
         'timeout': q('5s'), 'tooltip': q('{state.metrics_detail}')},
        box(*telemetry_items, **{'class': q('resource-row'), 'spacing': '6' if narrow else '8'}),
    )
    tray = (button('⋯', bridge + ' tray', tr('System tray', '系统托盘')) if narrow else box(node('systray', {'icon-size': '16', 'spacing': '4'}), **{'class': q('pill'), 'visible': '{state.bar_show_tray}', 'tooltip': q(tr('System tray', '系统托盘'))}))
    if very_narrow:
        tray = node('box', {'visible': 'false'})
    battery = label('{state.battery}', **{'class': q('pill battery'), 'tooltip': q(tr('Battery', '电池')), 'visible': 'false' if narrow else '{state.battery != ""}'})
    audio_btn = node(
        'button',
        {'class': '{state.muted ? "pill audio-btn muted" : "pill audio-btn"}',
         'onclick': q(bridge + ' show volume'),
         'onrightclick': q(desktop + ' volume mute'),
         'onmiddleclick': q(desktop + ' volume mute'),
         'timeout': q('5s'), 'visible': 'false' if very_narrow else 'true',
         'tooltip': '{state.muted ? ' + q(tr('Muted · Scroll volume · Right-click unmute', '已静音 · 滚轮调音量 · 右键取消静音')) + ' : ' + q(tr('Volume · Scroll adjust · Right-click mute', '音量 · 滚轮调节 · 右键静音')) + '}'},
        box(label('{state.muted ? "󰝟" : "󰕾"}'),
            label(q('${state.volume}%'), **{'visible': 'false' if narrow else '{state.has_audio}'}),
            spacing='3'),
    )
    audio = wheel(bridge + ' volume-step {}', audio_btn)
    network_button = node(
        'button',
        {'class': q('pill network-btn'), 'onclick': q(desktop + ' network'),
         'onrightclick': q(bridge + ' toggle-wifi'),
         'visible': '{state.bar_show_network}',
         'timeout': q('5s'), 'tooltip': q('{state.metrics_detail}')},
        box(label(q('󰖩'), **{'class': q('resource-icon')}),
            *([] if narrow else [label('{state.network_text}', **{'class': q('resource-value'), 'visible': '{state.network_text != "—"}'})]),
            spacing='3'),
    )
    bt_button = node(
        'button',
        {'class': '{state.bt_on ? "pill bt-btn active" : "pill bt-btn"}', 'onclick': q(desktop + ' bluetooth'),
         'onrightclick': q(bridge + ' toggle-bluetooth'),
         'timeout': q('5s'), 'visible': 'false' if very_narrow else '{state.bar_show_bt}', 'tooltip': '{state.bt_tooltip}'},
        label('{state.bt_icon}'),
    )
    perf_btn = node(
        'button',
        {'class': '{state.perf_mode == "gaming" ? "pill perf-btn perf-gaming" : state.perf_mode == "performance" ? "pill perf-btn perf-performance" : state.perf_mode == "eco" ? "pill perf-btn perf-eco" : "pill perf-btn perf-balanced"}',
         'onclick': q(bridge + ' perf-cycle'),
         'onrightclick': q(desktop + ' performance'),
         'onmiddleclick': q(bridge + ' perf-toggle-auto'),
         'timeout': q('5s'), 'visible': 'false' if very_narrow else '{state.bar_show_perf}',
         'tooltip': '{state.perf_tooltip}'},
        box(label('{state.perf_icon}', **{'class': q('perf-pill-icon')}),
            *([] if narrow else [
                label('{state.perf_label}', **{'class': q('perf-pill-label')}),
                label('{state.perf_auto_tag}', **{'class': q('perf-auto-tag'), 'visible': '{state.perf_auto}'}),
            ]),
            spacing='4'),
    )
    perf_control = wheel(bridge + ' perf-step {}', perf_btn)
    hardware = box(perf_control, *([] if narrow else [network_button]), bt_button, audio, battery, tray, spacing='2' if narrow else '4')
    actions = box(
        *([] if very_narrow else [button('󰂚', desktop + ' notification-toggle',
                                         tr('Notifications · Right-click Do Not Disturb', '通知中心 · 右键切换勿扰'),
                                         right=swaync_dnd,
                                         middle=swaync_dnd)]),
        button('󰒓', desktop + ' control',
               tr('Control Center · Right-click Power · Middle-click Shortcuts', '控制中心 · 右键电源菜单 · 中键快捷键'),
               css='pill control-btn bar-right',
               right=desktop + ' power',
               middle=desktop + ' shortcuts'),
        spacing='2' if narrow else '4',
    )
    sep = node('box', {'class': q('separator')})
    right = box(telemetry, sep, hardware, sep, actions, **{'class': segment, 'halign': q('end'), 'hexpand': 'false', 'spacing': '2' if narrow else '4'})
    return box(right, halign=q('end'), hexpand='true', **{'class': host_class})


def _render_island(*, narrow: bool, g: dict, desktop: str, bridge: str, swaync_dnd: str) -> str:
    q, node, label, box, button, wheel = _yuck_q, _yuck_node, _yuck_label, _yuck_box, _yuck_button, _yuck_wheel
    idle_media = wheel(
        bridge + ' volume-step {}',
        node('button', {'class': q('island-media-btn'), 'onclick': q(bridge + ' show media'),
                        'onrightclick': q(bridge + ' media-quick'),
                        'onmiddleclick': q(bridge + ' media-next'),
                        'timeout': q('5s'),
                        'tooltip': q(tr('Media · Right-click Play/Pause · Middle-click Next · Scroll Volume', '媒体 · 右键播放或暂停 · 中键下一曲 · 滚轮音量'))},
             label('{state.playing ? "󰎈" : "◈"}', **{'class': q('island-idle-icon')})),
    )
    idle_clock = node(
        'button',
        {'class': q('island-clock'), 'onclick': q(desktop + ' calendar'),
         'onrightclick': q(swaync_dnd),
         'timeout': q('5s'),
         'tooltip': q(tr('Calendar · Right-click Do Not Disturb', '日历 · 右键切换勿扰'))},
        box(label('{state.clock_time}', **{'class': q('clock-time')}),
            *([] if narrow else [label('{state.clock_date}', **{'class': q('clock-date'), 'visible': '{state.island_show_date}'})]),
            spacing='6', valign=q('center')),
    )
    idle = box(idle_media, idle_clock, **{'class': q('island-idle-row'), 'halign': q('center'), 'valign': q('center'), 'spacing': '6', 'visible': '{state.kind == "idle"}'})
    # Eww 0.6 evaluates GtkStack :selected before adding children, emitting
    # "Child name '0'/'1' not found in GtkStack" on every open/reload and
    # dropping non-zero initial selections. Mutually exclusive :visible
    # boxes match GtkStack's non-homogeneous sizing with zero GTK warnings.
    cover = box(
        node('image', {'path': '{state.cover != "" ? state.cover : ' + q(str(BASE / 'assets/icons/empty.svg')) + '}', 'image-width': '36', 'image-height': '36', 'visible': '{state.cover != ""}'}),
        node('image', {'icon': q('audio-x-generic-symbolic'), 'icon-size': q('dialog'), 'visible': '{state.cover == ""}'}),
        **{'class': q('island-cover')},
    )
    progress = box(
        node('progress', {'value': '{state.progress}', 'visible': '{state.has_progress}', 'hexpand': 'true'}),
        label(q(tr('Duration unavailable', '时长不可用')), **{'class': q('island-summary'), 'visible': '{!state.has_progress}'}),
        orientation=q('v'),
    )
    controls = box(
        button('⏮', bridge + ' media previous', tr('Previous track', '上一曲'), enabled='{state.can_previous}'),
        button('⏯', bridge + ' media play-pause', tr('Play or pause', '播放或暂停'), enabled='{state.can_toggle}', css='pill island-play'),
        button('⏭', bridge + ' media next', tr('Next track', '下一曲'), enabled='{state.can_next}'),
        **{'halign': q('center'), 'spacing': '10'},
    )
    title = label('{state.media ? state.title : ' + q(tr('No media playing', '暂无播放')) + '}', **{'class': q('island-title'), 'limit-width': '8' if narrow else '32', 'xalign': '0'})
    media = box(box(cover, title, orientation=q('v' if narrow else 'h'), spacing='10'), progress, controls, orientation=q('v'), spacing='6', visible='{state.kind == "media"}')
    slider_cmd = 'case "${state.kind}" in volume|brightness) ' + bridge + ' ${state.kind} {} ;; esac'
    slider = node('scale', {'orientation': q('h'), 'min': '0', 'max': '{state.kind == "brightness" ? 100 : (state.volume_max == 150 ? 150 : 100)}', 'draw-value': 'false', 'value': '{state.kind == "brightness" ? state.brightness : state.volume}', 'onchange': q(slider_cmd), 'timeout': q('5s'), 'active': '{state.kind == "brightness" ? state.has_brightness : state.has_audio}'})
    volume = box(label('{state.title}', **{'class': q('island-title'), 'limit-width': '8' if narrow else '32', 'wrap': 'true'}), slider, orientation=q('v'), spacing='6', visible='{state.kind == "volume" || state.kind == "brightness"}')
    notify_head = box(
        node('image', {'icon': '{state.notification_icon}', 'icon-size': q('large-toolbar')}),
        box(label('{state.notification_app}', **{'class': q('island-eyebrow'), 'xalign': '0', 'limit-width': '24'}),
            label('{state.title}', **{'class': q('island-title'), 'limit-width': '8' if narrow else '34', 'wrap': 'true', 'hexpand': 'true', 'xalign': '0'}),
            orientation=q('v'), spacing='1', hexpand='true'),
        button('×', bridge + ' dismiss', tr('Dismiss preview', '忽略')),
        spacing='8',
    )
    notification = box(notify_head, label('{state.summary}', **{'class': q('island-summary'), 'limit-width': '8' if narrow else '52', 'wrap': 'true', 'xalign': '0'}), orientation=q('v'), spacing='6', visible='{state.kind == "notification"}')
    perf_head = box(
        label('{state.perf_icon}', **{'class': q('island-perf-glyph')}),
        label('{state.title}', **{'class': q('island-title'), 'limit-width': '10' if narrow else '28', 'hexpand': 'true', 'xalign': '0'}),
        button('⚙', desktop + ' performance', tr('Open Performance tuning', '打开性能调优')),
        spacing='8',
    )
    perf_pills = box(
        button(tr('Eco', '节能'), bridge + ' perf-set eco', tr('Power Saver', '节能模式'), css='pill island-perf-chip'),
        button(tr('Bal', '平衡'), bridge + ' perf-set balanced', tr('Balanced', '平衡模式'), css='pill island-perf-chip'),
        button(tr('Perf', '性能'), bridge + ' perf-set performance', tr('Performance', '高性能'), css='pill island-perf-chip'),
        button(tr('Game', '游戏'), bridge + ' perf-set gaming', tr('Gaming', '游戏模式'), css='pill island-perf-chip'),
        spacing='6', halign=q('center'),
    )
    perf_osd = box(perf_head, label('{state.summary}', **{'class': q('island-summary'), 'limit-width': '10' if narrow else '48', 'wrap': 'true', 'xalign': '0'}), perf_pills, orientation=q('v'), spacing='6', visible='{state.kind == "perf"}')
    tray_page = box(node('systray', {'icon-size': '16', 'spacing': '4'}), visible='{state.kind == "tray"}')
    pages = box(idle, media, volume, notification, tray_page, perf_osd, orientation=q('v'))
    animated = '{round(' + str(g['collapsed']) + ' + (state.width - 96) * ' + str(g['island'] - g['collapsed']) + ' / 364, 0)}'
    # Eww's width/height property setter preserves allocated_height when
    # height is omitted: dynamic width would freeze an expanded page's
    # height. -1 keeps GTK's natural content height for every animation frame.
    island_class = '{state.reduced ? (state.open ? (state.playing ? "island expanded playing reduce-motion" : "island expanded reduce-motion") : (state.playing ? "island playing reduce-motion" : "island reduce-motion")) : (state.open ? (state.playing ? "island expanded playing" : "island expanded") : (state.playing ? "island playing" : "island"))}'
    return box(pages, **{'class': island_class, 'orientation': q('v'), 'valign': q('start'), 'width': animated, 'height': '-1'})


def render(monitors, *, size=12):
    q, node = _yuck_q, _yuck_node
    # GUI actions outlive the click handler. Niri owns and reaps the spawned
    # application; Eww's bounded command timeout cannot kill its foreground UI.
    # Strip input_region.so LD_PRELOAD from Eww child processes so Python bridge
    # and swaync-client do not map the entire GTK3/Cairo/Pango stack (~28 MiB RSS saved).
    clean_env = 'env -u LD_PRELOAD -u SELANDIA_EWW_INPUT_LIB -u SELANDIA_EWW_GEOMETRY -u SELANDIA_EWW_EXCLUSIVE_ZONE '
    desktop = clean_env + 'niri msg action spawn -- ' + shlex.quote(str(BASE / 'scripts/desktop'))
    bridge = clean_env + 'python3 -B ' + shlex.quote(str(BASE / 'shell/island.py'))
    swaync_dnd = clean_env + 'swaync-client --skip-wait -d'
    settings = load_settings()
    cached_height = _measure_capsule_height(settings['font'], size)
    use_fast_geom = geometry is _DEFAULT_GEOMETRY and capsule_height is _DEFAULT_CAPSULE_HEIGHT
    is_zh = i18n.get_language().startswith('zh')
    avatar_path = str(domain_art.surface('bar')) if monitors else ''
    host_class = '{state.reduced ? "bar-host reduce-motion" : "bar-host"}'
    initial = _initial_state(monitors, reduced_motion=settings['reduced_motion'])
    lines = ['(deflisten state :initial ' + q(json.dumps(initial)) + ' ' + q(bridge + ' listen') + ')']
    names: list[str] = []
    for index, (monitor, width) in enumerate(monitors):
        g = _geometry_with_height(width, size, height=cached_height) if use_fast_geom else geometry(width, size)
        narrow = g['compact']
        very_narrow = width < 900
        key = q(monitor)
        segment = q('segment compact' if narrow else 'segment')

        def window(name, content, anchor, win_width, namespace):
            names.append(name)
            geom = node('geometry', {'anchor': q(anchor), 'x': q('0px' if anchor == 'top center' else '12px'), 'y': q('12px'), 'width': q(str(win_width) + 'px'), 'height': q(str(g['height']) + 'px')})
            return node('defwindow ' + name, {'monitor': str(index), 'namespace': q(namespace), 'stacking': q('fg'), 'focusable': 'false', 'exclusive': 'false', 'resizable': 'true', 'geometry': geom}, content)

        left_outer = _render_left_capsule(
            key=key, narrow=narrow, segment=segment, is_zh=is_zh,
            height=g['height'], avatar_path=avatar_path, desktop=desktop, bridge=bridge, host_class=host_class,
        )
        lines.append(window('selandia-left-' + str(index), left_outer, 'top left', g['left'], 'selandia-bar-left'))
        right_outer = _render_right_capsule(
            narrow=narrow, very_narrow=very_narrow, segment=segment,
            desktop=desktop, bridge=bridge, swaync_dnd=swaync_dnd, host_class=host_class,
        )
        lines.append(window('selandia-right-' + str(index), right_outer, 'top right', g['right'], 'selandia-bar-right'))
        island_content = _render_island(narrow=narrow, g=g, desktop=desktop, bridge=bridge, swaync_dnd=swaync_dnd)
        lines.append(window('selandia-island-' + str(index), island_content, 'top center', g['collapsed'], 'selandia-island'))
    return '\n'.join(lines) + '\n', names


def unavailable(reason):
    component_preferences.health('eww-failed', reason)
    message=tr('Eww failed; systemd will restart it. Install missing dependencies: ',
               'Eww 失败，systemd 将自动重启。缺少依赖时安装：') + 'paru -S --needed eww anyrun'
    print(message+'\n'+str(reason),file=sys.stderr,flush=True)
    try:subprocess.run(['notify-send','-a','Selandia Niri',message],timeout=3,check=False)
    except (OSError,subprocess.SubprocessError):pass
    raise RuntimeError(str(reason))


def client(directory, *arguments, timeout=3):
    # Eww 0.6's IPC reply expires after 100ms. An ordinary `open` client
    # interprets that as a missing server and forks another daemon. Never let
    # clients start daemons: this supervisor exclusively owns and reaps one.
    return subprocess.run(['eww','--no-daemonize','-c',str(directory),*arguments],
                          capture_output=True,text=True,timeout=timeout)


def open_windows(directory, names, child):
    if not names:
        return
    client(directory,'open-many',*names)
    deadline=time.monotonic()+15
    while time.monotonic()<deadline:
        if child.poll() is not None:raise RuntimeError('Eww daemon exited while opening windows')
        active=client(directory,'active-windows')
        actual={line.partition(':')[0].strip() for line in active.stdout.splitlines()}
        if active.returncode==0 and actual==set(names):
            # All three native widgets must have been allocated as well.
            try:
                values=[json.loads((directory/'geometry'/(kind+'.json')).read_text()) for kind in ('left','right','island')]
                if all(value['width']>0 and value['capsules'] for value in values):return
            except (OSError,ValueError,KeyError):pass
        time.sleep(.1)
    raise RuntimeError('Eww windows did not become ready')


def wait_for_outputs(stopped, stopping, *, poll_interval=2.0):
    """Wait quietly while all monitors are disconnected instead of crash-looping."""
    while not stopping[0]:
        try:
            current=outputs()
        except (OSError,ValueError,RuntimeError):
            current=[]
        if current:
            return current
        if stopped.wait(poll_interval):
            return []
    return []


def bridge_alive(*, exclude_pid=None):
    import io_utils
    import island
    try:
        state=json.loads(island.endpoint().with_suffix('.json').read_text(encoding='utf-8'))
        pid=state['bridge_pid'];heartbeat=state['heartbeat']
        if type(pid) is not int or pid<=0 or type(heartbeat) is not int:return False
        if exclude_pid is not None and pid==exclude_pid:return False
        if not io_utils.is_pid_alive_non_zombie(pid):return False
        return 0<=time.monotonic()-heartbeat<10
    except (OSError,ValueError,KeyError,TypeError):return False


def _bridge_pid():
    import island
    try:
        state=json.loads(island.endpoint().with_suffix('.json').read_text(encoding='utf-8'))
        pid=state.get('bridge_pid')
        return pid if type(pid) is int and pid>0 else None
    except (OSError,ValueError,TypeError):
        return None


def _wait_bridge_ready(stopping, reload_requested, *, timeout=10.0, grace_exclude_pid=None):
    """Wait up to *timeout* seconds for a healthy island bridge, handling CSS/reload handoffs."""
    deadline=time.monotonic()+timeout
    # During live_reload, briefly prefer observing a new bridge PID (up to 1.5s) in case
    # Eww is still tearing down the old deflisten child; then accept any healthy bridge.
    prefer_new_until=time.monotonic()+1.5 if grace_exclude_pid is not None else 0.0
    while not stopping[0] and time.monotonic()<deadline:
        if reload_requested is not None and reload_requested.is_set():
            return True
        exclude=grace_exclude_pid if time.monotonic()<prefer_new_until else None
        if (bridge_alive(exclude_pid=exclude) if exclude is not None else bridge_alive()):
            return True
        time.sleep(.1)
    if reload_requested is not None and reload_requested.is_set():
        return True
    return bridge_alive()


def _atomic_write_config(path: Path, text: str) -> None:
    io_utils.atomic_write_text(path, text, mode=0o600, fsync_dir=False)


def _clear_geometry_markers(directory: Path) -> None:
    geo_dir = directory / 'geometry'
    for kind in ('left', 'right', 'island'):
        (geo_dir / (kind + '.json')).unlink(missing_ok=True)


def eww_environment(helper,directory):
    environment=eww_input.clean_environment()
    # Eww creates two async runtimes; cap their idle workers independently of
    # GTK/rendering and Tokio's on-demand blocking pool. Honour user overrides.
    environment.setdefault('TOKIO_WORKER_THREADS','2')
    environment.update(SELANDIA_EWW_INPUT_LIB=str(helper),SELANDIA_EWW_GEOMETRY=str(directory/'geometry'),
                       SELANDIA_EWW_EXCLUSIVE_ZONE=str(reserved_height(load_settings()['font_size'])-12),
                       LD_PRELOAD=str(helper)+(':'+environment['LD_PRELOAD'] if environment.get('LD_PRELOAD') else ''))
    return environment


def _write_exclusive_zone(directory, size):
    value = str(max(0, reserved_height(size) - 12))
    _atomic_write_config(directory / 'exclusive_zone', value + '\n')


def _write_runtime_info(directory, runtime_info, *, daemon_pid, font_size, language, reload_seq):
    io_utils.ensure_regular_or_absent(runtime_info)
    stat_info = io_utils.read_proc_stat_fields(os.getpid())
    appearance_path = directory / 'runtime.json'
    payload = json.dumps({
        'base': str(BASE.resolve()),
        'config': str(directory),
        'geometry': str(directory / 'geometry'),
        'ready': True,
        'daemon_pid': daemon_pid,
        'supervisor_pid': os.getpid(),
        'supervisor_starttime': stat_info[1] if stat_info is not None else None,
        'font_size': font_size,
        'language': language,
        'reload_seq': reload_seq,
    })
    io_utils.atomic_write_text(appearance_path, payload, mode=0o600, fsync_dir=False)
    os.replace(appearance_path, runtime_info)


def run():
    component_preferences.effective('bar')
    child=None;stopping=[False];failure=None
    stopped=threading.Event()
    reload_requested=threading.Event()
    def stop(*_):
        stopping[0]=True
        stopped.set()
    def request_reload(*_):
        reload_requested.set()
        stopped.set()
    # Register SIGUSR1 alongside SIGTERM/SIGINT BEFORE publishing runtime_info ready=True.
    for sig in (signal.SIGTERM,signal.SIGINT):signal.signal(sig,stop)
    signal.signal(signal.SIGUSR1, request_reload)
    runtime=io_utils.xdg_runtime_dir()
    runtime_info=runtime/'selandia-eww-runtime.json'
    with tempfile.TemporaryDirectory(prefix='selandia-eww-',dir=runtime) as temporary:
        directory=Path(temporary)
        try:
            helper=eww_input.library()
            environment=eww_environment(helper,directory)
            if os.environ.get('SELANDIA_PRIVATE_PROBE')=='1' and os.environ.get('SELANDIA_EWW_TRACE')=='1':environment['WAYLAND_DEBUG']='1'
            io_utils.ensure_regular_or_absent(runtime_info)
            appearance_path=directory/'runtime.json'
            io_utils.atomic_write_text(
                appearance_path,
                json.dumps({'config':str(directory),'geometry':str(directory/'geometry'),'supervisor_pid':os.getpid()}),
                mode=0o600, fsync_dir=False,
            )
            os.replace(appearance_path,runtime_info)
            previous=wait_for_outputs(stopped,stopping)
            if stopping[0] or not previous:
                return
            import appearance
            settings=load_settings()
            appearance.apply_settings(settings,bar='eww')
            _write_exclusive_zone(directory, settings['font_size'])
            text,names=render(previous,size=settings['font_size'])
            _atomic_write_config(directory/'eww.yuck', text)
            _atomic_write_config(directory/'eww.css', '@import '+json.dumps(str(BASE/'theme/eww.css'))+';\n')
            child=subprocess.Popen(['eww','--force-wayland','--no-daemonize','-c',str(directory),'daemon'],env=environment)
            deadline=time.monotonic()+6
            while not stopping[0] and time.monotonic()<deadline:
                if child.poll() is not None:raise RuntimeError('Eww daemon exited')
                ping=client(directory,'ping',timeout=2)
                if ping.returncode==0:break
                time.sleep(.1)
            else:
                if not stopping[0]:raise RuntimeError('Eww daemon not ready')
            if stopping[0]:
                return
            open_windows(directory,names,child)
            if not _wait_bridge_ready(stopping, None, timeout=10.0) and not stopping[0]:
                raise RuntimeError('Island event bridge did not become ready')
            reload_seq=0
            _write_runtime_info(directory, runtime_info, daemon_pid=child.pid,
                                font_size=settings['font_size'], language=i18n.get_language(), reload_seq=reload_seq)
            component_preferences.health('eww-ready')
            expected=hashlib.sha256((directory/'eww.yuck').read_bytes()).digest()
            last_check=time.monotonic()
            def live_reload(target_outputs, *, outputs_changed=False):
                nonlocal expected, previous, reload_seq
                cur_size=load_settings()['font_size']
                cur_lang=i18n.get_language()
                _write_exclusive_zone(directory, cur_size)
                new_text,new_names=render(target_outputs,size=cur_size)
                old_bridge=_bridge_pid()
                _atomic_write_config(directory/'eww.yuck', new_text)
                _atomic_write_config(directory/'eww.css', '@import '+json.dumps(str(BASE/'theme/eww.css'))+';\n')
                expected=hashlib.sha256(new_text.encode()).digest()
                if outputs_changed:
                    client(directory,'close-all')
                    _clear_geometry_markers(directory)
                client(directory,'reload')
                if new_names:
                    active=client(directory,'active-windows')
                    actual={line.partition(':')[0].strip() for line in active.stdout.splitlines()} if active.returncode==0 else set()
                    if outputs_changed or actual!=set(new_names):
                        open_windows(directory,new_names,child)
                    if not _wait_bridge_ready(stopping, reload_requested, timeout=10.0, grace_exclude_pid=old_bridge):
                        if not stopping[0] and not reload_requested.is_set():
                            raise RuntimeError('Island event bridge did not become ready')
                reload_seq+=1
                _write_runtime_info(directory, runtime_info, daemon_pid=child.pid,
                                    font_size=cur_size, language=cur_lang, reload_seq=reload_seq)
                previous=target_outputs
            while not stopping[0] and child.poll() is None:
                if stopped.wait(1):
                    if stopping[0]:
                        break
                    stopped.clear()
                if reload_requested.is_set():
                    reload_requested.clear()
                    current=outputs()
                    live_reload(current, outputs_changed=(current!=previous))
                    last_check=time.monotonic()
                    continue
                if time.monotonic()-last_check>=10:
                    last_check=time.monotonic()
                    if hashlib.sha256((directory/'eww.yuck').read_bytes()).digest()!=expected:raise RuntimeError('Eww runtime configuration changed unexpectedly')
                    # Grace window prevents killing Eww when a CSS hot-reload restarts
                    # island.py listen right as the 10s heartbeat check fires.
                    if previous and not bridge_alive():
                        if not _wait_bridge_ready(stopping, reload_requested, timeout=5.0):
                            if not stopping[0] and not reload_requested.is_set():
                                raise RuntimeError('Island event bridge stopped')
                    current=outputs()
                    if current!=previous:
                        live_reload(current, outputs_changed=True)
            if not stopping[0]:raise RuntimeError('Eww daemon stopped unexpectedly')
        except (OSError,ValueError,RuntimeError,subprocess.SubprocessError) as error:
            _event_loop.reap_process(child, terminate_timeout=3.0, kill_timeout=3.0, close_streams=False)
            child=None
            if not stopping[0]:failure=str(error)
        finally:
            if child is not None and child.poll() is None:
                _event_loop.reap_process(child, terminate_timeout=5.0, kill_timeout=3.0, close_streams=False)
            try:
                recorded=json.loads(runtime_info.read_text(encoding='utf-8'))
                if isinstance(recorded,dict) and recorded.get('supervisor_pid') in (None, os.getpid()):
                    runtime_info.unlink(missing_ok=True)
            except (OSError,ValueError,TypeError):
                pass
    if failure and not stopping[0]:unavailable(failure)


if __name__=='__main__':run()
