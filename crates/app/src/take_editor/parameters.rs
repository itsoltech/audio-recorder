//! A local draft of one built-in effect. The rack decides when to apply it.

use ar_graph::{BlockKind, EqBandKind, VolumeParams};
use gpui_kit::component::slider::{Slider, SliderEvent, SliderScale, SliderState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::components::{ChoiceButtons, Hint, InfoTip, LabeledValue, SectionTitle};
use crate::graphs::ResponseGraph;
use crate::{help, theme};

pub struct Changed;

pub struct Parameters {
    kind: BlockKind,
    band: usize,
    sliders: Vec<ParamSlider>,
}

impl EventEmitter<Changed> for Parameters {}

struct ParamSlider {
    label: &'static str,
    help: &'static str,
    format: fn(f32) -> String,
    state: Entity<SliderState>,
    _subscription: Subscription,
}

#[derive(Clone, Copy)]
enum Field {
    Gain,
    Threshold,
    Release,
    Ceiling,
    Ratio,
    Attack,
    Makeup,
    Frequency(usize),
    BandGain(usize),
    Q(usize),
    Strength,
}

impl Field {
    // Both initialisation and changes use the same binding. In particular,
    // an EQ slider always belongs to the band for which it was created.
    fn value(self, kind: &mut BlockKind) -> &mut f32 {
        match (self, kind) {
            (Self::Gain, BlockKind::Volume(p)) => &mut p.gain_db,
            (Self::Threshold, BlockKind::Limiter(p)) => &mut p.threshold_db,
            (Self::Release, BlockKind::Limiter(p)) => &mut p.release_ms,
            (Self::Ceiling, BlockKind::Limiter(p)) => &mut p.ceiling_db,
            (Self::Threshold, BlockKind::Compressor(p)) => &mut p.threshold_db,
            (Self::Ratio, BlockKind::Compressor(p)) => &mut p.ratio,
            (Self::Attack, BlockKind::Compressor(p)) => &mut p.attack_ms,
            (Self::Release, BlockKind::Compressor(p)) => &mut p.release_ms,
            (Self::Makeup, BlockKind::Compressor(p)) => &mut p.makeup_db,
            (Self::Frequency(i), BlockKind::Eq5(p)) => &mut p.bands[i].freq_hz,
            (Self::BandGain(i), BlockKind::Eq5(p)) => &mut p.bands[i].gain_db,
            (Self::Q(i), BlockKind::Eq5(p)) => &mut p.bands[i].q,
            (Self::Strength, BlockKind::SpeechDenoise(p)) => &mut p.strength,
            _ => unreachable!("a draft keeps its original effect type"),
        }
    }
}

fn linear(min: f32, max: f32, step: f32) -> SliderState {
    SliderState::new().min(min).max(max).step(step)
}

// Keep the low end usable on short tracks spanning several orders of magnitude.
fn log_scale(min: f32, max: f32, step: f32) -> SliderState {
    linear(min, max, step).scale(SliderScale::Logarithmic)
}

fn db(v: f32) -> String {
    format!("{v:+.1} dB")
}

fn ms(v: f32) -> String {
    format!("{v:.0} ms")
}

impl Parameters {
    pub fn new(kind: BlockKind, _: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            kind,
            band: 0,
            sliders: Vec::new(),
        };
        this.build_sliders(cx);
        this
    }

    pub fn value(&self) -> BlockKind {
        self.kind.clone()
    }

    fn edit(&mut self, update: impl FnOnce(&mut BlockKind), cx: &mut Context<Self>) {
        let before = self.value();
        update(&mut self.kind);
        if self.kind != before {
            cx.emit(Changed);
            cx.notify();
        }
    }

    fn add(
        &mut self,
        field: Field,
        label: &'static str,
        help: &'static str,
        slider: SliderState,
        format: fn(f32) -> String,
        cx: &mut Context<Self>,
    ) {
        let value = *field.value(&mut self.kind);
        let state = cx.new(|_| slider.default_value(value));
        let subscription = cx.subscribe(&state, move |this, _, event: &SliderEvent, cx| {
            if let SliderEvent::Change(value) = event {
                this.edit(|kind| *field.value(kind) = value.start(), cx);
            }
        });
        self.sliders.push(ParamSlider {
            label,
            help,
            format,
            state,
            _subscription: subscription,
        });
    }

    fn build_sliders(&mut self, cx: &mut Context<Self>) {
        self.sliders.clear();
        match self.kind {
            BlockKind::Volume(_) => {
                let gain = linear(VolumeParams::MIN_DB, VolumeParams::MAX_DB, 0.5);
                self.add(Field::Gain, "Gain", help::VOLUME_GAIN, gain, db, cx);
            }
            BlockKind::Limiter(_) => {
                self.add(Field::Threshold, "Threshold", help::LIMITER_THRESHOLD, linear(-30., 0., 0.5), db, cx);
                self.add(Field::Release, "Release", help::LIMITER_RELEASE, log_scale(1., 1000., 1.), ms, cx);
                self.add(Field::Ceiling, "Ceiling", help::LIMITER_CEILING, linear(-12., 0., 0.1), db, cx);
            }
            BlockKind::Compressor(_) => {
                self.add(Field::Threshold, "Threshold", help::COMP_THRESHOLD, linear(-60., 0., 0.5), db, cx);
                self.add(Field::Ratio, "Ratio", help::COMP_RATIO, linear(1., 20., 0.1), |v| format!("{v:.1}:1"), cx);
                self.add(
                    Field::Attack,
                    "Attack",
                    help::COMP_ATTACK,
                    log_scale(0.1, 200., 0.1),
                    |v| format!("{v:.1} ms"),
                    cx,
                );
                self.add(Field::Release, "Release", help::COMP_RELEASE, log_scale(5., 2000., 1.), ms, cx);
                self.add(Field::Makeup, "Makeup gain", help::COMP_MAKEUP, linear(0., 24., 0.5), db, cx);
            }
            BlockKind::Eq5(p) => {
                let i = self.band;
                let kind = p.bands[i].kind;
                self.add(
                    Field::Frequency(i),
                    "Frequency",
                    help::eq_frequency(kind),
                    log_scale(20., 20_000., 1.),
                    |v| format!("{v:.0} Hz"),
                    cx,
                );
                self.add(Field::BandGain(i), "Gain", help::EQ_GAIN, linear(-24., 24., 0.5), db, cx);
                self.add(Field::Q(i), "Q", help::eq_q(kind), linear(0.1, 10., 0.05), |v| format!("{v:.2}"), cx);
            }
            BlockKind::SpeechDenoise(_) => {
                self.add(
                    Field::Strength,
                    "Strength",
                    help::DENOISE_STRENGTH,
                    linear(0., 1., 0.01),
                    |v| format!("{:.0}%", v * 100.),
                    cx,
                );
            }
            _ => {}
        }
    }

    fn band_controls(&self, cx: &Context<Self>) -> Option<Div> {
        const SHAPES: [(EqBandKind, &str); 3] = [
            (EqBandKind::LowShelf, "Low shelf"),
            (EqBandKind::Peak, "Peak"),
            (EqBandKind::HighShelf, "High shelf"),
        ];
        let BlockKind::Eq5(p) = &self.kind else { return None };
        let band = self.band;
        let shape = p.bands[band].kind;
        let bands = (0..p.bands.len())
            .fold(ChoiceButtons::new("eq-band"), |b, i| b.option((i + 1).to_string(), band == i))
            .on_select(cx.listener(|this, i: &usize, _, cx| {
                if this.band != *i {
                    this.band = *i;
                    this.build_sliders(cx);
                    cx.notify();
                }
            }));
        let shapes = SHAPES
            .into_iter()
            .fold(ChoiceButtons::new("eq-shape"), |b, (kind, label)| b.option(label, shape == kind))
            .on_select(cx.listener(move |this, i: &usize, _, cx| {
                if shape == SHAPES[*i].0 {
                    return;
                }
                this.edit(
                    |kind| {
                        if let BlockKind::Eq5(p) = kind {
                            p.bands[band].kind = SHAPES[*i].0;
                        }
                    },
                    cx,
                );
                // Frequency and Q have different help for shelves and peaks.
                this.build_sliders(cx);
            }));
        Some(
            h_flex()
                .flex_none()
                .gap_2()
                .child(SectionTitle::new("Band").help(help::GRAPH_EQ))
                .child(bands)
                .child(div().flex_1())
                .child(SectionTitle::new("Shape"))
                .child(shapes),
        )
    }
}

