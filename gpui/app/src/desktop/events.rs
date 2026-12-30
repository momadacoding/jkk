//! 从别的线程、系统回调里把事情送进界面线程。

use std::collections::VecDeque;
use std::future::poll_fn;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::task::{Poll, Waker};

use super::Event;

#[derive(Default)]
struct Queue {
    events: VecDeque<Event>,
    waker: Option<Waker>,
}

fn lock(queue: &Mutex<Queue>) -> MutexGuard<'_, Queue> {
    queue.lock().unwrap_or_else(|e| e.into_inner())
}

/// 收的那头没了之后，再送什么都不算数。
#[derive(Clone)]
pub struct Sender(Weak<Mutex<Queue>>);

pub struct Receiver(Arc<Mutex<Queue>>);

pub fn channel() -> (Sender, Receiver) {
    let queue = Arc::new(Mutex::new(Queue::default()));
    (Sender(Arc::downgrade(&queue)), Receiver(queue))
}

#[cfg_attr(not(windows), allow(dead_code))]
impl Sender {
    pub fn send(&self, event: Event) {
        let Some(queue) = self.0.upgrade() else {
            return;
        };
        let waker = {
            let mut queue = lock(&queue);
            queue.events.push_back(event);
            queue.waker.take()
        };
        // 出了锁再叫醒：可能当场就来取
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

impl Receiver {
    #[cfg(all(test, windows))]
    pub fn try_next(&mut self) -> Option<Event> {
        lock(&self.0).events.pop_front()
    }

    pub async fn next(&mut self) -> Option<Event> {
        poll_fn(|cx| {
            let mut queue = lock(&self.0);
            match queue.events.pop_front() {
                Some(event) => Poll::Ready(Some(event)),
                None => {
                    queue.waker = Some(cx.waker().clone());
                    Poll::Pending
                }
            }
        })
        .await
    }
}
