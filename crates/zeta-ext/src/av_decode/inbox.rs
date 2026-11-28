//! A program's bounded input, and the writer that feeds its stdin from it.
use crate::proc;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use tokio::io::AsyncWriteExt;
use tokio::sync::Notify;

/// Frames of transport a program's inbox holds.
const INBOX: usize = 64;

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
    frames: VecDeque<Arc<[u8]>>,
    closed: bool,
}

/// A program's input: at most [`INBOX`] frames of transport waiting for its stdin, so a
/// program that stops reading costs only its own input.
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
        let mut queue = proc::lock(&self.queue);
        let room = queue.frames.len() < INBOX;
        if !room {
            if part == Part::Picture {
                return false;
            }
            queue.frames.pop_front();
        }
        queue.frames.push_back(data);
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
                if let Some(data) = queue.frames.pop_front() {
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
        for n in 0..INBOX as u8 {
            assert!(picture.offer(frame(n), Part::Picture));
            assert!(sound.offer(frame(n), Part::Sound));
        }
        assert!(!picture.offer(frame(255), Part::Picture));
        assert!(!sound.offer(frame(255), Part::Sound));
        let first = |inbox: &Inbox| proc::lock(&inbox.queue).frames.front().unwrap()[0];
        let last = |inbox: &Inbox| proc::lock(&inbox.queue).frames.back().unwrap()[0];
        assert_eq!((first(&picture), last(&picture)), (0, INBOX as u8 - 1));
        assert_eq!((first(&sound), last(&sound)), (1, 255));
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
