use super::*;
use rtrb::RingBuffer;

struct Tone(usize);

impl Decoder for Tone {
    fn next(&mut self, pcm: &mut Vec<f32>) -> bool {
        let count = self.0.min(BLOCK + 13);
        for _ in 0..count {
            let value = self.0 as f32 / 2048.;
            pcm.extend([value, -value]);
            self.0 -= 1;
        }
        count != 0
    }

    fn seek(&mut self, frame: u64) -> bool {
        self.0 = 2048 - frame as usize;
        true
    }
}

#[test]
fn seek_and_partial_writes_preserve_stereo_and_drain_the_last_frames() {
    let (client, mut server) = UnixStream::pair().unwrap();
    client.set_read_timeout(Some(TIMEOUT)).unwrap();
    server.set_read_timeout(Some(TIMEOUT)).unwrap();
    let (mut producer, mut consumer) = RingBuffer::new(173);
    let output = thread::spawn(move || {
        let mut serial = [0; 8];
        server.read_exact(&mut serial).unwrap();
        assert_eq!(u64::from_le_bytes(serial), 17);
        server.write_all(&48_000_u32.to_le_bytes()).unwrap();
        let state = Shared::new(Request::preview(0, None));
        receive(&mut server, &state, &mut producer).unwrap();
    });
    let player = thread::spawn(move || {
        let state = Shared::new(Request::preview(23, None));
        exchange(&mut &client, 17, &mut Tone(0), &state)
            .unwrap()
            .unwrap();
        assert_eq!(state.transport().position, 2048);
    });
    let mut frames = Vec::new();
    while !output.is_finished() {
        while let Ok(frame) = consumer.pop() {
            frames.push(frame);
        }
        thread::sleep(Duration::from_millis(1));
    }
    output.join().unwrap();
    player.join().unwrap();
    assert_eq!(frames.len(), 2025);
    for (i, frame) in frames.into_iter().enumerate() {
        let value = (2025 - i) as f32 / 2048.;
        assert_eq!(frame, [value, -value]);
    }
}

#[test]
fn switching_players_silences_a_pending_loop_and_leaves_the_socket_aligned() {
    let (client, mut server) = UnixStream::pair().unwrap();
    client.set_read_timeout(Some(TIMEOUT)).unwrap();
    server.set_read_timeout(Some(TIMEOUT)).unwrap();
    let playing = Arc::new(Shared::new(Request::preview(0, None)));
    let mut grant = Grant {
        serial: 1,
        playing: Some(playing.clone()),
    };
    grant.select(2);
    assert!(playing.stop.load(Ordering::Acquire));
    let output = thread::spawn(move || {
        let (mut producer, consumer) = RingBuffer::new(32);
        let mut serial = [0; 8];
        server.read_exact(&mut serial).unwrap();
        server.write_all(&48_000_u32.to_le_bytes()).unwrap();
        receive(&mut server, &playing, &mut producer).unwrap();
        assert_eq!(consumer.slots(), 0);
        server.read_exact(&mut serial).unwrap();
        assert_eq!(u64::from_le_bytes(serial), 2);
        server.write_all(&FAILED.to_le_bytes()).unwrap();
    });
    let state = Shared::new(Request::preview(1, Some(1..10)));
    exchange(&mut &client, 1, &mut Tone(0), &state)
        .unwrap()
        .unwrap();
    assert!(
        exchange(&mut &client, 2, &mut Tone(0), &state)
            .unwrap()
            .is_err()
    );
    output.join().unwrap();
}

#[test]
fn malformed_audio_never_reaches_the_device() {
    for header in [BLOCK as u32 + 1, 1] {
        let (mut client, mut server) = UnixStream::pair().unwrap();
        let (mut producer, consumer) = RingBuffer::new(32);
        client.write_all(&header.to_le_bytes()).unwrap();
        client.write_all(&f32::NAN.to_le_bytes()).unwrap();
        client.write_all(&0f32.to_le_bytes()).unwrap();
        client.shutdown(Shutdown::Write).unwrap();
        let state = Shared::new(Request::preview(0, None));
        let err = receive(&mut server, &state, &mut producer).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert_eq!(consumer.slots(), 0);
    }
}
