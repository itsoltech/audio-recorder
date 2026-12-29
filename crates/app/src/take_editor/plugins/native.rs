//! Only the isolated take editor attaches native views. GPUI lays out a
//! placeholder, then the platform positions a child view over that exact rect.
use super::*;
use crate::vst::dock::Dock;

impl crate::audition::Plugin for Embedded {
    fn reset(&self, frame: u64) -> Result<(), String> {
        self.reset(frame)
    }
    fn pause(&self) -> Result<(), String> {
        self.pause()
    }
    fn process(&self, pcm: &mut [f32]) -> Result<(), String> {
        self.process(pcm)
    }
    fn latency(&self) -> u32 {
        self.latency()
    }
}

struct Mounted {
    host: Arc<Embedded>,
    dock: Dock,
    attached: bool,
    floating: bool,
    size: (i32, i32),
    scale: f32,
}

impl Mounted {
    fn close(mut self) -> Result<String, String> {
        self.attached = false;
        self.host.detach()
    }
}

impl Drop for Mounted {
    fn drop(&mut self) {
        if self.attached {
            let _ = self.host.detach();
        }
    }
}

#[derive(Default)]
pub(crate) struct Panel {
    mounted: Option<Mounted>,
    service: Option<Task<()>>,
}

impl Panel {
    pub fn floating(&self) -> bool {
        self.mounted.as_ref().is_some_and(|m| m.floating)
    }
    pub fn height(&self) -> f32 {
        self.mounted.as_ref().map_or(0., |m| m.size.1 as f32 / m.scale)
    }
}

impl Plugins {
    fn local(&self, index: usize) -> Option<&Arc<Embedded>> {
        let slot = self.slots.get(index)?.as_ref()?;
        if let Host::Local(host) = &slot.host { Some(host) } else { None }
    }

    pub fn in_panel(&self, index: usize) -> bool {
        self.phase.is_some() && self.local(index).is_some()
    }
}

impl TakeEditor {
    pub(super) fn load_native(
        missing: Vec<(usize, VstPlugin)>,
        cancel: Arc<AtomicBool>,
        show: bool,
        resume: bool,
        cx: &mut Context<Self>,
    ) {
        // Native views require construction, controller calls, and destruction on
        // this process's main thread. Yield between loads in a long chain.
        cx.spawn(async move |this, cx| {
            let mut loaded = Vec::new();
            for (index, saved) in missing {
                cx.background_executor().timer(Duration::from_millis(12)).await;
                if cancel.load(Ordering::Acquire) {
                    break;
                }
                match Embedded::load(&saved) {
                    Ok(host) => {
                        let has_editor = host.has_editor();
                        loaded.push((
                            index,
                            Slot {
                                saved,
                                host: Host::Local(Arc::new(host)),
                                has_editor,
                            },
                        ));
                    }
                    Err(error) => {
                        let _ = this.update(cx, |this, cx| {
                            if this.finish_job(cx) {
                                this.error = Some(format!("Cannot load plug-in. {error}"));
                            }
                        });
                        return;
                    }
                }
            }
            let _ = this.update(cx, |this, cx| {
                if !this.finish_job(cx) {
                    return;
                }
                for (i, slot) in loaded {
                    this.rack.live.slots[i] = Some(slot);
                }
                this.start_service(cx);
                this.hosts_ready(show, resume, cx);
            });
        })
        .detach();
    }

    fn start_service(&mut self, cx: &mut Context<Self>) {
        if self.rack.live.native.service.is_some() {
            return;
        }
        self.rack.live.native.service = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(24)).await;
                if this
                    .update(cx, |this, cx| {
                        if let Err(error) = this.service_native(cx) {
                            this.plugin_failed(error, cx);
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
    }

    fn service_native(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        let index = self.rack.index;
        let live = &mut self.rack.live;
        if matches!(live.phase, Some(Phase::Closing | Phase::ClosingEditor)) {
            let state = if let Some(view) = live.native.mounted.take() {
                view.close()?
            } else {
                // Closing the parent before the first layout pass.
                let Some(slot) = live.slots.get(index).and_then(Option::as_ref) else { return Ok(()) };
                slot.saved.state.clone()
            };
            self.store_plugin(index, state, cx);
            return Ok(());
        }
        #[cfg(target_os = "windows")]
        if let Some(view) = &mut live.native.mounted {
            let scale = view.dock.scale_factor();
            if scale.to_bits() != view.scale.to_bits() {
                view.scale = scale;
                view.host.set_scale_factor(scale);
                cx.notify();
            }
        }
        for slot in live.slots.iter().flatten() {
            if let Host::Local(host) = &slot.host
                && let Some(size) = host.tick()?
                && let Some(view) = live.native.mounted.as_mut()
                && Arc::ptr_eq(&view.host, host)
                && size != view.size
            {
                view.size = size;
                view.dock.resize(size);
                cx.notify();
            }
        }
        if let Some(view) = &live.native.mounted {
            let signals = view.dock.signals();
            if signals.redock && view.floating {
                self.toggle_floating(cx);
            }
            if signals.toggle {
                self.play(cx);
            }
        }
        Ok(())
    }

    pub(in crate::take_editor) fn toggle_floating(&mut self, cx: &mut Context<Self>) {
        if let Some(view) = self.rack.live.native.mounted.as_mut() {
            view.floating = !view.floating;
            view.dock.floating(view.floating);
            cx.notify();
        }
    }

    pub(in crate::take_editor) fn native_slot(cx: &Context<Self>) -> impl IntoElement + use<> {
        let entity = cx.weak_entity();
        canvas(
            move |bounds, window, cx| {
                let _ = entity.update(cx, |this, cx| {
                    let live = &this.rack.live;
                    if let Some(view) = &live.native.mounted {
                        view.dock.layout(bounds);
                    } else if live.phase == Some(Phase::Opening) {
                        let weak = cx.weak_entity();
                        window.defer(cx, move |window, cx| {
                            let _ = weak.update(cx, |this, cx| this.attach_native(window, bounds, cx));
                        });
                    }
                });
            },
            |_, (), _, _| {},
        )
        .size_full()
    }

    fn attach_native(&mut self, window: &Window, bounds: Bounds<Pixels>, cx: &mut Context<Self>) {
        let index = self.rack.index;
        let live = &mut self.rack.live;
        if live.phase != Some(Phase::Opening) {
            return;
        }
        let Some(host) = live.local(index).cloned() else { return };
        let Some(slot) = live.slots[index].as_ref() else { return };
        let title = crate::vst::name(&slot.saved.path);
        let result = Dock::new(window, bounds, &title, host.size()).and_then(|dock| {
            let size = host.attach(dock.parent())?;
            #[cfg(target_os = "windows")]
            let scale = dock.scale_factor();
            #[cfg(target_os = "windows")]
            host.set_scale_factor(scale);
            #[cfg(target_os = "macos")]
            let scale = 1.;
            dock.resize(size);
            Ok(Mounted {
                scale,
                host,
                dock,
                size,
                attached: true,
                floating: false,
            })
        });
        match result {
            Ok(view) => {
                live.native.mounted = Some(view);
                live.phase = Some(Phase::Open);
            }
            Err(error) => {
                live.phase = None;
                self.error = Some(format!("Cannot show the plug-in. {error}"));
            }
        }
        cx.notify();
    }
}
