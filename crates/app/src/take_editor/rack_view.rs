use ar_graph::{BlockKind, BlockRole};
use ar_library::edits::{MAX_EFFECTS, VstPlugin};
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::{Disableable, IconName, Selectable, Sizable, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;

use super::plugins::Phase;
use super::view::{RACK_HEIGHT, stamp};
use super::*;
use crate::components::{Hint, OptionRow, Title};
use crate::{theme, vst};
use gpui_kit::component::tooltip::Tooltip;

const VST3_AVAILABLE: bool = cfg!(any(target_os = "macos", target_os = "windows"));

fn name(kind: &EffectKind) -> String {
    match kind {
        EffectKind::Block(b) => b.title().into(),
        EffectKind::Gain(_) => "Normalize".into(),
        EffectKind::Vst3(p) => vst::name(&p.path),
    }
}

impl TakeEditor {
    fn add_menu(&self, disabled: bool, cx: &Context<Self>) -> impl IntoElement + use<> {
        let weak = cx.weak_entity();
        let paths = self.rack.plugins.clone();
        Button::new("add-effect")
            .small()
            .label("Add effect")
            .disabled(disabled)
            .dropdown_menu_with_anchor(Anchor::TopLeft, move |menu, _, _| {
                let item = |kind: EffectKind| {
                    let weak = weak.clone();
                    PopupMenuItem::new(name(&kind)).on_click(move |_, _, cx| {
                        let _ = weak.update(cx, |this, cx| this.add_effect(kind.clone(), cx));
                    })
                };
                let mut menu = menu.scrollable(true).label("Built-in");
                for block in BlockKind::library() {
                    if block.role() == BlockRole::Processor && !matches!(block, BlockKind::Meter) {
                        menu = menu.item(item(EffectKind::Block(block)));
                    }
                }
                if !VST3_AVAILABLE {
                    return menu;
                }
                menu = menu
                    .separator()
                    .label(if paths.is_empty() { "No VST3 plug-ins found" } else { "VST3" });
                for path in &paths {
                    menu = menu.item(item(EffectKind::Vst3(VstPlugin {
                        path: path.clone(),
                        state: String::new(),
                    })));
                }
                let weak = weak.clone();
                menu.separator()
                    .item(PopupMenuItem::new("Rescan plug-ins").on_click(move |_, _, cx| {
                        let _ = weak.update(cx, |_, cx| Self::scan_plugins(cx));
                    }))
            })
    }

    // Use the entire rack width for the native editor. Keep the waveform,
    // loop and transport visible even for fixed-size plug-ins.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    pub(super) fn native_panel(&self, fx: &Effect, available: Pixels, cx: &Context<Self>) -> Div {
        let live = &self.rack.live;
        let floating = live.native.floating();
        let open = live.phase == Some(Phase::Open);
        let height = px(live.native.height() + 64.)
            .min(available)
            .max(px(RACK_HEIGHT));
        let c = theme::console(cx);
        let range = fx
            .range
            .as_ref()
            .map_or_else(|| "Full edit".to_owned(), |range| format!("{} – {}", stamp(range.start), stamp(range.end)));
        let bar = h_flex()
            .flex_none()
            .h(px(48.))
            .gap_2()
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .child(Title::new(name(&fx.kind))),
            )
            .child(Hint::new(range).text_sm())
            .child(
                Button::new("compare-plugin")
                    .small()
                    .ghost()
                    .w(px(90.))
                    .icon(Lucide::Power)
                    .selected(live.compare)
                    .label(if live.compare { "Enable" } else { "Bypass" })
                    .tooltip("Temporarily bypass this plug-in")
                    .disabled(!open)
                    .on_click(cx.listener(|this, _, _, cx| this.compare_plugin(cx))),
            )
            .child(
                Button::new("float-plugin")
                    .small()
                    .w(px(110.))
                    .icon(if floating { Lucide::Minimize2 } else { Lucide::Maximize2 })
                    .label(if floating { "Dock" } else { "Pop out" })
                    .tooltip(if floating { "Return to the editor" } else { "Move the plug-in into a separate window" })
                    .disabled(!open)
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_floating(cx))),
            )
            .child(
                Button::new("close-plugin")
                    .small()
                    .primary()
                    .w(px(112.))
                    .label(if matches!(live.phase, Some(Phase::Closing | Phase::ClosingEditor)) {
                        "Saving…"
                    } else {
                        "Close & save"
                    })
                    .disabled(!open)
                    .on_click(cx.listener(|this, _, _, cx| this.configure(cx))),
            );
        let panel = v_flex()
            .w_full()
            .flex_none()
            .px_4()
            .bg(c.module)
            .border_t_1()
            .border_color(c.module_line)
            .child(bar);
        if floating {
            return panel;
        }
        panel.h(height).pb_3().child(
            div()
                .min_h_0()
                .flex_1()
                .w_full()
                .bg(c.canvas)
                .rounded(px(6.))
                .child(Self::native_slot(cx)),
        )
    }

    pub(super) fn effects_panel(&self, h: &History, cx: &Context<Self>) -> Div {
        let effects = &h.now.timeline.effects;
        let c = theme::console(cx);
        let phase = self.rack.live.phase;
        let comparing = self.rack.live.compare;
        let disabled = self.busy.is_some() || self.rack.dirty() || self.rack.live.editing();
        let list = v_flex()
            .flex_none()
            .h_full()
            .w(px(248.))
            .border_r_1()
            .border_color(c.module_line)
            .child(
                h_flex()
                    .flex_none()
                    .h(px(48.))
                    .px_3()
                    .gap_1()
                    .child(self.add_menu(disabled || effects.len() >= MAX_EFFECTS, cx))
                    .when(self.rack.dirty(), |d| {
                        d.child(div().flex_1())
                            .child(
                                Button::new("discard")
                                    .small()
                                    .ghost()
                                    .label("Discard")
                                    .disabled(self.busy.is_some())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        stop(this.preview, cx);
                                        this.rack.controls = None;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("apply-fx")
                                    .small()
                                    .primary()
                                    .disabled(self.busy.is_some())
                                    .label("Apply")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.apply_draft(cx);
                                    })),
                            )
                    }),
            )
            .child(
                v_flex()
                    .id("effect-list")
                    .track_scroll(&self.rack.scroll)
                    .overflow_y_scroll()
                    .min_h_0()
                    .flex_1()
                    .px_2()
                    .children(effects.iter().enumerate().map(|(index, fx)| {
                        let detail = if fx.enabled { fx.range.as_ref().map(|_| "Range") } else { Some("Off") };
                        let weak = cx.weak_entity();
                        OptionRow::new(("fx", index), name(&fx.kind))
                            .detail(detail)
                            .h(px(36.))
                            .flex_none()
                            .selected(index == self.rack.index)
                            .when_else(disabled, Styled::cursor_default, |row| {
                                row.on_click(move |_, cx| {
                                    let _ = weak.update(cx, |this, cx| {
                                        this.rack.index = index;
                                        this.rack.controls = None;
                                        cx.notify();
                                    });
                                })
                            })
                    })),
            );
        let panel = h_flex()
            .w_full()
            .h(px(RACK_HEIGHT))
            .flex_none()
            .items_stretch()
            .border_t_1()
            .border_color(c.module_line)
            .child(list);
        let Some(fx) = effects.get(self.rack.index) else {
            return panel.child(
                v_flex().flex_1().items_center().justify_center().child(
                    Hint::new(if h.now.selection.is_some() {
                        "New effects apply to the selection."
                    } else {
                        "Select a passage or add an effect to the full edit."
                    })
                    .text_sm(),
                ),
            );
        };
        // A saved edit can contain a plug-in from another platform. Keep
        // bypass and removal available so the rest of the edit is usable.
        let unsupported = !VST3_AVAILABLE && matches!(fx.kind, EffectKind::Vst3(_));
        let scope = fx
            .range
            .as_ref()
            .filter(|r| Some(*r) != h.now.selection.as_ref())
            .map(|r| format!("{} – {}", stamp(r.start), stamp(r.end)));
        let title = h_flex()
            .h(px(48.))
            .flex_none()
            .gap_1()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(Title::new(name(&fx.kind))),
            )
            .when_some(scope, |d, s| d.child(Hint::new(s).text_sm()))
            .child(
                Button::new("fx-range")
                    .small()
                    .label("Use selection")
                    .when(unsupported, Styled::hidden)
                    .disabled(disabled || h.now.selection.is_none() || h.now.selection == fx.range)
                    .on_click(cx.listener(|this, _, _, cx| {
                        let range = this.history.as_ref().and_then(|h| h.now.selection.clone());
                        this.modify(|fx, i| fx[i].range = range, cx);
                    })),
            )
            .child(
                Button::new("fx-full")
                    .small()
                    .label("Full edit")
                    .when(unsupported, Styled::hidden)
                    .disabled(disabled || fx.range.is_none())
                    .on_click(cx.listener(|this, _, _, cx| this.modify(|fx, i| fx[i].range = None, cx))),
            )
            .child(
                Button::new("bypass")
                    .small()
                    .ghost()
                    .w(px(84.))
                    .icon(Lucide::Power)
                    .label(if fx.enabled && !comparing { "Bypass" } else { "Enable" })
                    .when(unsupported && !fx.enabled, Styled::hidden)
                    .selected(comparing)
                    .when(phase.is_some(), |b| b.tooltip("Temporarily bypass this plug-in while adjusting it"))
                    .disabled(disabled && phase != Some(Phase::Open))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.rack.live.editing() {
                            this.compare_plugin(cx);
                        } else {
                            this.modify(|fx, i| fx[i].enabled = !fx[i].enabled, cx);
                        }
                    })),
            )
            .child(
                Button::new("fx-up")
                    .small()
                    .ghost()
                    .icon(IconName::ChevronUp)
                    .tooltip("Move earlier")
                    .disabled(disabled || self.rack.index == 0)
                    .on_click(cx.listener(|this, _, _, cx| this.move_effect(true, cx))),
            )
            .child(
                Button::new("fx-down")
                    .small()
                    .ghost()
                    .icon(IconName::ChevronDown)
                    .tooltip("Move later")
                    .disabled(disabled || self.rack.index + 1 >= effects.len())
                    .on_click(cx.listener(|this, _, _, cx| this.move_effect(false, cx))),
            )
            .child(
                Button::new("fx-delete")
                    .small()
                    .ghost()
                    .icon(IconName::Delete)
                    .tooltip("Remove effect")
                    .disabled(disabled)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.modify(
                            |fx, i| {
                                fx.remove(i);
                            },
                            cx,
                        );
                    })),
            );
        let body = v_flex().flex_1().min_h_0().pb_3().justify_center();
        let body = match &fx.kind {
            EffectKind::Block(_) => body.children(self.rack.controls.as_ref().map(|c| c.view.clone())),
            EffectKind::Gain(g) => body
                .items_center()
                .child(Title::new(format!("Gain  {:+.2} dB", 20. * g.log10()))),
            EffectKind::Vst3(plugin) => {
                let body = body.items_center().gap_2();
                if unsupported {
                    body.child(Hint::new("VST3 effects require Windows or macOS.").text_sm())
                } else if self.rack.live.unsaved.is_some() {
                    body.child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("discard-plugin")
                                    .label("Discard changes")
                                    .on_click(cx.listener(|this, _, _, cx| this.discard_plugin(cx))),
                            )
                            .child(
                                Button::new("save-plugin")
                                    .primary()
                                    .label("Retry save")
                                    .on_click(cx.listener(|this, _, _, cx| this.save_plugin(cx))),
                            ),
                    )
                    .child(Hint::new("The plug-in settings could not be saved.").text_sm())
                } else if !fx.enabled {
                    body.child(Hint::new("Enable the plug-in to adjust it.").text_sm())
                } else if self.rack.pending(&h.now.timeline).next().is_some()
                    && self.rack.pending(&h.now.timeline).all(|p| p == &plugin.path)
                {
                    body.child(
                        Button::new("load-open")
                            .w(px(144.))
                            .label("Load & open…")
                            .disabled(disabled)
                            .on_click(cx.listener(|this, _, _, cx| this.load_selected(cx))),
                    )
                    .child(Hint::new("Only load plug-ins you trust.").text_sm())
                } else if self.rack.live.supports_editor(self.rack.index) == Some(false) {
                    body.child(Hint::new("This plug-in has no editor.").text_sm())
                } else {
                    let label = match phase {
                        None => "Open plug-in…",
                        Some(Phase::Opening) => "Opening…",
                        Some(Phase::Open) => "Close & save",
                        Some(Phase::Closing | Phase::ClosingEditor) => "Saving…",
                    };
                    body.child(
                        Button::new("configure")
                            .w(px(144.))
                            .label(label)
                            .disabled(
                                self.busy.is_some()
                                    || (phase.is_none() && !self.rack.ready(&h.now.timeline))
                                    || matches!(phase, Some(Phase::Opening | Phase::Closing | Phase::ClosingEditor)),
                            )
                            .on_click(cx.listener(|this, _, _, cx| this.configure(cx))),
                    )
                    .child(
                        Hint::new(if comparing {
                            "Bypassed for comparison. Closing the window restores the effect."
                        } else if phase.is_some() {
                            "Press Space to play or pause. Close the plug-in to save."
                        } else {
                            "Adjust the plug-in during playback. Loop repeats the selection."
                        })
                        .text_sm(),
                    )
                }
            }
        };
        panel.child(
            v_flex()
                .flex_1()
                .min_w_0()
                .px_3()
                .bg(c.module)
                .child(title)
                .child(body),
        )
    }

    pub(super) fn status(&self, h: &History, cx: &Context<Self>) -> Div {
        let row = h_flex().gap_2().flex_1().min_w_0();
        let pending = self.rack.pending(&h.now.timeline).next();
        let retry = self.busy.is_none()
            && !self.rack.live.editing()
            && !self.rack.ready(&h.now.timeline)
            && (VST3_AVAILABLE || pending.is_none());
        let retry_hint = if VST3_AVAILABLE {
            "Effects unavailable. Retry or bypass the affected plug-in."
        } else {
            "Effects unavailable. Retry processing."
        };
        let status = self
            .busy
            .map(str::to_owned)
            .or_else(|| self.error.clone())
            .or_else(|| self.message.clone())
            .or_else(|| {
                pending.map(|path| {
                    if VST3_AVAILABLE {
                        format!("Load or bypass {} to continue.", vst::name(path))
                    } else {
                        format!("Bypass or remove {} in Effects to continue.", vst::name(path))
                    }
                })
            })
            .or_else(|| retry.then(|| retry_hint.into()));
        let Some(status) = status else {
            let original = h.now.timeline.source_frames();
            return row.when(original != h.now.timeline.frames(), |d| {
                d.child(Hint::new(format!("Original  {}", stamp(original))).text_sm())
            });
        };
        let tip = status.clone();
        row.child(
            div()
                .id("editor-status")
                .flex_1()
                .min_w_0()
                .line_height(px(20.))
                .line_clamp(2)
                .text_ellipsis()
                .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx))
                .when(self.error.is_some() && self.busy.is_none(), |d| d.text_color(crate::ui::error_color()))
                .child(status),
        )
        .when(self.rack.job.is_some(), |d| {
            d.child(
                Button::new("cancel-fx")
                    .small()
                    .label("Cancel")
                    .on_click(cx.listener(|this, _, _, _| this.rack.stop_work())),
            )
        })
        .when(retry, |d| {
            d.child(
                Button::new("retry-fx")
                    .small()
                    .label(if pending.is_some() { "Load plug-in" } else { "Retry effects" })
                    .when_some(pending, |button, path| button.tooltip(format!("Load {}", vst::name(path))))
                    .on_click(cx.listener(|this, _, _, cx| this.process_again(cx))),
            )
        })
    }
}
