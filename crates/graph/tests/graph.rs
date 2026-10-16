use ar_graph::{
    ApplicationParams, BlockKind, BlockRole, Eq5Params, GraphError, LoadError, RecorderParams, SCHEMA_VERSION,
    Session, VolumeParams,
};
use proptest::prelude::*;

fn session_with(kinds: &[BlockKind]) -> (Session, Vec<ar_graph::BlockId>) {
    let mut s = Session::new("Test");
    let ids = kinds
        .iter()
        .map(|k| s.add_block(k.clone(), [0.0, 0.0]))
        .collect();
    (s, ids)
}

#[test]
fn roles_follow_block_kind() {
    assert_eq!(BlockKind::SystemAudio.role(), BlockRole::Source);
    assert_eq!(BlockKind::Meter.role(), BlockRole::Processor);
    assert_eq!(
        BlockKind::Recorder(RecorderParams::default()).role(),
        BlockRole::Sink
    );
}

#[test]
fn connects_source_to_processor_to_sink() {
    let (mut s, ids) = session_with(&[
        BlockKind::SystemAudio,
        BlockKind::Volume(VolumeParams::default()),
        BlockKind::Recorder(RecorderParams::default()),
    ]);
    s.connect(ids[0], ids[1]).unwrap();
    s.connect(ids[1], ids[2]).unwrap();
    assert_eq!(s.connections.len(), 2);
    assert_eq!(s.inputs_of(ids[2]), vec![ids[1]]);
}

#[test]
fn rejects_self_connection() {
    let (mut s, ids) = session_with(&[BlockKind::Meter]);
    assert_eq!(s.connect(ids[0], ids[0]), Err(GraphError::SelfConnection));
}

#[test]
fn rejects_duplicate_connection() {
    let (mut s, ids) = session_with(&[BlockKind::SystemAudio, BlockKind::Meter]);
    s.connect(ids[0], ids[1]).unwrap();
    assert_eq!(s.connect(ids[0], ids[1]), Err(GraphError::Duplicate));
}

#[test]
fn rejects_connection_into_source() {
    let (mut s, ids) = session_with(&[BlockKind::Meter, BlockKind::SystemAudio]);
    assert_eq!(s.connect(ids[0], ids[1]), Err(GraphError::IntoSource));
}

#[test]
fn rejects_connection_from_sink() {
    let (mut s, ids) = session_with(&[
        BlockKind::Recorder(RecorderParams::default()),
        BlockKind::Meter,
    ]);
    assert_eq!(s.connect(ids[0], ids[1]), Err(GraphError::FromSink));
}

#[test]
fn rejects_cycle() {
    let (mut s, ids) = session_with(&[BlockKind::Meter, BlockKind::Meter, BlockKind::Meter]);
    s.connect(ids[0], ids[1]).unwrap();
    s.connect(ids[1], ids[2]).unwrap();
    assert_eq!(s.connect(ids[2], ids[0]), Err(GraphError::Cycle));
}

#[test]
fn rejects_unknown_block() {
    let (mut s, ids) = session_with(&[BlockKind::Meter]);
    let other = uuid::Uuid::new_v4();
    assert_eq!(s.connect(ids[0], other), Err(GraphError::UnknownBlock));
}

#[test]
fn removing_block_removes_its_connections() {
    let (mut s, ids) = session_with(&[BlockKind::SystemAudio, BlockKind::Meter]);
    s.connect(ids[0], ids[1]).unwrap();
    s.remove_block(ids[1]);
    assert_eq!(s.connections, [] as [ar_graph::Connection; 0]);
    assert_eq!(s.blocks.len(), 1);
}

#[test]
fn topo_order_puts_inputs_first() {
    let (mut s, ids) = session_with(&[
        BlockKind::Recorder(RecorderParams::default()),
        BlockKind::Meter,
        BlockKind::SystemAudio,
    ]);
    s.connect(ids[2], ids[1]).unwrap();
    s.connect(ids[1], ids[0]).unwrap();
    let order = s.topo_order();
    let pos = |id| order.iter().position(|x| *x == id).unwrap();
    assert!(pos(ids[2]) < pos(ids[1]));
    assert!(pos(ids[1]) < pos(ids[0]));
}

#[test]
fn roundtrip_schema_v1() {
    let (mut s, ids) = session_with(&[
        BlockKind::Application(ApplicationParams::default()),
        BlockKind::Eq5(Eq5Params::default()),
        BlockKind::Recorder(RecorderParams::default()),
    ]);
    s.connect(ids[0], ids[1]).unwrap();
    s.connect(ids[1], ids[2]).unwrap();
    let json = s.to_json().unwrap();
    assert!(json.contains("\"schema_version\": 1"));
    let back = Session::from_json(&json).unwrap();
    assert_eq!(back, s);
}

#[test]
fn refuses_newer_schema() {
    let json = format!(
        r#"{{"schema_version": {}, "id": "00000000-0000-0000-0000-000000000000"}}"#,
        SCHEMA_VERSION + 1
    );
    assert!(matches!(
        Session::from_json(&json),
        Err(LoadError::NewerSchema(_))
    ));
}

#[test]
fn duplicate_copies_graph_with_new_ids() {
    let (mut s, ids) = session_with(&[BlockKind::SystemAudio, BlockKind::Meter]);
    s.connect(ids[0], ids[1]).unwrap();
    let d = s.duplicate("Copy");
    assert_ne!(d.id, s.id);
    assert_eq!(d.name, "Copy");
    assert_eq!(d.blocks.len(), 2);
    assert_eq!(d.connections.len(), 1);
    assert!(d.blocks.iter().all(|b| !ids.contains(&b.id)));
}

proptest! {
    #[test]
    fn accepted_graphs_stay_acyclic(edges in proptest::collection::vec((0usize..6, 0usize..6), 0..30)) {
        let (mut s, ids) = session_with(&vec![BlockKind::Meter; 6]);
        for (a, b) in edges {
            let _ = s.connect(ids[a], ids[b]);
        }
        prop_assert_eq!(s.topo_order().len(), 6);
    }
}
