//! Session graph model: blocks, connections, validation rules and the
//! versioned JSON file format.

mod params;

use std::collections::{HashMap, HashSet, VecDeque};

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;

pub use params::*;

pub type BlockId = Uuid;
pub type SessionId = Uuid;

pub const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockRole {
    Source,
    Processor,
    Sink,
}

impl BlockRole {
    pub fn has_input(self) -> bool {
        self != BlockRole::Source
    }

    pub fn has_output(self) -> bool {
        self != BlockRole::Sink
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "params", rename_all = "snake_case")]
pub enum BlockKind {
    Application(ApplicationParams),
    SystemAudio,
    InputDevice(InputDeviceParams),
    Volume(VolumeParams),
    Meter,
    Limiter(LimiterParams),
    Compressor(CompressorParams),
    Eq5(Eq5Params),
    SpeechDenoise(DenoiseParams),
    OutputDevice(OutputDeviceParams),
    Recorder(RecorderParams),
}

impl BlockKind {
    pub fn role(&self) -> BlockRole {
        match self {
            BlockKind::Application(_) | BlockKind::SystemAudio | BlockKind::InputDevice(_) => BlockRole::Source,
            BlockKind::OutputDevice(_) | BlockKind::Recorder(_) => BlockRole::Sink,
            _ => BlockRole::Processor,
        }
    }

