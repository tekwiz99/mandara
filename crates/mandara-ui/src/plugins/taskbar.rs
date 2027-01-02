//! Taskbar plugin: your pinned and running apps as icons in the bar (the
//! Taskbar bar style centres them next to the launcher).
//!
//! Pinned apps are the dock's (`dock.pinned`, so pinning in either place
//! pins in both), then every other app with a window, in the order the
//! window list gives. The windows come from the shared window list
//! (`wlr-foreign-toplevel` / `ext-foreign-toplevel`); where the compositor
//! offers neither, the compositor driver's client list marks what runs, and
//! a click starts the app (which raises its window) instead of focusing it.
//! Click: start, focus, or — the focused app with one window — minimize;
//! middle click: a new window, or close the one in front; right click: the
//! dock's menu for the app. The buttons take presses over the bar's whole
//! depth, so the pointer can rest at the edge of the screen.
//! `isolate_displays` leaves windows on other displays to their own bars.
//!
//! Its look is `[plugins.settings.taskbar]` ([`TaskbarSettings`]): the
//! buttons straight on the bar or on a tray of the dock's glass (classic or
//! liquid, with grain), the running mark, how the focused app stands out,
//! names beside the icons, one button per app or per window, window counts
//! and coral for apps asking for attention. Without the table it looks as
//! it always did.
//!
//! With `previews` on, resting on an app (or right-clicking it, if you like)
//! shows pictures of its windows in the item's panel ([`previews`]).

// Rules for AI agents, and for people, who change this plugin. Each is a
// mistake that was made and fixed in Mandara's plugins; see "Rules for plugin
// code" in docs/performance.md. Do not remove or shorten this block.
//
// 1. Redraw only for what is shown. Use `model_view`, or `domain_view` with
//    exactly the domains read here, plus `follow` / `follow_with` for other
//    entities. Add no view that redraws on every change in the shell.
// 2. Never call `cx.refresh_windows()` or `window.refresh()` for one view:
//    notify that view alone, and only when something visible changed.
// 3. Per frame, never copy settings, state or lists, and never parse, sort or
//    format again: borrow, or keep the result by the key that changes it.
// 4. Never redraw a whole view to move a small part: use `paint_live`. Use
//    `redraw_in` only for the next visible step, never a new timer per frame.
// 5. Nothing goes on unseen: timers, polls, threads, sound taps and decoded
//    pictures end with the panel, the plugin, the lock screen or dark screens.
// 6. Files, processes, the network and parsing stay off the UI thread, and
//    read no more than is shown.
// 7. Measure release builds before and after. Never give up speed for memory,
//    never lose an update, and add no other memory allocator.

pub(crate) mod previews;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Weak};

use gpui::{
    Bounds, FontWeight, InteractiveElement as _, IntoElement, MouseButton, ParentElement, Pixels, SharedString,
    StatefulInteractiveElement as _, Styled, Window, div, prelude::FluentBuilder as _, px,
};
use mandara_config::{BarPosition, ShellConfig};
use mandara_config::taskbar::{
    FocusStyle, TaskbarIndicator, TaskbarLabels, TaskbarMaterial, TaskbarPreviews, TaskbarSettings,
};
use mandara_core::ToGpui;
use mandara_plugins::{PluginInstance, PluginManifest, PluginRegistry, Zone};
use mandara_services::toplevels::{Toplevel, ToplevelCommand};
use mandara_theme::{Color, MandaraPalette};

use super::view::domain_view_observing;
use crate::apps::App as DesktopApp;
use crate::bidi::Bidi as _;
use crate::hub::{Domains, hub};
use crate::kit::text;

pub const ID: &str = mandara_config::bar_styles::TASKBAR;

/// The button round an icon, the running mark under it, logical px.
const BUTTON_PAD_PX: f32 = 5.0;
const MARK_W_PX: f32 = 6.0;
const MARK_W_FOCUSED_PX: f32 = 14.0;
const MARK_H_PX: f32 = 2.5;
/// The mark's gap to the button's bottom edge.
const MARK_INSET_PX: f32 = 1.0;
/// Dots: size and gap; Glow: its light `(alpha focused, alpha running,
/// blur)`, small, as MangoWM blurs alpha into halos.
const DOT_PX: f32 = 3.0;
const DOT_GAP_PX: f32 = 2.0;
const GLOW: (f32, f32, f32) = (0.7, 0.35, 4.0);
/// Most indicator dots per app.
const MAX_DOTS: usize = 3;
/// A labelled button: the gap between icon and name, and the room after it.
const LABEL_GAP_PX: f32 = 6.0;
const LABEL_END_PX: f32 = 9.0;
/// The window count: its size, inset from the button's corner and text.
const COUNT_PX: f32 = 12.0;
const COUNT_INSET_PX: f32 = 1.0;
const COUNT_TEXT_PX: f32 = 8.5;
const COUNT_PAD_PX: f32 = 3.0;
/// The glass tray's padding round the buttons (taken from the buttons'
/// own padding, so the bar's height never changes).
const TRAY_PAD_PX: f32 = 2.0;
/// Most buttons shown (the rest are left out, like a full taskbar).
const MAX_SLOTS: usize = 24;
/// A button's hover group: its face lights up wherever the press counts.
const BUTTON: &str = "taskbar-button";
/// State layers: hover, pressed, the focused tint and accent wash, and an
/// urgent app's coral wash.
const HOVER_ALPHA: f32 = 0.10;
const PRESS_ALPHA: f32 = 0.16;
const FOCUSED_ALPHA: f32 = 0.16;
const ACCENT_ALPHA: f32 = 0.18;
const URGENT_ALPHA: f32 = 0.16;
/// The Raised focus: a glass key `(alpha dark, alpha light)` on a tight
/// contact shadow.
const RAISED_ALPHA: (f32, f32) = (0.13, 0.92);
const RAISED_SHADOW: (f32, f32, f32) = (0.22, 1.0, 2.0);

