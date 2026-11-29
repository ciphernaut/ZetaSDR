//! A program's bounded input, and the writer that feeds its stdin from it.
use crate::proc;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;
use tokio::sync::Notify;

/// How long the oldest frame of a program's inbox may have waited before the inbox is full:
/// a program that stops reading loses its input after this, while a source that sends a
/// second of the multiplex at once (130 frames of 50 packets at 10 Mbit/s) loses nothing. A
/// bound by frames (64, before) lost a third of such a lump each second.
const INBOX_AGE: Duration = Duration::from_secs(1);
/// The most bytes a program's inbox holds, whatever their age: some seconds of a service.
const INBOX_BYTES: usize = 8 * 1024 * 1024;

/// Which of a service's two programs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Part {
    Picture,
    Sound,
}

impl Part {
    pub(super) fn name(self) -> &'static str {
        match self {
            Part::Picture => "picture",
            Part::Sound => "sound",
        }
    }
}

#[derive(Default)]
struct Queue {
    /// Each frame with when it came.
    frames: VecDeque<(Instant, Arc<[u8]>)>,
    bytes: usize,
    closed: bool,
}

/// A program's input: frames of transport waiting for its stdin, for at most [`INBOX_AGE`]
/// and [`INBOX_BYTES`], so a program that stops reading costs only its own input.
#[derive(Default)]
pub(super) struct Inbox {
    queue: Mutex<Queue>,
    ready: Notify,
}

impl Inbox {
    /// Queues `data`; `false` when a frame was lost. When full, the picture's inbox refuses
    /// it, and the sound's drops its oldest frame: a last resort, since the sound program
    /// keeps up unless it has stopped reading.
    pub(super) fn offer(&self, data: Arc<[u8]>, part: Part) -> bool {
        self.offer_at(data, part, Instant::now())
    }

    /// As [`Inbox::offer`], the frame coming at `now`.
    fn offer_at(&self, data: Arc<[u8]>, part: Part, now: Instant) -> bool {
        let mut queue = proc::lock(&self.queue);
        let full = |q: &Queue| {
            q.bytes + data.len() > INBOX_BYTES
                || q.frames
                    .front()
                    .is_some_and(|(at, _)| now.saturating_duration_since(*at) > INBOX_AGE)
        };
        let room = !full(&queue);
        if !room {
            if part == Part::Picture {
                return false;
            }
            while full(&queue) {
                let Some((_, old)) = queue.frames.pop_front() else {
                    break;
                };
                queue.bytes -= old.len();
            }
        }
        queue.bytes += data.len();
        queue.frames.push_back((now, data));
        drop(queue);
        self.ready.notify_one();
        room
    }

    /// No more input: the writer ends, closing the program's stdin, once the queue is empty.
    pub(super) fn close(&self) {
        proc::lock(&self.queue).closed = true;
        self.ready.notify_one();
    }

    pub(super) async fn next(&self) -> Option<Arc<[u8]>> {
        loop {
            {
                let mut queue = proc::lock(&self.queue);
                if let Some((_, data)) = queue.frames.pop_front() {
                    queue.bytes -= data.len();
                    return Some(data);
                }
                if queue.closed {
                    return None;
                }
            }
            // A permit stored by an `offer` or `close` since the lock was let go is taken here.
            self.ready.notified().await;
        }
    }
}

/// Copies the inbox to the program's stdin, and closes it when the inbox is closed and empty.
pub(super) async fn write_stdin(
    inbox: Arc<Inbox>,
    mut stdin: tokio::process::ChildStdin,
) -> Result<(), String> {
    while let Some(data) = inbox.next().await {
        stdin.write_all(&data).await.map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_full_picture_inbox_refuses_and_a_full_sound_inbox_drops_its_oldest() {
        let frame = |n: u8| -> Arc<[u8]> { Arc::from([n].as_slice()) };
        let picture = Inbox::default();
        let sound = Inbox::default();
        // A second of a lump at once: all of it is held.
        let t0 = Instant::now();
        for n in 0..200u8 {
            assert!(picture.offer_at(frame(n), Part::Picture, t0));
            assert!(sound.offer_at(frame(n), Part::Sound, t0));
        }
        // Its oldest has waited past INBOX_AGE: the program has stopped reading.
        let later = t0 + INBOX_AGE + Duration::from_millis(1);
        assert!(!picture.offer_at(frame(255), Part::Picture, later));
        assert!(!sound.offer_at(frame(255), Part::Sound, later));
        let first = |inbox: &Inbox| proc::lock(&inbox.queue).frames.front().unwrap().1[0];
        let last = |inbox: &Inbox| proc::lock(&inbox.queue).frames.back().unwrap().1[0];
        let len = |inbox: &Inbox| proc::lock(&inbox.queue).frames.len();
        assert_eq!(
            (first(&picture), last(&picture), len(&picture)),
            (0, 199, 200)
        );
        // The sound's lets the frames too old go, and keeps the new one.
        assert_eq!((first(&sound), last(&sound), len(&sound)), (255, 255, 1));
        // And a byte bound, whatever the age.
        let big = Inbox::default();
        let half: Arc<[u8]> = Arc::from(vec![0u8; INBOX_BYTES / 2].as_slice());
        assert!(big.offer_at(half.clone(), Part::Picture, t0));
        assert!(big.offer_at(half.clone(), Part::Picture, t0));
        assert!(!big.offer_at(frame(1), Part::Picture, t0));
    }

    #[tokio::test]
    async fn a_closed_inbox_ends_after_what_it_holds() {
        let inbox = Arc::new(Inbox::default());
        let reader = {
            let inbox = inbox.clone();
            tokio::spawn(async move {
                let mut got = Vec::new();
                while let Some(data) = inbox.next().await {
                    got.push(data[0]);
                }
                got
            })
        };
        inbox.offer(Arc::from([1u8].as_slice()), Part::Sound);
        tokio::time::sleep(Duration::from_millis(20)).await;
        inbox.offer(Arc::from([2u8].as_slice()), Part::Sound);
        inbox.close();
        let got = tokio::time::timeout(Duration::from_secs(2), reader)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(got, [1, 2]);
    }
}