    pub fn title(&self) -> &'static str {
        match self {
            BlockKind::Application(_) => "App Source",
            BlockKind::SystemAudio => "System Mix",
            BlockKind::InputDevice(_) => "Input",
            BlockKind::Volume(_) => "Gain",
            BlockKind::Meter => "Level Meter",
            BlockKind::Limiter(_) => "Limiter",
            BlockKind::Compressor(_) => "Compressor",
            BlockKind::Eq5(_) => "5-Band EQ",
            BlockKind::SpeechDenoise(_) => "Speech Denoise",
            BlockKind::OutputDevice(_) => "Monitor",
            BlockKind::Recorder(_) => "File Recorder",
        }
    }

    /// Default instances of every block kind, in library order.
    pub fn library() -> Vec<BlockKind> {
        vec![
            BlockKind::Application(ApplicationParams::default()),
            BlockKind::SystemAudio,
            BlockKind::InputDevice(InputDeviceParams::default()),
            BlockKind::Volume(VolumeParams::default()),
            BlockKind::Meter,
            BlockKind::Limiter(LimiterParams::default()),
            BlockKind::Compressor(CompressorParams::default()),
            BlockKind::Eq5(Eq5Params::default()),
            BlockKind::SpeechDenoise(DenoiseParams::default()),
            BlockKind::OutputDevice(OutputDeviceParams::default()),
            BlockKind::Recorder(RecorderParams::default()),
        ]
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Block {
    pub id: BlockId,
    /// Name the user wrote on the module; the UI shows a default without it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub position: [f32; 2],
    pub enabled: bool,
    /// The module shows its response graph on the canvas.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub expanded: bool,
    #[serde(flatten)]
    pub kind: BlockKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Connection {
    pub from: BlockId,
    pub to: BlockId,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Session {
    pub schema_version: u32,
    pub id: SessionId,
    pub name: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    pub blocks: Vec<Block>,
    pub connections: Vec<Connection>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum GraphError {
    #[error("Two modules have the same ID")]
    DuplicateBlock,
    #[error("Invalid module position or parameters for {0}")]
    InvalidModule(&'static str),
    #[error("A module cannot be connected to itself")]
    SelfConnection,
    #[error("These modules are already connected")]
    Duplicate,
    #[error("Sources have no input")]
    IntoSource,
    #[error("Outputs have no output")]
    FromSink,
    #[error("This connection would create a loop")]
    Cycle,
    #[error("Unknown module")]
    UnknownBlock,
    #[error("Stop the session to edit connections")]
    SessionRunning,
}

#[derive(Debug, thiserror::Error)]
pub enum LoadError {
    #[error("Created by a newer version (schema {0})")]
    NewerSchema(u32),
    #[error("Invalid session file: {0}")]
    Invalid(#[from] serde_json::Error),
}

impl Session {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            id: Uuid::new_v4(),
            name: name.into(),
            created_at: OffsetDateTime::now_utc(),
            blocks: Vec::new(),
            connections: Vec::new(),
        }
    }

    pub fn block(&self, id: BlockId) -> Option<&Block> {
        self.blocks.iter().find(|b| b.id == id)
    }

    pub fn block_mut(&mut self, id: BlockId) -> Option<&mut Block> {
        self.blocks.iter_mut().find(|b| b.id == id)
    }

    pub fn add_block(&mut self, kind: BlockKind, position: [f32; 2]) -> BlockId {
        let id = Uuid::new_v4();
        self.blocks.push(Block {
            id,
            name: None,
            position,
            enabled: true,
            expanded: false,
            kind,
        });
        id
    }

    pub fn remove_block(&mut self, id: BlockId) {
        self.blocks.retain(|b| b.id != id);
        self.connections.retain(|c| c.from != id && c.to != id);
    }

    fn check_endpoints(a: &Block, b: &Block) -> Result<(), GraphError> {
        if a.id == b.id {
            return Err(GraphError::SelfConnection);
        }
        if !a.kind.role().has_output() {
            return Err(GraphError::FromSink);
        }
        if !b.kind.role().has_input() {
            return Err(GraphError::IntoSource);
        }
        Ok(())
    }

    pub fn can_connect(&self, from: BlockId, to: BlockId) -> Result<(), GraphError> {
        let (Some(a), Some(b)) = (self.block(from), self.block(to)) else {
            return Err(GraphError::UnknownBlock);
        };
        Self::check_endpoints(a, b)?;
        if self.connections.contains(&Connection { from, to }) {
            return Err(GraphError::Duplicate);
        }
        if self.reaches(to, from) {
            return Err(GraphError::Cycle);
        }
        Ok(())
    }

    pub fn connect(&mut self, from: BlockId, to: BlockId) -> Result<(), GraphError> {
        self.can_connect(from, to)?;
        self.connections.push(Connection { from, to });
        Ok(())
    }

    pub fn disconnect(&mut self, from: BlockId, to: BlockId) {
        self.connections.retain(|c| !(c.from == from && c.to == to));
    }

    pub fn inputs_of(&self, id: BlockId) -> Vec<BlockId> {
        self.connections
            .iter()
            .filter(|c| c.to == id)
            .map(|c| c.from)
            .collect()
    }

    pub fn outputs_of(&self, id: BlockId) -> Vec<BlockId> {
        self.connections
            .iter()
            .filter(|c| c.from == id)
            .map(|c| c.to)
            .collect()
    }

    /// True when `target` can be reached from `start` by following connections.
    pub fn reaches(&self, start: BlockId, target: BlockId) -> bool {
        let mut seen = HashSet::new();
        let mut stack = vec![start];
        while let Some(id) = stack.pop() {
            if id == target {
                return true;
            }
            if seen.insert(id) {
                stack.extend(self.outputs_of(id));
            }
        }
        false
    }

    /// Blocks ordered so that every block comes after all of its inputs.
    pub fn topo_order(&self) -> Vec<BlockId> {
        let mut indegree: HashMap<BlockId, usize> = self.blocks.iter().map(|b| (b.id, 0)).collect();
        let mut outputs: HashMap<BlockId, Vec<BlockId>> = HashMap::new();
        for c in &self.connections {
            *indegree.entry(c.to).or_default() += 1;
            outputs.entry(c.from).or_default().push(c.to);
        }
        let mut queue: VecDeque<BlockId> = self
            .blocks
            .iter()
            .filter(|b| indegree[&b.id] == 0)
            .map(|b| b.id)
            .collect();
        let mut order = Vec::with_capacity(self.blocks.len());
        while let Some(id) = queue.pop_front() {
            order.push(id);
            for next in outputs.remove(&id).unwrap_or_default() {
                let d = indegree.get_mut(&next).expect("connection to known block");
                *d -= 1;
                if *d == 0 {
                    queue.push_back(next);
                }
            }
        }
        order
    }

    /// Validate external graphs before remapping IDs. Keep this separate
    /// from loading local sessions saved by older versions of the editor.
    pub fn validate_for_transfer(&self) -> Result<(), GraphError> {
        let mut blocks = HashMap::with_capacity(self.blocks.len());
        for b in &self.blocks {
            if blocks.insert(b.id, b).is_some() {
                return Err(GraphError::DuplicateBlock);
            }
            if !b.position.into_iter().all(f32::is_finite) || !b.kind.valid_params() {
                return Err(GraphError::InvalidModule(b.kind.title()));
            }
        }
        let mut edges = HashSet::with_capacity(self.connections.len());
        for edge in &self.connections {
            let (Some(a), Some(b)) = (blocks.get(&edge.from), blocks.get(&edge.to)) else {
                return Err(GraphError::UnknownBlock);
            };
            Self::check_endpoints(a, b)?;
            if !edges.insert(edge) {
                return Err(GraphError::Duplicate);
            }
        }
        if self.topo_order().len() != self.blocks.len() {
            return Err(GraphError::Cycle);
        }
        Ok(())
    }

    /// Copy of the graph and parameters with fresh ids. Recordings are not
    /// part of a session, so they are never copied.
    #[must_use]
    pub fn duplicate(&self, name: impl Into<String>) -> Self {
        let mut map = HashMap::new();
        let mut copy = Session::new(name);
        for b in &self.blocks {
            let id = Uuid::new_v4();
            map.insert(b.id, id);
            copy.blocks.push(Block { id, ..b.clone() });
        }
        copy.connections = self
            .connections
            .iter()
            .map(|c| Connection {
                from: map[&c.from],
                to: map[&c.to],
            })
            .collect();
        copy
    }

    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    pub fn from_json(json: &str) -> Result<Self, LoadError> {
        let value: serde_json::Value = serde_json::from_str(json)?;
        let version = value
            .get("schema_version")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0) as u32;
        if version > SCHEMA_VERSION {
            return Err(LoadError::NewerSchema(version));
        }
        // Version 1 is the first format; later versions add migrations here.
        Ok(serde_json::from_value(value)?)
    }
}