/// One button: an app, pinned or running, and its windows.
#[derive(Clone, Debug, PartialEq)]
pub struct Slot {
    /// Desktop id (pinned) or window app id (running).
    pub key: String,
    /// The app id its icon is looked up by.
    pub icon: String,
    pub pinned: bool,
    /// Its windows, most recently used first (empty: not running, or no
    /// window list).
    pub windows: Vec<u64>,
    pub running: bool,
    pub focused: bool,
    /// The button is one window of an app that has a button for each.
    pub alone: bool,
    /// That window's title.
    pub title: Option<String>,
    /// The app has windows this button doesn't stand for.
    pub part: bool,
}

impl Slot {
    /// The one window this button stands for, when each has its own.
    fn only_window(&self) -> Option<u64> {
        self.windows.first().copied().filter(|_| self.alone)
    }
}

/// The output whose windows alone count, if only those on the bar's own do.
fn only_on<'a>(s: &TaskbarSettings, monitor: &'a str) -> Option<&'a str> {
    (s.isolate_displays && !monitor.is_empty()).then_some(monitor)
}

/// The buttons for `pinned` apps and running `windows` (`clients` from the
/// compositor when there is no window list). `on`: only for windows on that
/// output, or whose output nobody tells.
pub fn slots(
    pinned: &[String],
    windows: &[Toplevel],
    on: Option<&str>,
    clients: &[(String, bool)],
    apps: &[DesktopApp],
) -> Vec<Slot> {
    let mut out: Vec<Slot> = Vec::with_capacity(pinned.len() + windows.len().min(MAX_SLOTS));
    let here = |w: &Toplevel| on.is_none_or(|on| w.outputs.is_empty() || w.outputs.iter().any(|o| o == on));
    for p in pinned
        .iter()
        .filter(|p| p.as_str() != mandara_config::dock::LAUNCHER_PIN)
    {
        let entry = apps.iter().find(|a| a.id.eq_ignore_ascii_case(p));
        let all = || windows.iter().filter(|w| super::dock::model::belongs(&w.app_id, p, entry));
        let mine: Vec<&Toplevel> = all().filter(|w| here(w)).collect();
        // A pin of an app that isn't installed (and doesn't run) is left out.
        if entry.is_none() && mine.is_empty() && !apps.is_empty() {
            continue;
        }
        let icon = entry
            .map(|e| e.id.clone())
            .or_else(|| mine.first().map(|w| w.app_id.clone()))
            .unwrap_or_else(|| p.clone());
        out.push(Slot {
            key: p.clone(),
            icon,
            pinned: true,
            windows: mine.iter().map(|w| w.id).collect(),
            running: !mine.is_empty(),
            focused: mine.iter().any(|w| w.activated),
            alone: false,
            title: None,
            part: on.is_some() && all().count() > mine.len(),
        });
    }
    let claimed = |out: &[Slot], w: &Toplevel| {
        out.iter().any(|s| {
            s.windows.contains(&w.id) || (!s.pinned && crate::windows::same_app(&s.key, &w.app_id))
        })
    };
    // Other running apps in window-creation order: stable while you
    // switch between them.
    let mut by_age: Vec<&Toplevel> = windows
        .iter()
        .filter(|w| !crate::windows::is_shell(&w.app_id) && w.parent.is_none() && here(w))
        .collect();
    by_age.sort_by_key(|w| w.id);
    for w in by_age {
        if out.len() >= MAX_SLOTS {
            break;
        }
        if let Some(s) = out
            .iter_mut()
            .find(|s| !s.pinned && crate::windows::same_app(&s.key, &w.app_id))
        {
            s.windows.push(w.id);
            s.focused |= w.activated;
            continue;
        }
        if claimed(&out, w) {
            continue;
        }
        out.push(Slot {
            key: w.app_id.clone(),
            icon: w.app_id.clone(),
            pinned: false,
            windows: vec![w.id],
            running: true,
            focused: w.activated,
            alone: false,
            title: None,
            part: on.is_some() && windows.iter().any(|o| !here(o) && crate::windows::same_app(&w.app_id, &o.app_id)),
        });
    }
    // No window list: the compositor's clients say what runs.
    if windows.is_empty() {
        for (app_id, focused) in clients
            .iter()
            .filter(|(a, _)| !a.is_empty() && !crate::windows::is_shell(a))
        {
            if let Some(s) = out.iter_mut().find(|s| {
                crate::windows::same_app(&s.key, app_id)
                    || apps.iter().any(|a| {
                        a.id.eq_ignore_ascii_case(&s.key)
                            && super::dock::model::belongs(app_id, &s.key, Some(a))
                    })
            }) {
                s.running = true;
                s.focused |= *focused;
            } else if out.len() < MAX_SLOTS {
                out.push(Slot {
                    key: app_id.clone(),
                    icon: app_id.clone(),
                    pinned: false,
                    windows: Vec::new(),
                    running: true,
                    focused: *focused,
                    alone: false,
                    title: None,
                    part: false,
                });
            }
        }
    }
    out
}