impl ParamSlider {
    fn render(&self, compact: bool, cx: &App) -> Div {
        let value = (self.format)(self.state.read(cx).value().start());
        let slider = Slider::new(&self.state);
        if compact {
            // Keep all five compressor controls alongside the transfer curve.
            h_flex()
                .gap(px(12.))
                .child(
                    h_flex()
                        .w(px(100.))
                        .flex_none()
                        .gap_1()
                        .child(self.label)
                        .child(InfoTip::new(self.label, self.help)),
                )
                .child(slider)
                .child(
                    div()
                        .w(px(74.))
                        .flex_none()
                        .text_right()
                        .text_xs()
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_color(theme::console(cx).value)
                        .child(value),
                )
        } else {
            v_flex()
                .flex_none()
                .child(LabeledValue::new(self.label, value).help(self.help))
                .child(slider.flex_none())
        }
    }
}

impl Render for Parameters {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let compact = matches!(self.kind, BlockKind::Compressor(_));
        let graph = ResponseGraph::new(&self.kind, None);
        let min_height = if graph.is_some() { 180. } else { 96. };
        let controls = v_flex()
            .flex_1()
            .min_w_0()
            .px_3()
            .when_else(graph.is_some(), Styled::justify_around, |d| d.justify_center().gap_3())
            .children(self.sliders.iter().map(|s| s.render(compact, cx)))
            .map(|d| match self.kind {
                BlockKind::Volume(p) => d.child(
                    Switch::new("edit-mute")
                        .label("Mute")
                        .checked(p.muted)
                        .on_change(cx.listener(|this, checked: &bool, _, cx| {
                            this.edit(
                                |kind| {
                                    if let BlockKind::Volume(p) = kind {
                                        p.muted = *checked;
                                    }
                                },
                                cx,
                            );
                        })),
                ),
                BlockKind::SpeechDenoise(_) => {
                    d.child(Hint::new("Use on speech only. Lower the strength if voices sound metallic."))
                }
                _ => d,
            });
        div()
            .id("effect-parameters")
            .size_full()
            .overflow_y_scroll()
            .child(
                v_flex()
                    .size_full()
                    .min_h(px(min_height))
                    .gap_2()
                    .text_sm()
                    .children(self.band_controls(cx))
                    .child(
                        h_flex()
                            .flex_1()
                            .items_stretch()
                            .gap_2()
                            .children(graph.map(|g| {
                                g.labels(true)
                                    .w(relative(if compact { 0.33 } else { 0.4 }))
                                    .flex_none()
                            }))
                            .child(controls),
                    ),
            )
    }
}
