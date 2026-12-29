//! Quick Record uses ordinary editable sessions so their takes, recovery and
//! export behave exactly like recordings started in the editor.

use ar_graph::{
    AppRef, ApplicationParams, BlockKind, ChannelSel, InputDeviceParams, LimiterParams, RecordChannels, RecordFormat,
    RecorderParams, Session, SessionId,
};
use gpui_kit::Context;

use crate::state::AppState;

#[derive(Clone)]
pub enum Source {
    Microphone,
    System,
    Mix,
    Application(AppRef),
}

impl Source {
    pub fn label(&self) -> &str {
        match self {
            Self::Microphone => "Microphone",
            Self::System => "System Audio",
            Self::Mix => "Microphone + System Audio",
            Self::Application(app) => &app.display_name,
        }
    }

    fn template(self, format: RecordFormat) -> Session {
        let mut session = Session::new(format!("Quick · {}", self.label()));
        let mic = BlockKind::InputDevice(InputDeviceParams {
            channels: ChannelSel::Mono { channel: 0 },
            ..Default::default()
        });
        let (source, x, channels) = match self {
            Self::Microphone => (session.add_block(mic, [0., 0.]), 256., RecordChannels::Mono),
            Self::System => (session.add_block(BlockKind::SystemAudio, [0., 0.]), 256., RecordChannels::Stereo),
            Self::Application(app) => {
                let input = BlockKind::Application(ApplicationParams { app: Some(app) });
                (session.add_block(input, [0., 0.]), 256., RecordChannels::Stereo)
            }
            Self::Mix => {
                let host = session.add_block(mic, [0., -64.]);
                let system = session.add_block(BlockKind::SystemAudio, [0., 64.]);
                // A recorder sums its inputs. Limit their sum to avoid clipping.
                let limiter = session.add_block(
                    BlockKind::Limiter(LimiterParams {
                        threshold_db: -1.,
                        ..Default::default()
                    }),
                    [256., 0.],
                );
                session.connect(host, limiter).expect("microphone to limiter");
                session.connect(system, limiter).expect("system to limiter");
                (limiter, 512., RecordChannels::Stereo)
            }
        };
        let output = session.add_block(
            BlockKind::Recorder(RecorderParams {
                format,
                channels,
                ..Default::default()
            }),
            [x, 0.],
        );
        session.connect(source, output).expect("source to recorder");
        session
    }
}

// Compare sound paths and parameters, ignoring names, positions and fresh UUIDs.
// A changed graph may capture something the user did not select in the menu.
fn matches_template(session: &Session, template: &Session) -> bool {
    if session.blocks.len() != template.blocks.len()
        || session.connections.len() != template.connections.len()
        || !session
            .blocks
            .iter()
            .zip(&template.blocks)
            .all(|(a, b)| a.enabled == b.enabled && a.kind == b.kind)
    {
        return false;
    }
    let mapped = |id| {
        template
            .blocks
            .iter()
            .position(|b| b.id == id)
            .map(|i| session.blocks[i].id)
    };
    template.connections.iter().all(|edge| {
        session
            .connections
            .iter()
            .any(|e| Some(e.from) == mapped(edge.from) && Some(e.to) == mapped(edge.to))
    })
}

pub enum QuickResult {
    Started(SessionId),
    AlreadyActive(SessionId),
}

impl AppState {
    pub fn quick_record(&mut self, source: Source, cx: &mut Context<Self>) -> std::io::Result<QuickResult> {
        let template = source.template(self.settings.default_format);
        let existing = self
            .sessions
            .iter()
            .find(|s| self.settings.quick_sessions.contains(&s.id) && matches_template(s, &template));
        let id = if let Some(session) = existing {
            session.id
        } else {
            let id = self.add_session(template, cx)?;
            self.settings.quick_sessions.insert(id);
            self.save_settings(cx);
            id
        };
        if self.is_finishing(id) {
            return Err(std::io::Error::other("Wait for the previous take to finish saving."));
        }
        if self.is_running(id) {
            return Ok(QuickResult::AlreadyActive(id));
        }
        self.start_session(id, cx);
        // A regular graph can keep monitoring after a file error. Quick
        // sessions have only one output, so stop capture if it failed.
        if let Some(rt) = self.runtimes.get(&id)
            && let Some(session) = self.session(id)
            && !rt.has_running_recorder(session)
        {
            let reason = session
                .blocks
                .iter()
                .find(|b| matches!(b.kind, BlockKind::Recorder(_)))
                .and_then(|b| rt.blocks.get(&b.id))
                .and_then(|b| b.telemetry.message())
                .unwrap_or_else(|| "The recorder could not open a file.".into());
            self.stop_session(id, cx);
            return Err(std::io::Error::other(reason));
        }
        Ok(QuickResult::Started(id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const WAV: RecordFormat = RecordFormat::Wav { bits: 24 };

    #[test]
    fn quick_graphs_are_valid_and_use_the_configured_format() {
        for (source, inputs, channels) in [
            (Source::Microphone, 1, RecordChannels::Mono),
            (Source::System, 1, RecordChannels::Stereo),
            (Source::Mix, 2, RecordChannels::Stereo),
            (
                Source::Application(AppRef {
                    display_name: "Player".into(),
                    ..Default::default()
                }),
                1,
                RecordChannels::Stereo,
            ),
        ] {
            let template = source.template(WAV);
            template.validate_for_transfer().expect("valid graph");
            assert_eq!(
                template
                    .blocks
                    .iter()
                    .filter(|b| !b.kind.role().has_input())
                    .count(),
                inputs
            );
            assert!(
                template
                    .blocks
                    .iter()
                    .all(|b| !b.kind.role().has_output() || template.connections.iter().any(|e| e.from == b.id))
            );
            let outputs = template
                .blocks
                .iter()
                .filter_map(|b| match &b.kind {
                    BlockKind::Recorder(p) => Some(p),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(outputs.len(), 1);
            assert_eq!(outputs[0].format, WAV);
            assert_eq!(outputs[0].channels, channels);
            assert!(outputs[0].folder.is_none());
            assert!(matches_template(&template.duplicate("Renamed"), &template));
        }
    }

    #[test]
    fn quick_application_reuse_checks_the_windows_executable() {
        let player = |exe: &str| {
            Source::Application(AppRef {
                display_name: "Player".into(),
                executable: Some(exe.into()),
                bundle_id: None,
            })
            .template(WAV)
        };
        let session = player("player.exe");
        assert_eq!(session.name, "Quick · Player");
        assert!(matches_template(&session, &player("player.exe")));
        assert!(!matches_template(&session, &player("other.exe")));
    }

    #[test]
    fn changing_sources_routing_or_format_prevents_reuse() {
        let app = |id: &str| {
            Source::Application(AppRef {
                display_name: "Player".into(),
                bundle_id: Some(id.into()),
                executable: None,
            })
            .template(WAV)
        };
        assert!(!matches_template(&app("first"), &app("second")));
        assert!(!matches_template(&Source::System.template(WAV), &Source::Microphone.template(WAV)));
        let mix = Source::Mix.template(WAV);
        assert!(!matches_template(&mix, &Source::Mix.template(RecordFormat::default())));
        let mut edited = mix.duplicate("same name");
        edited.blocks[0].position = [42., 56.];
        assert!(matches_template(&edited, &mix));
        edited.connections[0].to = edited.blocks[3].id;
        assert!(!matches_template(&edited, &mix));
    }
}