/// One button per window (`group_windows = false`): an app's windows split
/// into buttons of their own, oldest first, so they keep their places as
/// focus moves; apps without windows keep their single button.
pub fn ungroup(slots: Vec<Slot>, windows: &[Toplevel]) -> Vec<Slot> {
    let mut out = Vec::with_capacity(slots.len());
    for slot in slots {
        // The bar's limit holds for every button, singletons included.
        if out.len() >= MAX_SLOTS {
            break;
        }
        if slot.windows.len() < 2 {
            out.push(slot);
            continue;
        }
        let mut ids = slot.windows.clone();
        ids.sort_unstable();
        for (i, id) in ids.into_iter().enumerate() {
            if out.len() >= MAX_SLOTS {
                break;
            }
            let w = windows.iter().find(|w| w.id == id);
            out.push(Slot {
                windows: vec![id],
                focused: w.is_some_and(|w| w.activated),
                alone: true,
                part: true,
                title: w.map(|w| w.title.clone()).filter(|t| !t.is_empty()),
                pinned: slot.pinned && i == 0,
                ..slot.clone()
            });
        }
    }
    out
}

/// What a click on `slot` does.
#[derive(Debug, PartialEq, Eq)]
pub enum Click {
    Launch,
    Focus(u64),
    Minimize(u64),
}

pub fn click(slot: &Slot, windows: &[Toplevel]) -> Click {
    match slot.windows.as_slice() {
        [] => Click::Launch,
        [only] if slot.focused && windows.iter().any(|w| w.id == *only && !w.minimized) => {
            Click::Minimize(*only)
        }
        // The focused app: its next window; else its latest.
        ids => Click::Focus(if slot.focused {
            ids.get(1).copied().unwrap_or(ids[0])
        } else {
            ids[0]
        }),
    }
}

/// The windows of `slot` as they are now, the one used last first.
fn windows_in(slot: &Slot, windows: &[Toplevel]) -> Vec<Toplevel> {
    windows.iter().filter(|w| slot.windows.contains(&w.id)).cloned().collect()
}

/// `slot` as the dock's menu knows apps, its windows with their latest titles.
fn menu_item(slot: &Slot, windows: &[Toplevel], apps: &[DesktopApp], dock: &mandara_config::dock::DockConfig) -> super::dock::model::Item {
    let desktop = crate::windows::desktop_entry_for(&slot.key, apps).cloned();
    super::dock::model::Item {
        key: slot.key.clone(),
        icon_id: slot.icon.clone(),
        name: desktop.as_ref().map_or_else(|| super::window::app_name(&slot.key), |d| d.name.clone()),
        desktop,
        windows: windows_in(slot, windows),
        pinned: dock.is_pinned(&slot.key),
        recent: false,
        kind: super::dock::model::Kind::App,
    }
}

/// Whether `slot` shows its name under `labels`.
pub fn labelled(slot: &Slot, labels: TaskbarLabels) -> bool {
    match labels {
        TaskbarLabels::None => false,
        TaskbarLabels::Focused => slot.focused,
        TaskbarLabels::Running => slot.running,
    }
}

/// An icon and its padding as large as asked for, or what of them fits
/// `across` a side bar inside a tray's `edge` (0: not known yet).
fn fit_across(across: f32, icon: f32, pad: f32, edge: f32) -> (f32, f32) {
    let room = across - edge * 2.0;
    if room <= 0.0 {
        return (icon, pad);
    }
    let icon = icon.min(room);
    (icon, pad.min((room - icon) / 2.0))
}

/// Whether any button can show a window's title (else a new title alone
/// changes nothing in the bar).
fn shows_titles(s: &TaskbarSettings) -> bool {
    s.labels != TaskbarLabels::None && !s.group_windows
}

/// A button's corner radius in the bar's item shape.
fn radius(shape: mandara_config::surfaces::BarItemShape, side: f32) -> f32 {
    use mandara_config::surfaces::BarItemShape;
    side * match shape {
        BarItemShape::Capsule => 0.5,
        BarItemShape::Squircle | BarItemShape::Connected => 0.3,
        BarItemShape::Tile => 0.22,
    }
}

/// Opens the app's menu beside the button at `place`, which is as deep as its
/// bar; `vertical`: a side bar.
fn open_menu(slot: &Slot, place: Bounds<Pixels>, vertical: bool, force: bool, window: &Window, cx: &mut gpui::App) {
    let Some(output) = crate::outputs::output_of(window, cx).or_else(|| crate::outputs::focused_monitor(cx)) else { return };
    let catalog = crate::apps::changes::init(cx);
    let cfg = crate::state::config(cx).read(cx).snapshot();
    let windows = crate::windows::init(cx);
    let item = menu_item(slot, windows.read(cx).list(), &catalog.read(cx).apps, &cfg.dock);
    let (bar, screen) = (window.viewport_size(), super::dock::output_size(&output, cx));
    let at = crate::bar_menu::on_output(
        (f32::from(place.origin.x), f32::from(place.origin.y)),
        (f32::from(bar.width), f32::from(bar.height)),
        screen,
        cfg.bar().position,
    );
    let (w, h) = (f32::from(place.size.width), f32::from(place.size.height));
    let far = if vertical { at.0 + w / 2.0 > screen.0 / 2.0 } else { at.1 + h / 2.0 > screen.1 / 2.0 };
    let edge = match (vertical, far) {
        (true, true) => BarPosition::Right,
        (true, false) => BarPosition::Left,
        (false, true) => BarPosition::Bottom,
        (false, false) => BarPosition::Top,
    };
    super::dock::menu::open_from_bar(item, slot.part, force, output, (at.0, at.1, w, h), edge, cx);
}

