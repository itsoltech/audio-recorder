//! Info tab: state and parameters of the selected block.

use std::rc::Rc;

use ar_engine::BlockState;
use ar_graph::{
    BlockId, BlockKind, BlockRole, ChannelSel, DeviceRef, InputDeviceParams, OutputDeviceParams, RecordChannels,
    RecordFormat, SessionId,
};
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::empty::{Empty, EmptyDescription};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme, Disableable, Icon, Sizable, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::app_picker::{AppPicker, SelectedApp};
use crate::components::{
    ChoiceButtons, Hint, InfoTip, LabeledValue, LevelBar, OptionRow, SectionTitle, Title, dialogs,
};
use crate::graphs::{self, ResponseGraph};
use crate::help;
use crate::live::{SessionLive, meter_pos};
use crate::state::AppState;
use crate::theme;
use crate::ui;

type Apply = Rc<dyn Fn(&mut BlockKind, f32)>;

/// Recording formats offered by the Recorder block.
const FORMATS: [(&str, RecordFormat); 5] = [
    ("WAV 16-bit", RecordFormat::Wav { bits: 16 }),
    ("WAV 24-bit", RecordFormat::Wav { bits: 24 }),
    ("FLAC 16-bit", RecordFormat::Flac { bits: 16 }),
    ("FLAC 24-bit", RecordFormat::Flac { bits: 24 }),
    ("Opus", RecordFormat::Opus { bitrate_kbps: 96 }),
];

/// Heading of a group of settings.
fn section(title: &str) -> SectionTitle {
    SectionTitle::new(title.to_string()).pt_3().pb_1()
}

struct ParamSlider {
    label: SharedString,
    help: &'static str,
    state: Entity<SliderState>,
    format: fn(f32) -> String,
    value: f32,
}

pub struct Inspector {
    session: SessionId,
    block: Option<BlockId>,
    live: Entity<SessionLive>,
    sliders: Vec<ParamSlider>,
    template: Option<Entity<InputState>>,
    /// Filter of the application picker.
    app_query: Option<Entity<InputState>>,
    /// The module's own name.
    label: Option<Entity<InputState>>,
    /// Response graphs shown large, in a wider inspector.
    expanded: bool,
    subs: Vec<Subscription>,
    _base: Vec<Subscription>,
}

pub enum InspectorEvent {
    /// `wants_wide` changed.
    WidthChanged,
}

impl EventEmitter<InspectorEvent> for Inspector {}

fn db(v: f32) -> String {
    format!("{v:+.1} dB")
}
fn ms(v: f32) -> String {
    format!("{v:.0} ms")
}
fn hz(v: f32) -> String {
    if v >= 1000.0 { format!("{:.2} kHz", v / 1000.0) } else { format!("{v:.0} Hz") }
}
fn ratio(v: f32) -> String {
    format!("{v:.1}:1")
}
fn plain(v: f32) -> String {
    format!("{v:.2}")
}
fn percent(v: f32) -> String {
    format!("{:.0}%", v * 100.0)
}
fn kbps(v: f32) -> String {
    format!("{v:.0} kbps")
}

impl Inspector {
    pub fn new(session: SessionId, live: Entity<SessionLive>, cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        let base = vec![
            cx.observe(&state, |_, _, cx| cx.notify()),
            cx.observe(&live, |_, _, cx| cx.notify()),
        ];
        Self {
            session,
            block: None,
            live,
            sliders: Vec::new(),
            template: None,
            app_query: None,
            label: None,
            expanded: false,
            subs: Vec::new(),
            _base: base,
        }
    }

    /// True while a module with a graph is shown and the graph is expanded.
    pub fn wants_wide(&self, cx: &App) -> bool {
        self.expanded && self.kind(cx).is_some_and(|k| graphs::has_graph(&k))
    }

