//! Non-blocking queues for PTY and SSH writers. Bound both the number of small
//! messages and the bytes retained by large pastes or file transfers.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};

pub const PTY_LIMIT: usize = 16 << 20;
pub const LINK_LIMIT: usize = 64 << 20;
const LINK_SLOTS: usize = 8192;
const PTY_SLOTS: usize = 1024;

#[derive(Clone)]
pub struct Sender {
    tx: mpsc::SyncSender<Packet>,
    queued: Arc<AtomicUsize>,
    limit: usize,
}

pub struct Packet {
    data: Vec<u8>,
    queued: Arc<AtomicUsize>,
    charge: usize,
}

impl Packet {
    pub fn bytes(&self) -> &[u8] {
        &self.data
    }

    pub fn into_bytes(mut self) -> Vec<u8> {
        std::mem::take(&mut self.data)
    }
}

impl Drop for Packet {
    fn drop(&mut self) {
        self.queued.fetch_sub(self.charge, Ordering::Relaxed);
    }
}

pub fn channel(limit: usize) -> (Sender, mpsc::Receiver<Packet>) {
    let (tx, rx) = mpsc::sync_channel(if limit == LINK_LIMIT { LINK_SLOTS } else { PTY_SLOTS });
    (Sender { tx, queued: Arc::default(), limit }, rx)
}

impl Sender {
    pub fn queued(&self) -> usize {
        self.queued.load(Ordering::Relaxed)
    }

    pub fn try_send(&self, data: Vec<u8>) -> bool {
        let n = data.capacity();
        // Reserve the bytes atomically across all senders, including on Rust 1.88.
        let mut used = self.queued();
        loop {
            if n > self.limit - used {
                return false;
            }
            match self.queued.compare_exchange_weak(used, used + n, Ordering::Relaxed, Ordering::Relaxed) {
                Ok(_) => break,
                Err(current) => used = current,
            }
        }
        let packet = Packet { data, charge: n, queued: self.queued.clone() };
        self.tx.try_send(packet).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_without_partial_writes() {
        let (tx, rx) = channel(4);
        assert!(tx.try_send(vec![1, 2, 3]));
        assert!(!tx.try_send(vec![4, 5]));
        let packet = rx.recv().unwrap();
        assert_eq!(packet.bytes(), &[1, 2, 3]);
        assert_eq!(packet.into_bytes(), [1, 2, 3]);
        assert_eq!(tx.queued(), 0);
        assert!(tx.try_send(vec![4, 5]));
        drop(rx);
        assert!(!tx.try_send(vec![6]));
        assert_eq!(tx.queued(), 0);
    }

    #[test]
    fn concurrent_senders_share_the_byte_limit() {
        let (tx, rx) = channel(12);
        let start = std::sync::Barrier::new(8);
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    start.wait();
                    tx.try_send(vec![0; 4]);
                });
            }
        });
        assert_eq!(tx.queued(), 12);
        assert_eq!(rx.try_iter().count(), 3);
        assert_eq!(tx.queued(), 0);
    }
}