fn launch(key: &str, cx: &mut gpui::App) {
    let catalog = crate::apps::changes::init(cx);
    let apps = catalog.read(cx).apps.clone();
    let Some(app) = apps
        .iter()
        .find(|a| a.id.eq_ignore_ascii_case(key))
        .or_else(|| crate::windows::desktop_entry_for(key, &apps))
    else {
        tracing::warn!("taskbar: no desktop entry for {key}");
        return;
    };
    let options = crate::state::config(cx).read(cx).get().launch_options();
    if let Err(err) = crate::apps::launch_with(app, None, &options) {
        tracing::warn!("taskbar: {err}");
    }
}

/// The taskbar's settings, parsed once per config snapshot (the snapshot
/// held weakly, so an old config is never kept alive for it).
#[derive(Default)]
struct Settings(RefCell<Option<(Weak<ShellConfig>, Arc<TaskbarSettings>)>>);

impl Settings {
    fn of(&self, cfg: &Arc<ShellConfig>) -> Arc<TaskbarSettings> {
        let mut cached = self.0.borrow_mut();
        if let Some((owner, s)) = cached.as_ref()
            && owner.upgrade().is_some_and(|o| Arc::ptr_eq(&o, cfg))
        {
            return s.clone();
        }
        let s = Arc::new(TaskbarSettings::from_plugins(&cfg.plugins));
        *cached = Some((Arc::downgrade(cfg), s.clone()));
        s
    }
}

/// The running mark of a button `side` px tall whose icon centre sits
/// `centre` px from its start.
fn indicator(
    s: &TaskbarSettings,
    slot: &Slot,
    urgent: bool,
    centre: f32,
    palette: &MandaraPalette,
) -> Option<gpui::AnyElement> {
    if !slot.running || s.indicator == TaskbarIndicator::None {
        return None;
    }
    let tint = if urgent {
        palette.urgent_coral
    } else if slot.focused {
        palette.primary
    } else {
        palette.on_surface_variant
    };
    let mark = |w: f32, h: f32| {
        div()
            .flex_none()
            .w(px(w))
            .h(px(h))
            .rounded_full()
            .bg(tint.hsla())
    };
    let row = match s.indicator {
        TaskbarIndicator::Line => mark(
            if slot.focused {
                MARK_W_FOCUSED_PX
            } else {
                MARK_W_PX
            },
            MARK_H_PX,
        )
        .into_any_element(),
        TaskbarIndicator::Dot => mark(DOT_PX, DOT_PX).into_any_element(),
        TaskbarIndicator::Dots => div()
            .flex_none()
            .flex()
            .gap(px(DOT_GAP_PX))
            .children((0..slot.windows.len().clamp(1, MAX_DOTS)).map(|_| mark(DOT_PX, DOT_PX)))
            .into_any_element(),
        TaskbarIndicator::Glow => {
            let alpha = if slot.focused || urgent {
                GLOW.0
            } else {
                GLOW.1
            };
            mark(
                if slot.focused {
                    MARK_W_FOCUSED_PX
                } else {
                    MARK_W_PX
                },
                MARK_H_PX,
            )
            .shadow(vec![crate::plugins::panel_fx::glow(
                tint.with_alpha(alpha),
                GLOW.2,
                0.0,
                0.0,
            )])
            .into_any_element()
        }
        TaskbarIndicator::None => return None,
    };
    // Centred under the icon (the mark's own width is unknown here: a
    // zero-width centring box does it), from the button's reading start.
    let at = div().absolute().bottom(px(MARK_INSET_PX));
    let at = at.inset_start(px(centre));
    Some(
        at.w(px(0.0))
            .flex()
            .justify_center()
            .child(row)
            .into_any_element(),
    )
}