    /// Transfer curve or frequency response, with Expand.
    fn render_graph(&self, kind: &BlockKind, block: BlockId, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let live = self.live.read(cx).block(block).cloned();
        let Some(graph) = ResponseGraph::new(kind, live.as_ref()) else {
            return Vec::new();
        };
        let expanded = self.expanded;
        let help = if matches!(kind, BlockKind::Eq5(_)) { help::GRAPH_EQ } else { help::GRAPH_DYNAMICS };
        let mut out = vec![
            h_flex()
                .pt_3()
                .pb_1()
                .child(SectionTitle::new("Response").help(help))
                .child(div().flex_1())
                .child(
                    Button::new("graph-expand")
                        .icon(Icon::new(if expanded { Lucide::Minimize2 } else { Lucide::Maximize2 }))
                        .xsmall()
                        .ghost()
                        .tooltip(if expanded { "Narrow the inspector" } else { "Widen the inspector" })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.expanded = !this.expanded;
                            cx.emit(InspectorEvent::WidthChanged);
                            cx.notify();
                        })),
                )
                .into_any_element(),
            graph
                .labels(true)
                .h(px(if expanded { 340. } else { 200. }))
                .into_any_element(),
        ];
        if let Some(text) = graphs::reduction_text(kind, live.as_ref()) {
            out.push(
                LabeledValue::new("Gain reduction", text)
                    .pt_1()
                    .into_any_element(),
            );
        }
        out
    }

    fn kind(&self, cx: &App) -> Option<BlockKind> {
        let id = self.block?;
        AppState::global(cx)
            .read(cx)
            .session(self.session)?
            .block(id)
            .map(|b| b.kind.clone())
    }

    fn apply(&self, f: impl FnOnce(&mut BlockKind), cx: &mut Context<Self>) {
        let (Some(id), Some(mut kind)) = (self.block, self.kind(cx)) else {
            return;
        };
        f(&mut kind);
        let session = self.session;
        AppState::global(cx).update(cx, |s, cx| s.set_block_kind(session, id, kind, cx));
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "a slider is described by its label, help, range, step, value and setter"
    )]
    fn add_slider(
        &mut self,
        label: &str,
        help: &'static str,
        min: f32,
        max: f32,
        step: f32,
        value: f32,
        format: fn(f32) -> String,
        apply: Apply,
        cx: &mut Context<Self>,
    ) {
        let state = cx.new(|_| {
            SliderState::new()
                .min(min)
                .max(max)
                .step(step)
                .default_value(value.clamp(min, max))
        });
        let index = self.sliders.len();
        self.subs
            .push(cx.subscribe(&state, move |this, _, ev: &SliderEvent, cx| {
                let SliderEvent::Change(v) = ev else { return };
                let v = v.start();
                if let Some(s) = this.sliders.get_mut(index) {
                    s.value = v;
                }
                let apply = apply.clone();
                this.apply(move |k| apply(k, v), cx);
            }));
        self.sliders.push(ParamSlider {
            label: label.to_string().into(),
            help,
            state,
            format,
            value,
        });
    }

    /// Rebuilds controls for a newly selected block.
    pub fn set_block(&mut self, block: Option<BlockId>, window: &mut Window, cx: &mut Context<Self>) {
        self.block = block;
        self.sliders.clear();
        self.subs.clear();
        self.template = None;
        self.app_query = None;
        self.label = None;
        let Some(kind) = self.kind(cx) else {
            cx.notify();
            return;
        };
        if let Some(b) = block.and_then(|id| {
            AppState::global(cx)
                .read(cx)
                .session(self.session)?
                .block(id)
                .cloned()
        }) {
            let input = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(ui::default_label(&b))
                    .default_value(b.name.clone().unwrap_or_default())
            });
            let (session, id) = (self.session, b.id);
            self.subs
                .push(cx.subscribe(&input, move |_, input, ev: &InputEvent, cx| {
                    if !matches!(ev, InputEvent::Change) {
                        return;
                    }
                    let value = input.read(cx).value().trim().to_string();
                    AppState::global(cx).update(cx, |s, cx| {
                        s.update_session(session, cx, |sess| {
                            if let Some(b) = sess.block_mut(id) {
                                b.name = (!value.is_empty()).then_some(value);
                            }
                        });
                    });
                }));
            self.label = Some(input);
        }
        match kind {
            BlockKind::Application(_) => {
                let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search applications"));
                self.subs
                    .push(cx.subscribe(&input, |_, _, ev: &InputEvent, cx| {
                        if matches!(ev, InputEvent::Change) {
                            cx.notify();
                        }
                    }));
                self.app_query = Some(input);
            }
            BlockKind::Volume(p) => {
                self.add_slider(
                    "Gain",
                    help::VOLUME_GAIN,
                    -60.0,
                    24.0,
                    0.5,
                    p.gain_db,
                    db,
                    Rc::new(|k, v| {
                        if let BlockKind::Volume(p) = k {
                            p.gain_db = v;
                        }
                    }),
                    cx,
                );
            }
            BlockKind::Limiter(p) => {
                self.add_slider(
                    "Threshold",
                    help::LIMITER_THRESHOLD,
                    -30.0,
                    0.0,
                    0.5,
                    p.threshold_db,
                    db,
                    Rc::new(|k, v| {
                        if let BlockKind::Limiter(p) = k {
                            p.threshold_db = v;
                        }
                    }),
                    cx,
                );
                self.add_slider(
                    "Release",
                    help::LIMITER_RELEASE,
                    1.0,
                    1000.0,
                    1.0,
                    p.release_ms,
                    ms,
                    Rc::new(|k, v| {
                        if let BlockKind::Limiter(p) = k {
                            p.release_ms = v;
                        }
                    }),
                    cx,
                );
                self.add_slider(
                    "Ceiling",
                    help::LIMITER_CEILING,
                    -12.0,
                    0.0,
                    0.1,
                    p.ceiling_db,
                    db,
                    Rc::new(|k, v| {
                        if let BlockKind::Limiter(p) = k {
                            p.ceiling_db = v;
                        }
                    }),
                    cx,
                );
            }
            BlockKind::Compressor(p) => {
                self.add_slider(
                    "Threshold",
                    help::COMP_THRESHOLD,
                    -60.0,
                    0.0,
                    0.5,
                    p.threshold_db,
                    db,
                    Rc::new(|k, v| {
                        if let BlockKind::Compressor(p) = k {
                            p.threshold_db = v;
                        }
                    }),
                    cx,
                );
                self.add_slider(
                    "Ratio",
                    help::COMP_RATIO,
                    1.0,
                    20.0,
                    0.1,
                    p.ratio,
                    ratio,
                    Rc::new(|k, v| {
                        if let BlockKind::Compressor(p) = k {
                            p.ratio = v;
                        }
                    }),
                    cx,
                );
                self.add_slider(
                    "Attack",
                    help::COMP_ATTACK,
                    0.1,
                    200.0,
                    0.1,
                    p.attack_ms,
                    ms,
                    Rc::new(|k, v| {
                        if let BlockKind::Compressor(p) = k {
                            p.attack_ms = v;
                        }
                    }),
                    cx,
                );
                self.add_slider(
                    "Release",
                    help::COMP_RELEASE,
                    5.0,
                    2000.0,
                    1.0,
                    p.release_ms,
                    ms,
                    Rc::new(|k, v| {
                        if let BlockKind::Compressor(p) = k {
                            p.release_ms = v;
                        }
                    }),
                    cx,
                );
                self.add_slider(
                    "Makeup gain",
                    help::COMP_MAKEUP,
                    0.0,
                    24.0,
                    0.5,
                    p.makeup_db,
                    db,
                    Rc::new(|k, v| {
                        if let BlockKind::Compressor(p) = k {
                            p.makeup_db = v;
                        }
                    }),
                    cx,
                );
            }
            BlockKind::Eq5(p) => {
                let names = ["Low shelf", "Low mid", "Mid", "High mid", "High shelf"];
                for (i, band) in p.bands.iter().enumerate() {
                    let n = names[i];
                    self.add_slider(
                        &format!("{n} · frequency"),
                        help::eq_frequency(band.kind),
                        20.0,
                        20_000.0,
                        1.0,
                        band.freq_hz,
                        hz,
                        Rc::new(move |k, v| {
                            if let BlockKind::Eq5(p) = k {
                                p.bands[i].freq_hz = v;
                            }
                        }),
                        cx,
                    );
                    self.add_slider(
                        &format!("{n} · gain"),
                        help::EQ_GAIN,
                        -24.0,
                        24.0,
                        0.5,
                        band.gain_db,
                        db,
                        Rc::new(move |k, v| {
                            if let BlockKind::Eq5(p) = k {
                                p.bands[i].gain_db = v;
                            }
                        }),
                        cx,
                    );
                    self.add_slider(
                        &format!("{n} · Q"),
                        help::eq_q(band.kind),
                        0.1,
                        10.0,
                        0.05,
                        band.q,
                        plain,
                        Rc::new(move |k, v| {
                            if let BlockKind::Eq5(p) = k {
                                p.bands[i].q = v;
                            }
                        }),
                        cx,
                    );
                }
            }
            BlockKind::SpeechDenoise(p) => {
                self.add_slider(
                    "Strength",
                    help::DENOISE_STRENGTH,
                    0.0,
                    1.0,
                    0.01,
                    p.strength,
                    percent,
                    Rc::new(|k, v| {
                        if let BlockKind::SpeechDenoise(p) = k {
                            p.strength = v;
                        }
                    }),
                    cx,
                );
            }
            BlockKind::Recorder(p) => {
                if let RecordFormat::Opus { bitrate_kbps } = p.format {
                    self.add_slider(
                        "Bitrate",
                        help::RECORDER_BITRATE,
                        16.0,
                        256.0,
                        8.0,
                        f32::from(bitrate_kbps),
                        kbps,
                        Rc::new(|k, v| {
                            if let BlockKind::Recorder(p) = k
                                && let RecordFormat::Opus { bitrate_kbps } = &mut p.format
                            {
                                *bitrate_kbps = v as u16;
                            }
                        }),
                        cx,
                    );
                }
                let input = cx.new(|cx| InputState::new(window, cx).default_value(p.name_template.clone()));
                self.subs
                    .push(cx.subscribe(&input, |this, input, ev: &InputEvent, cx| {
                        if matches!(ev, InputEvent::Change) {
                            let value = input.read(cx).value().to_string();
                            this.apply(
                                move |k| {
                                    if let BlockKind::Recorder(p) = k {
                                        p.name_template = value;
                                    }
                                },
                                cx,
                            );
                        }
                    }));
                self.template = Some(input);
            }
            _ => {}
        }
        cx.notify();
    }

    fn render_sliders(&self) -> Vec<AnyElement> {
        self.sliders
            .iter()
            .map(|s| {
                v_flex()
                    .gap_1()
                    .py_1()
                    .child(LabeledValue::new(s.label.clone(), (s.format)(s.value)).help(s.help))
                    .child(Slider::new(&s.state))
                    .into_any_element()
            })
            .collect()
    }

    fn render_body(&self, kind: &BlockKind, running: bool, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out: Vec<AnyElement> = Vec::new();
        let state = AppState::global(cx);
        let session = self.session;
        let Some(block) = self.block else {
            return out;
        };
        match kind {
            BlockKind::Application(p) => {
                out.push(section("Application").into_any_element());
                out.push(SelectedApp::new(p.app.clone()).into_any_element());
                let mut query = String::new();
                if let Some(input) = &self.app_query {
                    query = input.read(cx).value().to_string();
                    out.push(div().pt_2().child(Input::new(input).small()).into_any_element());
                }
                out.push(
                    AppPicker::new(session, block, p.app.clone())
                        .query(&query)
                        .mt_1()
                        .into_any_element(),
                );
                if running {
                    out.push(
                        Hint::new("A new application takes effect after restarting the session.")
                            .pt_2()
                            .into_any_element(),
                    );
                }
            }
            BlockKind::SystemAudio => {
                out.push(
                    div()
                        .pt_2()
                        .text_sm()
                        .child("Captures everything the system plays, except this app's own output.")
                        .into_any_element(),
                );
            }
            BlockKind::InputDevice(p) => {
                out.push(section("Device").into_any_element());
                let inputs = state.read(cx).inputs.clone();
                out.extend(self.device_rows(&p.device, &inputs, true, block, p.channels, cx));
                let channels = match &p.device {
                    DeviceRef::Default => inputs
                        .iter()
                        .filter(|d| d.is_default)
                        .map(|d| d.channels)
                        .next(),
                    DeviceRef::Named { id, .. } => inputs.iter().filter(|d| &d.id == id).map(|d| d.channels).next(),
                }
                .unwrap_or(2);
                if channels > 1 {
                    out.push(
                        section("Channels")
                            .help(help::INPUT_CHANNELS)
                            .into_any_element(),
                    );
                    let mut opts: Vec<(String, ChannelSel)> = (0..channels / 2)
                        .map(|i| (format!("{}+{}", i * 2 + 1, i * 2 + 2), ChannelSel::Stereo { first: i * 2 }))
                        .collect();
                    opts.extend((0..channels).map(|c| (format!("{} mono", c + 1), ChannelSel::Mono { channel: c })));
                    let current = p.channels;
                    let device = p.device.clone();
                    let values: Vec<ChannelSel> = opts.iter().map(|(_, sel)| *sel).collect();
                    out.push(
                        opts.into_iter()
                            .fold(ChoiceButtons::new("ch"), |c, (label, sel)| c.option(label, sel == current))
                            .on_select(move |i, _, cx| {
                                let params = InputDeviceParams {
                                    device: device.clone(),
                                    channels: values[*i],
                                };
                                state.update(cx, |s, cx| {
                                    s.set_block_kind(session, block, BlockKind::InputDevice(params), cx);
                                });
                            })
                            .into_any_element(),
                    );
                }
            }
            BlockKind::OutputDevice(p) => {
                out.push(section("Device").into_any_element());
                let outputs = state.read(cx).outputs.clone();
                out.extend(self.device_rows(&p.device, &outputs, false, block, ChannelSel::default(), cx));
            }
            BlockKind::Volume(p) => {
                out.push(section("Volume").into_any_element());
                out.extend(self.render_sliders());
                let muted = p.muted;
                out.push(
                    Switch::new("mute")
                        .label("Mute")
                        .checked(muted)
                        .on_change(cx.listener(|this, checked: &bool, _, cx| {
                            let checked = *checked;
                            this.apply(
                                move |k| {
                                    if let BlockKind::Volume(p) = k {
                                        p.muted = checked;
                                    }
                                },
                                cx,
                            );
                        }))
                        .into_any_element(),
                );
            }
            BlockKind::Meter => {
                out.push(section("Levels").help(help::METER_LEVELS).into_any_element());
                let live = self.live.read(cx).block(block).cloned().unwrap_or_default();
                let fill = if live.clipping() { ui::error_color() } else { ui::ok_color() };
                for (c, name) in ["Left", "Right"].iter().enumerate() {
                    let peak_db = 20.0 * live.peak[c].max(1e-6).log10();
                    let rms_db = 20.0 * live.rms[c].max(1e-6).log10();
                    let levels = format!("peak {:.1} dB · RMS {:.1} dB", peak_db.max(-99.0), rms_db.max(-99.0));
                    out.push(
                        v_flex()
                            .gap_1()
                            .py_1()
                            .child(LabeledValue::new(*name, levels))
                            .child(LevelBar::new(meter_pos(live.peak[c]), fill).h(px(10.)))
                            .into_any_element(),
                    );
                }
                if live.clipping() {
                    out.push(
                        div()
                            .text_sm()
                            .text_color(ui::error_color())
                            .child("Clipping")
                            .into_any_element(),
                    );
                }
            }
            BlockKind::Limiter(_) | BlockKind::Compressor(_) | BlockKind::Eq5(_) | BlockKind::SpeechDenoise(_) => {
                out.extend(self.render_graph(kind, block, cx));
                out.push(section("Parameters").into_any_element());
                out.extend(self.render_sliders());
            }
            BlockKind::Recorder(p) => {
                out.push(section("Format").help(help::RECORDER_FORMAT).into_any_element());
                let current = p.format;
                out.push(
                    FORMATS
                        .iter()
                        .fold(ChoiceButtons::new("fmt"), |c, (label, f)| {
                            let selected = match (f, current) {
                                (RecordFormat::Opus { .. }, RecordFormat::Opus { .. }) => true,
                                (a, b) => *a == b,
                            };
                            c.option(*label, selected)
                        })
                        .disabled(running)
                        .on_select(cx.listener(|this, i: &usize, window, cx| {
                            let f = FORMATS[*i].1;
                            this.apply(
                                move |k| {
                                    if let BlockKind::Recorder(p) = k {
                                        p.format = match (f, p.format) {
                                            (RecordFormat::Opus { .. }, RecordFormat::Opus { bitrate_kbps }) => {
                                                RecordFormat::Opus { bitrate_kbps }
                                            }
                                            (RecordFormat::Opus { .. }, _) => RecordFormat::Opus {
                                                bitrate_kbps: if p.channels == RecordChannels::Mono { 48 } else { 96 },
                                            },
                                            (f, _) => f,
                                        };
                                    }
                                },
                                cx,
                            );
                            // The bitrate slider appears or goes away.
                            let b = this.block;
                            this.set_block(b, window, cx);
                        }))
                        .into_any_element(),
                );
                out.extend(self.render_sliders());
                out.push(
                    section("Channels")
                        .help(help::RECORDER_CHANNELS)
                        .into_any_element(),
                );
                let channels = [RecordChannels::Stereo, RecordChannels::Mono];
                out.push(
                    ChoiceButtons::new("chan")
                        .option("Stereo", p.channels == RecordChannels::Stereo)
                        .option("Mono", p.channels == RecordChannels::Mono)
                        .disabled(running)
                        .on_select(cx.listener(move |this, i: &usize, _, cx| {
                            let c = channels[*i];
                            this.apply(
                                move |k| {
                                    if let BlockKind::Recorder(p) = k {
                                        p.channels = c;
                                    }
                                },
                                cx,
                            );
                        }))
                        .into_any_element(),
                );
                out.push(section("Folder").help(help::RECORDER_FOLDER).into_any_element());
                let default_folder = state.read(cx).settings.recordings_folder.clone();
                let folder = p.folder.clone();
                out.push(
                    div()
                        .text_sm()
                        .truncate()
                        .child(folder.clone().unwrap_or(default_folder).display().to_string())
                        .into_any_element(),
                );
                out.push(
                    h_flex()
                        .gap_1()
                        .child(
                            Button::new("choose-folder")
                                .label("Choose…")
                                .small()
                                .disabled(running)
                                .on_click(cx.listener(|_, _, _, cx| {
                                    let chosen = dialogs::pick_folder(cx);
                                    cx.spawn(async move |this, cx| {
                                        if let Some(path) = chosen.await {
                                            let _ = this.update(cx, |this, cx| {
                                                this.apply(
                                                    move |k| {
                                                        if let BlockKind::Recorder(p) = k {
                                                            p.folder = Some(path);
                                                        }
                                                    },
                                                    cx,
                                                );
                                            });
                                        }
                                    })
                                    .detach();
                                })),
                        )
                        .when(folder.is_some(), |d| {
                            d.child(
                                Button::new("default-folder")
                                    .label("Use default")
                                    .small()
                                    .ghost()
                                    .disabled(running)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.apply(
                                            |k| {
                                                if let BlockKind::Recorder(p) = k {
                                                    p.folder = None;
                                                }
                                            },
                                            cx,
                                        );
                                    })),
                            )
                        })
                        .into_any_element(),
                );
                if let Some(input) = &self.template {
                    out.push(
                        section("File name")
                            .help(help::RECORDER_FILE_NAME)
                            .into_any_element(),
                    );
                    out.push(Input::new(input).small().into_any_element());
                    out.push(
                        Hint::new("{session}, {date} and {time} are replaced when recording starts.")
                            .into_any_element(),
                    );
                }
            }
        }
        out
    }

    fn device_rows(
        &self,
        current: &DeviceRef,
        devices: &[ar_capture::DeviceInfo],
        input: bool,
        block: BlockId,
        channels: ChannelSel,
        cx: &App,
    ) -> Vec<AnyElement> {
        let state = AppState::global(cx);
        let session = self.session;
        let choose = move |dev: DeviceRef| {
            let state = state.clone();
            move |_: &mut Window, cx: &mut App| {
                let kind = if input {
                    BlockKind::InputDevice(InputDeviceParams {
                        device: dev.clone(),
                        channels,
                    })
                } else {
                    BlockKind::OutputDevice(OutputDeviceParams { device: dev.clone() })
                };
                state.update(cx, |s, cx| s.set_block_kind(session, block, kind, cx));
            }
        };
        let default_label = if input { "Default System Input" } else { "Default System Output" };
        let mut rows = vec![
            OptionRow::new("dev-default", default_label)
                .selected(*current == DeviceRef::Default)
                .on_click(choose(DeviceRef::Default))
                .into_any_element(),
        ];
        for (i, d) in devices.iter().enumerate() {
            let dev = DeviceRef::Named {
                id: d.id.clone(),
                name: d.name.clone(),
            };
            rows.push(
                OptionRow::new(("dev", i), d.name.clone())
                    .detail(Some(format!("{} ch", d.channels)))
                    .selected(matches!(current, DeviceRef::Named { id, .. } if *id == d.id))
                    .on_click(choose(dev))
                    .into_any_element(),
            );
        }
        if let DeviceRef::Named { id, name } = current
            && !devices.iter().any(|d| &d.id == id)
        {
            rows.push(
                div()
                    .px_2()
                    .text_sm()
                    .text_color(ui::warn_color())
                    .child(format!("{name} (not connected)"))
                    .into_any_element(),
            );
        }
        rows
    }
}

