use super::*;
use ar_library::edits::MAX_VST_STATE_LEN;

#[test]
fn transport_follows_absolute_edited_frames() -> Result<(), String> {
    assert_eq!(position(0)?, TransportPosition::default());
    for frame in [12_000, 48_000, (1_u64 << 36) + 71] {
        let time = position(frame)?;
        assert_eq!(time.samples, frame as i64);
        assert!((time.quarter_notes * 24_000.0 - frame as f64).abs() < 0.0001);
    }
    assert!(position(i64::MAX as u64 + 1).is_err());
    Ok(())
}

#[test]
fn stereo_buffers_follow_short_final_blocks_and_reuse_capacity() -> HostResult<()> {
    let mut block = AudioBuffers::new(2, 2, BLOCK, RATE);
    for frames in [BLOCK, 1, BLOCK - 3, 17, BLOCK] {
        let input: Vec<f32> = (0..frames)
            .flat_map(|i| [i as f32 + 0.25, -(i as f32) - 0.75])
            .collect();
        read_input(&mut block, &input);
        assert_eq!(block.block_size, frames);
        for channel in block.inputs.iter().chain(&block.outputs) {
            assert_eq!(channel.len(), frames);
            assert_eq!(channel.capacity(), BLOCK);
        }
        for i in 0..frames {
            block.outputs[0][i] = block.inputs[1][i] * 0.5;
            block.outputs[1][i] = -block.inputs[0][i];
        }
        let mut output = vec![0.0; input.len()];
        write_output(&block, &mut output)?;
        for (&[left, right], &dst) in input.as_chunks::<2>().0.iter().zip(output.as_chunks::<2>().0) {
            assert_eq!(dst, [right * 0.5, -left]);
        }
    }
    block.outputs[1][0] = f32::NAN;
    assert!(write_output(&block, &mut [0.0, 0.0]).is_err());
    Ok(())
}

#[test]
fn removed_slot_rejects_worker_calls_and_validates_pcm() {
    let host = Embedded {
        processor: Mutex::new(None),
        has_editor: false,
        stopped: AtomicBool::new(true),
        latency: AtomicU32::new(0),
    };
    assert!(host.is_stopped());
    assert!(host.pause().is_err());
    assert!(host.reset(12).is_err());
    assert_eq!(host.process(&mut [0.0; 2]), Err(STOPPED.into()));
    for invalid in [&mut [0.0][..], &mut [0.0, f32::INFINITY][..]] {
        assert_eq!(host.process(invalid), Err("Invalid stereo audio for the VST3 host.".into()));
    }
}

#[test]
fn invalid_settings_and_relative_paths_fail_before_loading() -> HostResult<()> {
    let mut plugin = VstPlugin {
        path: "not-an-absolute-path.vst3".into(),
        state: "%%%".into(),
    };
    let failure = |p: &VstPlugin| {
        setup::load(p, ProcessMode::Realtime)
            .err()
            .expect("reject invalid settings or path")
            .to_string()
    };
    assert_eq!(failure(&plugin), "Invalid saved VST3 settings.");
    plugin.state = setup::encode_state(&[0x01, 0x02, 0x03, 0xff])?;
    assert_eq!(plugin.state, "AQID/w==");
    assert_eq!(failure(&plugin), "The plug-in is missing or outside the VST3 folders.");
    assert!(setup::encode_state(&vec![0; MAX_VST_STATE_LEN / 4 * 3 + 1]).is_err());
    Ok(())
}

#[test]
fn worker_cannot_load_an_instance() {
    let load = || {
        Embedded::load(&VstPlugin {
            path: "not-an-absolute-path.vst3".into(),
            state: String::new(),
        })
    };
    #[cfg(target_os = "windows")]
    {
        register_ui_thread();
        assert!(matches!(load(), Err(error) if error.contains("isolated take editor")));
    }
    let worker = std::thread::spawn(load);
    let result = worker.join().expect("worker exited cleanly");
    assert!(matches!(result, Err(error) if error.contains("main thread")));
}