pub fn register(r: &mut PluginRegistry) {
    r.register(
        PluginManifest::builtin(
            ID,
            mandara_i18n::tk("Taskbar"),
            mandara_i18n::tk("Your pinned and running apps in the bar"),
            Some(Zone::Center),
        )
        .opt_in(),
        |window, cx, panel_cx| {
            let monitor: SharedString = panel_cx.monitor().to_string().into();
            let windows = crate::windows::init(cx);
            let catalog = crate::apps::changes::init(cx);
            let (followed, installed) = (windows.clone(), catalog.clone());
            let settings = Rc::new(Settings::default());
            let looks = settings.clone();
            let panel = previews::panel(monitor.clone(), window, cx);
            // Where each button is drawn, for its panel to come out of.
            let places: RefCell<Vec<crate::peek::Place>> = RefCell::default();
            let bar = domain_view_observing(
                Domains::CLIENTS.union(Domains::NAVIGATION),
                None,
                move |cx| {
                    let mut seen = followed.read(cx).arrangement();
                    Some(cx.observe(&followed, move |_, windows, cx| {
                        let now = windows.read(cx).arrangement();
                        let moved = now != std::mem::replace(&mut seen, now);
                        if moved || shows_titles(&looks.of(&crate::state::config(cx).read(cx).snapshot())) {
                            cx.notify();
                        }
                    }))
                },
                move |palette, window, cx| {
                    let cx_ref: &gpui::App = cx;
                    let list = windows.read(cx_ref).list();
                    let apps = catalog.read(cx_ref).apps.clone();
                    let cfg = crate::state::config(cx_ref).read(cx_ref).snapshot();
                    let s = settings.of(&cfg);
                    let hub = hub(cx_ref).read(cx_ref);
                    let clients: Vec<(String, bool)> = if list.is_empty() {
                        hub.clients
                            .iter()
                            .filter(|c| only_on(&s, &monitor).is_none_or(|on| c.monitor.is_empty() || c.monitor == on))
                            .map(|c| (c.app_id.clone(), c.focused))
                            .collect()
                    } else {
                        Vec::new()
                    };
                    let urgent_ids = if s.urgent {
                        super::dock::model::urgent_apps(&hub.clients, &hub.navigation)
                    } else {
                        Vec::new()
                    };
                    let mut slots = slots(&cfg.dock.pinned, list, only_on(&s, &monitor), &clients, &apps);
                    if !s.group_windows {
                        slots = ungroup(slots, list);
                    }
                    let monochrome =
                        cfg.appearance.bar_icons == mandara_config::IconStyle::Monochrome;
                    let icon = crate::style::bar_icon(s.icon_size);
                    // On a tray the buttons give up its padding: the bar keeps its height.
                    let tray = s.material != TaskbarMaterial::None;
                    let pad = if tray {
                        BUTTON_PAD_PX - TRAY_PAD_PX
                    } else {
                        BUTTON_PAD_PX
                    };
                    // A column is no wider than its bar, or the bar leaves it out.
                    let vertical = crate::bar::vertical(cx_ref);
                    let (icon, pad) = if vertical { fit_across(crate::bar::across(), icon, pad, if tray { TRAY_PAD_PX } else { 0.0 }) } else { (icon, pad) };
                    let side = icon + pad * 2.0;
                    let tray_h = side + if tray { TRAY_PAD_PX * 2.0 } else { 0.0 };
                    let tray_r = radius(cfg.bar().item_shape, tray_h);
                    // A press counts over the bar's whole depth, to its edges.
                    let room = crate::bar::across().max(tray_h);
                    let reach = crate::bar::reach();
                    let depth = room + reach * 2.0;
                    let radius = if tray {
                        crate::style::concentric(tray_r, TRAY_PAD_PX)
                    } else {
                        radius(cfg.bar().item_shape, side)
                    };
                    let accent = crate::plugins::panel_fx::readable(palette.primary, palette);
                    let raised_alpha = if palette.is_dark {
                        RAISED_ALPHA.0
                    } else {
                        RAISED_ALPHA.1
                    };
                    let raised_fill = if palette.is_dark {
                        palette.on_surface.with_alpha(raised_alpha)
                    } else {
                        Color::oklch(1.0, 0.0, 0.0).with_alpha(raised_alpha)
                    };
                    let raised_shadow = || {
                        let mut shadow = crate::plugins::panel_fx::rim(palette);
                        shadow.push(gpui::BoxShadow {
                            color: crate::plugins::panel_fx::shadow_ink(palette)
                                .with_alpha(RAISED_SHADOW.0)
                                .hsla(),
                            offset: gpui::point(px(0.0), px(RAISED_SHADOW.1)),
                            blur_radius: px(RAISED_SHADOW.2),
                            spread_radius: px(0.0),
                            inset: false,
                        });
                        shadow
                    };
                    places.borrow_mut().resize_with(slots.len(), Default::default);
                    let shown = previews::shown(cx_ref);
                    let buttons = slots.into_iter().enumerate().map(|(i, slot)| {
                        // One copy for all that a press may need.
                        let slot = Rc::new(slot);
                        let (slot_menu, slot_middle) = (slot.clone(), slot.clone());
                        let open = shown.as_ref().is_some_and(|about| about.is(&slot));
                        let place = places.borrow()[i].clone();
                        let about = (s.previews != TaskbarPreviews::Off && !slot.windows.is_empty()).then(|| previews::About::of(&slot));
                        let hover = about.clone().filter(|_| s.previews == TaskbarPreviews::Hover).map(|about| (about, place.clone()));
                        let pictures = about.filter(|_| s.right_click_previews());
                        let urgent = !slot.focused
                            && urgent_ids.iter().any(|u| {
                                crate::windows::same_app(&slot.key, u)
                                    || crate::windows::same_app(&slot.icon, u)
                            });
                        // (A side bar has no room for names.)
                        let label: Option<SharedString> = (!vertical && labelled(&slot, s.labels)).then(|| {
                            slot.title
                                .clone()
                                .or_else(|| {
                                    apps.iter()
                                        .find(|a| a.id.eq_ignore_ascii_case(&slot.key))
                                        .or_else(|| {
                                            crate::windows::desktop_entry_for(&slot.key, &apps)
                                        })
                                        .map(|a| a.name.clone())
                                })
                                .unwrap_or_else(|| slot.key.clone())
                                .into()
                        });
                        let count = (s.window_count && slot.windows.len() >= 2)
                            .then_some(slot.windows.len());
                        let labelled = label.is_some();
                        let (windows_click, windows_middle, middle) = (windows.clone(), windows.clone(), s.middle_click);
                        let mark = indicator(
                            &s,
                            &slot,
                            urgent,
                            if labelled {
                                pad + icon / 2.0
                            } else {
                                side / 2.0
                            },
                            palette,
                        );
                        let focus_fill = match s.focus_style {
                            _ if !slot.focused => None,
                            FocusStyle::Tint => Some(palette.on_surface.with_alpha(FOCUSED_ALPHA)),
                            FocusStyle::Raised => Some(raised_fill),
                            FocusStyle::Accent => Some(accent.with_alpha(ACCENT_ALPHA)),
                            FocusStyle::None => None,
                        };
                        let face = div()
                            .id("face")
                            .relative()
                            .h(px(side))
                            .min_w(px(side))
                            .flex_none()
                            .row()
                            .items_center()
                            .rounded(px(radius))
                            .when(label.is_none(), |el| el.w(px(side)).justify_center())
                            .when(label.is_some(), |el| {
                                el.max_w(px(side + s.label_width))
                                    .pad_start(px(pad))
                                    .pad_end(px(LABEL_END_PX))
                                    .gap(px(LABEL_GAP_PX))
                            })
                            .when_some(focus_fill, |el, c| el.bg(c.hsla()))
                            .when(slot.focused && s.focus_style == FocusStyle::Raised, |el| {
                                el.shadow(raised_shadow())
                            })
                            .when(urgent, |el| {
                                el.bg(palette.urgent_coral.with_alpha(URGENT_ALPHA).hsla())
                            })
                            .group_hover(BUTTON, |st| st.bg(palette.on_surface.with_alpha(HOVER_ALPHA).hsla()))
                            .group_active(BUTTON, |st| st.bg(palette.on_surface.with_alpha(PRESS_ALPHA).hsla()))
                            .opacity(if slot.running || !slot.pinned {
                                1.0
                            } else {
                                cfg.dock.inactive_opacity.clamp(0.4, 1.0)
                            })
                            .child(div().flex_none().child(super::workspaces::app_icon(
                                &slot.icon,
                                icon,
                                palette.on_surface,
                                monochrome,
                                palette,
                            )))
                            .when_some(label, |el, l| {
                                el.child(
                                    div()
                                        .min_w(px(0.0))
                                        .truncate()
                                        .text_size(px(text::body_s()))
                                        .font_weight(if slot.focused {
                                            FontWeight::MEDIUM
                                        } else {
                                            FontWeight::NORMAL
                                        })
                                        .text_color(if slot.focused {
                                            palette.on_surface.hsla()
                                        } else {
                                            palette.on_surface_variant.hsla()
                                        })
                                        .child(l),
                                )
                            })
                            .children(mark)
                            // The app whose windows the panel shows.
                            .when(open && !slot.focused, |el| el.bg(palette.on_surface.with_alpha(HOVER_ALPHA).hsla()))
                            .when_some(count, |el, n| {
                                // Beside a name it follows the name; on an icon it sits in the corner.
                                let badge = if labelled {
                                    div().flex_none()
                                } else {
                                    div()
                                        .absolute()
                                        .top(px(COUNT_INSET_PX))
                                        .inset_end(px(COUNT_INSET_PX))
                                };
                                el.child(
                                    badge
                                        .min_w(px(COUNT_PX))
                                        .h(px(COUNT_PX))
                                        .px(px(COUNT_PAD_PX))
                                        .rounded_full()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .bg(accent.hsla())
                                        .text_color(palette.on_primary.hsla())
                                        .text_size(px(COUNT_TEXT_PX))
                                        .font_weight(FontWeight::BOLD)
                                        .font_features(crate::fonts::tabular_nums())
                                        .child(SharedString::from(n.to_string())),
                                )
                            });
                        div()
                            .id(("taskbar-slot", i))
                            .group(BUTTON)
                            .relative()
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .map(|el| if vertical { el.w(px(depth)).mx(px(-reach)) } else { el.h(px(depth)).my(px(-reach)) })
                            .child(face)
                            .child(crate::peek::track(&place))
                            .on_mouse_down(MouseButton::Right, move |e, window, cx| {
                                cx.stop_propagation();
                                let Some(about) = pictures.clone() else {
                                    crate::peek::end(ID, cx);
                                    return open_menu(&slot_menu, place.get(), vertical, e.modifiers.alt, window, cx);
                                };
                                let same = previews::shown(cx).as_ref() == Some(&about);
                                previews::show(about.clone(), cx);
                                crate::peek::toggle(ID, &place, same, window, cx);
                            })
                            .when_some(hover, |el, (about, place)| {
                                el.on_hover(move |hovered, window, cx| {
                                    if !*hovered {
                                        return crate::peek::left(cx);
                                    }
                                    let about = about.clone();
                                    crate::peek::entered(ID, &place, window, move |cx| {
                                        previews::show(about, cx);
                                        true
                                    }, cx);
                                })
                            })
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                crate::peek::end(ID, cx);
                                let w = windows_click.read(cx);
                                match click(&slot, w.list()) {
                                    Click::Launch => launch(&slot.key, cx),
                                    Click::Focus(id) => {
                                        if w.list().iter().any(|t| t.id == id && t.minimized) {
                                            w.send(ToplevelCommand::SetMinimized(id, false));
                                        }
                                        crate::windows::activate(id, cx);
                                    }
                                    Click::Minimize(id) => {
                                        w.send(ToplevelCommand::SetMinimized(id, true))
                                    }
                                }
                            })
                            .on_mouse_down(MouseButton::Middle, move |_, _, cx| {
                                cx.stop_propagation();
                                let mine = windows_in(&slot_middle, windows_middle.read(cx).list());
                                match super::dock::model::middle_click_closes(middle, &mine) {
                                    Some(id) => crate::windows::close(id, cx),
                                    None => launch(&slot_middle.key, cx),
                                }
                            })
                    });
                    let row = div().relative().flex_none().items_center().gap(px(s.spacing)).map(|el| if vertical { el.flex().flex_col().w(px(room)) } else { el.row().h(px(room)) });
                    if !tray {
                        return row.children(buttons).into_any_element();
                    }
                    // The tray lies under the buttons, in the middle of the bar.
                    let row = if vertical { row.py(px(TRAY_PAD_PX)) } else { row.px(px(TRAY_PAD_PX)) };
                    let off = px((room - tray_h) / 2.0);
                    let under = div().absolute().map(|el| if vertical { el.top_0().bottom_0().left(off).w(px(tray_h)) } else { el.left_0().right_0().top(off).h(px(tray_h)) });
                    // On a bar of glass it is a raised part of it.
                    if let Some(veil) = crate::glass::on_bar(palette, window, cx) {
                        return row.child(under.rounded(px(tray_r)).bg(veil.hsla())).children(buttons).into_any_element();
                    }
                    // A tray of the dock's glass (classic or liquid) under the buttons.
                    let d = &cfg.dock;
                    let material = crate::components::materials::Material {
                        kind: if s.material == TaskbarMaterial::Liquid {
                            mandara_config::dock::DockMaterial::Liquid
                        } else {
                            mandara_config::dock::DockMaterial::Classic
                        },
                        opacity: d.opacity.clamp(0.0, 1.0),
                        tint: d.tint,
                        gloss: d.gloss,
                        refraction: d.refraction,
                        border: None,
                        rim: true,
                        // The bar casts its own shadow.
                        shadow: false,
                        grain: s.grain(),
                    };
                    let plate = crate::components::materials::dress(
                        under,
                        &material,
                        None,
                        tray_h,
                        tray_r,
                        palette,
                        window.scale_factor(),
                        Some(window.window_handle()),
                        cx,
                    );
                    row.child(plate).children(buttons).into_any_element()
                },
                window,
                cx,
            );
            previews::follow(&bar, cx);
            super::follow(&bar, &installed, cx);
            PluginInstance {
                bar: Some(bar),
                panel: Some(panel),
                // The buttons take the clicks; between them the item opens
                // the focused app's windows, with previews on.
                on_click: Some(std::rc::Rc::new(|_, cx| previews::toggle(cx))),
                ..PluginInstance::empty()
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn win(id: u64, app: &str, activated: bool) -> Toplevel {
        Toplevel {
            id,
            app_id: app.into(),
            title: format!("{app} {id}"),
            activated,
            ..Default::default()
        }
    }

    #[test]
    fn pinned_apps_first_then_running_ones_once_each() {
        let pinned = vec![
            "@launcher".to_string(),
            "firefox".to_string(),
            "org.gnome.Nautilus".to_string(),
        ];
        let windows = [
            win(1, "foot", true),
            win(2, "firefox", false),
            win(3, "foot", false),
            win(4, mandara_core::SHELL_APP_ID, false),
        ];
        let s = slots(&pinned, &windows, None, &[], &[]);
        let keys: Vec<&str> = s.iter().map(|s| s.key.as_str()).collect();
        assert_eq!(
            keys,
            ["firefox", "org.gnome.Nautilus", "foot"],
            "the launcher pin and the shell are not apps"
        );
        assert!(s[0].running && !s[0].focused && s[0].windows == [2]);
        assert!(!s[1].running);
        assert!(s[2].focused && s[2].windows == [1, 3]);
    }

    /// An app's windows are kept by age, a middle click closes the one in front.
    #[test]
    fn a_middle_click_closes_the_window_used_last() {
        let windows = [win(9, "zed", true), win(2, "foot", false), win(1, "foot", false)];
        let s = slots(&[], &windows, None, &[], &[]);
        let foot = s.iter().find(|s| s.key == "foot").unwrap();
        assert_eq!(foot.windows, [1, 2]);
        let closes = |action| super::super::dock::model::middle_click_closes(action, &windows_in(foot, &windows));
        use mandara_config::dock::DockMiddleClick as M;
        assert_eq!((closes(M::CloseWindow), closes(M::NewWindow)), (Some(2), None));
    }

    #[test]
    fn a_column_of_buttons_fits_its_side_bar() {
        assert_eq!(fit_across(40.0, 18.0, 5.0, 0.0), (18.0, 5.0));
        assert_eq!(fit_across(26.0, 18.0, 5.0, 0.0), (18.0, 4.0));
        assert_eq!(fit_across(26.0, 18.0, 5.0, 2.0), (18.0, 2.0));
        assert_eq!(fit_across(14.0, 18.0, 5.0, 0.0), (14.0, 0.0));
        assert_eq!(fit_across(0.0, 18.0, 5.0, 2.0), (18.0, 5.0));
    }

    #[test]
    fn a_bar_can_keep_to_the_windows_of_its_own_display() {
        let on = |mut w: Toplevel, output: &str| {
            w.outputs = vec![output.into()];
            w
        };
        let windows = [on(win(1, "foot", false), "DP-1"), on(win(2, "foot", true), "DP-2"), on(win(3, "zed", false), "DP-2"), win(4, "gimp", false)];
        let pinned = ["zed".to_string()];
        let s = slots(&pinned, &windows, Some("DP-1"), &[], &[]);
        assert_eq!(s.iter().map(|s| s.key.as_str()).collect::<Vec<_>>(), ["zed", "foot", "gimp"], "pins stay, and a window that tells no display is everywhere");
        assert!(!s[0].running && s[0].part, "zed runs, on the other display");
        assert!(s[1].windows == [1] && !s[1].focused && s[1].part);
        assert!(!s[2].part);
        let all = slots(&pinned, &windows, None, &[], &[]);
        assert!(all[1].windows == [1, 2] && all.iter().all(|s| !s.part));
        let own = |isolate_displays| TaskbarSettings { isolate_displays, ..Default::default() };
        assert_eq!((only_on(&own(true), "DP-1"), only_on(&own(true), ""), only_on(&own(false), "DP-1")), (Some("DP-1"), None, None));
    }

    #[test]
    fn clicks_start_focus_cycle_and_minimize() {
        let windows = [
            win(1, "foot", true),
            win(2, "foot", false),
            win(3, "zed", false),
        ];
        let s = slots(&[], &windows, None, &[], &[]);
        assert_eq!(
            click(&s[0], &windows),
            Click::Focus(2),
            "the focused app: its next window"
        );
        assert_eq!(click(&s[1], &windows), Click::Focus(3));
        let one = [win(5, "zed", true)];
        let s = slots(&[], &one, None, &[], &[]);
        assert_eq!(click(&s[0], &one), Click::Minimize(5));
        let pinned = slots(&["zed".to_string()], &[], None, &[], &[]);
        assert_eq!(click(&pinned[0], &[]), Click::Launch);
    }

    /// Without a window list the compositor's clients mark what runs.
    #[test]
    fn without_a_window_list_the_compositor_clients_show_what_runs() {
        let s = slots(
            &["firefox".to_string()],
            &[],
            None,
            &[("firefox".into(), true), ("foot".into(), false)],
            &[],
        );
        assert!(s[0].running && s[0].focused);
        assert_eq!(s[1].key, "foot");
        assert_eq!(
            click(&s[1], &[]),
            Click::Launch,
            "a click starts (and so raises) the app"
        );
    }

    /// One button per window: stable (oldest first), each with its own
    /// title, focus and click; pinned apps without windows stay one button.
    #[test]
    fn ungrouped_windows_get_buttons_of_their_own() {
        let windows = [
            win(9, "foot", false),
            win(3, "foot", true),
            win(5, "zed", false),
        ];
        let grouped = slots(&["firefox".to_string()], &windows, None, &[], &[]);
        let s = ungroup(grouped, &windows);
        let keys: Vec<(&str, &[u64])> = s
            .iter()
            .map(|s| (s.key.as_str(), s.windows.as_slice()))
            .collect();
        assert_eq!(
            keys,
            [
                ("firefox", &[][..]),
                ("foot", &[3][..]),
                ("foot", &[9][..]),
                ("zed", &[5][..])
            ]
        );
        assert!(
            s[1].focused && !s[2].focused,
            "only the focused window's button"
        );
        assert_eq!(s[2].title.as_deref(), Some("foot 9"));
        assert_eq!(click(&s[1], &windows), Click::Minimize(3));
        assert_eq!(click(&s[2], &windows), Click::Focus(9));
    }

    /// An app whose windows fill the bar leaves no room for later buttons:
    /// the limit holds for singletons too.
    #[test]
    fn ungrouping_never_exceeds_the_button_limit() {
        let many: Vec<Toplevel> = (0..MAX_SLOTS as u64)
            .map(|i| win(i, "foot", false))
            .collect();
        let mut slots = vec![Slot {
            key: "foot".into(),
            icon: "foot".into(),
            pinned: false,
            windows: many.iter().map(|w| w.id).collect(),
            running: true,
            focused: false,
            alone: false,
            title: None,
            part: false,
        }];
        for i in 0..MAX_SLOTS as u64 - 1 {
            slots.push(Slot {
                key: format!("app{i}"),
                icon: format!("app{i}"),
                pinned: false,
                windows: vec![1000 + i],
                running: true,
                focused: false,
                alone: false,
                title: None,
                part: false,
            });
        }
        assert_eq!(ungroup(slots, &many).len(), MAX_SLOTS);
    }

    #[test]
    fn titles_show_only_on_labelled_buttons_of_single_windows() {
        let with = |labels, group_windows| TaskbarSettings { labels, group_windows, ..TaskbarSettings::default() };
        assert!(shows_titles(&with(TaskbarLabels::Running, false)));
        assert!(shows_titles(&with(TaskbarLabels::Focused, false)));
        assert!(!shows_titles(&with(TaskbarLabels::Running, true)), "an app's button shows its name");
        assert!(!shows_titles(&with(TaskbarLabels::None, false)));
    }

    #[test]
    fn labels_follow_the_setting() {
        let windows = [win(1, "foot", true), win(2, "zed", false)];
        let s = slots(&["firefox".to_string()], &windows, None, &[], &[]);
        let shown = |l: TaskbarLabels| s.iter().filter(|x| labelled(x, l)).count();
        assert_eq!(
            (
                shown(TaskbarLabels::None),
                shown(TaskbarLabels::Focused),
                shown(TaskbarLabels::Running)
            ),
            (0, 1, 2)
        );
    }
}