impl Render for Inspector {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let state = AppState::global(cx);
        let (block, running, session) = {
            let st = state.read(cx);
            let session = st.session(self.session).cloned();
            let block = self
                .block
                .and_then(|id| session.as_ref().and_then(|s| s.block(id).cloned()));
            (block, st.is_running(self.session), session)
        };
        let (Some(block), Some(session)) = (block, session) else {
            return Empty::new()
                .size_full()
                .border_0()
                .p_4()
                .child(EmptyDescription::new().child("Select a module to see its settings"))
                .into_any_element();
        };
        let live = self.live.read(cx).block(block.id).cloned();
        let (state_label, message) = match live.as_ref().and_then(|l| l.state) {
            Some(BlockState::Running) => ("Running", live.as_ref().and_then(|l| l.message.clone())),
            Some(BlockState::Waiting) => ("Waiting", live.as_ref().and_then(|l| l.message.clone())),
            Some(BlockState::Warning) => ("Warning", live.as_ref().and_then(|l| l.message.clone())),
            Some(BlockState::Error) => ("Error", live.as_ref().and_then(|l| l.message.clone())),
            _ if running => ("Running", None),
            _ => ("Idle", ui::static_warning(&session, &block)),
        };
        let permission = message
            .as_ref()
            .is_some_and(|m| m.contains("permission") || m.contains("access"));
        let mic = message.as_ref().is_some_and(|m| m.contains("Microphone"));
        let processor = block.kind.role() == BlockRole::Processor && !matches!(block.kind, BlockKind::Meter);
        let session_id = self.session;
        let block_id = block.id;
        let enabled = block.enabled;
        let body = self.render_body(&block.kind, running, cx);
        // The content keeps its natural height inside the scrolling panel;
        // laid out at the panel's height, the graph and the meters would
        // shrink instead of scrolling when the takes drawer opens.
        let content = v_flex()
            .flex_none()
            .w_full()
            .p_3()
            .gap_1()
            .child(
                h_flex()
                    .gap_2()
                    .child(theme::tape(ui::block_label(&block), processor && !enabled, &theme::console(cx)))
                    .child(div().flex_1())
                    .child(
                        InfoTip::paragraphs("block-help", help::block(&block.kind).iter().copied())
                            .title(block.kind.title()),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .pt_1()
                    .child(Title::new(block.kind.title()).text_sm())
                    .child(Hint::new(state_label).text_sm())
                    .when(processor, |d| {
                        d.child(div().flex_1()).child(
                            Switch::new("enabled")
                                .label(if enabled { "Active" } else { "Bypassed" })
                                .checked(enabled)
                                .on_change(move |checked, _, cx| {
                                    AppState::global(cx)
                                        .update(cx, |s, cx| s.set_block_enabled(session_id, block_id, *checked, cx));
                                }),
                        )
                    }),
            )
            .when_some(message, |d, m| {
                d.child(
                    div()
                        .mt_1()
                        .p_2()
                        .rounded_md()
                        .bg(theme.muted)
                        .text_sm()
                        .child(m),
                )
            })
            .when(permission, |d| {
                d.child(
                    Button::new("open-settings")
                        .label(if mic { "Open Privacy Settings" } else { "Open System Settings" })
                        .small()
                        .on_click(move |_, _, cx| cx.open_url(ar_capture::privacy_settings_url(mic))),
                )
            })
            .when_some(self.label.clone(), |d, input| {
                d.child(section("Label").help(help::LABEL))
                    .child(Input::new(&input).small())
            })
            .children(body);
        div()
            .id("inspector")
            .size_full()
            .overflow_y_scroll()
            .child(content)
            .into_any_element()
    }
}
