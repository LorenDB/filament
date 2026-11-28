use crate::{PlatformDispatcher, TaskLabel};
use async_task::Runnable;
use std::{
    cmp::Reverse,
    collections::BinaryHeap,
    sync::{Arc, Condvar, Mutex},
    thread,
    time::{Duration, Instant},
};

struct ScheduledTimer {
    deadline: Instant,
    seq: u64,
    runnable: Runnable,
}

impl PartialEq for ScheduledTimer {
    fn eq(&self, other: &Self) -> bool {
        self.deadline == other.deadline && self.seq == other.seq
    }
}

impl Eq for ScheduledTimer {}

impl PartialOrd for ScheduledTimer {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for ScheduledTimer {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.deadline
            .cmp(&other.deadline)
            .then_with(|| self.seq.cmp(&other.seq))
    }
}

struct TimerQueue {
    heap: Mutex<(BinaryHeap<Reverse<ScheduledTimer>>, u64)>,
    cv: Condvar,
}

pub(crate) struct AndroidDispatcher {
    main_sender: flume::Sender<super::AndroidEvent>,
    background_sender: flume::Sender<Runnable>,
    timer_queue: Arc<TimerQueue>,
    _threads: Vec<thread::JoinHandle<()>>,
    main_thread_id: thread::ThreadId,
}

impl AndroidDispatcher {
    pub fn new(main_sender: flume::Sender<super::AndroidEvent>) -> Self {
        let (background_sender, background_receiver) = flume::unbounded::<Runnable>();
        let thread_count = std::thread::available_parallelism()
            .map(|n| n.get().clamp(2, 6))
            .unwrap_or(2);

        let mut threads = (0..thread_count)
            .map(|i| {
                let receiver = background_receiver.clone();
                thread::Builder::new()
                    .name(format!("gpui-bg-{i}"))
                    .spawn(move || {
                        for runnable in receiver {
                            runnable.run();
                        }
                    })
                    .expect("failed to spawn GPUI background worker")
            })
            .collect::<Vec<_>>();

        let timer_queue = Arc::new(TimerQueue {
            heap: Mutex::new((BinaryHeap::new(), 0)),
            cv: Condvar::new(),
        });

        let timer_queue_bg = Arc::clone(&timer_queue);
        let timer_thread = thread::Builder::new()
            .name("gpui-timer".to_owned())
            .spawn(move || loop {
                let runnable = {
                    let mut guard = timer_queue_bg.heap.lock().unwrap();
                    loop {
                        let now = Instant::now();
                        if let Some(Reverse(next)) = guard.0.peek() {
                            if next.deadline <= now {
                                let Reverse(item) = guard.0.pop().unwrap();
                                break item.runnable;
                            }
                            let wait = next.deadline.saturating_duration_since(now);
                            let (new_guard, _) = timer_queue_bg.cv.wait_timeout(guard, wait).unwrap();
                            guard = new_guard;
                        } else {
                            guard = timer_queue_bg.cv.wait(guard).unwrap();
                        }
                    }
                };
                runnable.run();
            })
            .expect("failed to spawn GPUI timer thread");

        threads.push(timer_thread);

        Self {
            main_sender,
            background_sender,
            timer_queue,
            _threads: threads,
            main_thread_id: thread::current().id(),
        }
    }
}

impl PlatformDispatcher for AndroidDispatcher {
    fn is_main_thread(&self) -> bool {
        thread::current().id() == self.main_thread_id
    }

    fn dispatch(&self, runnable: Runnable, _: Option<TaskLabel>) {
        let _ = self.background_sender.send(runnable);
    }

    fn dispatch_on_main_thread(&self, runnable: Runnable) {
        if let Err(err) = self
            .main_sender
            .send(super::AndroidEvent::Runnable(runnable))
        {
            if let super::AndroidEvent::Runnable(runnable) = err.into_inner() {
                std::mem::forget(runnable);
            }
        }
    }

    fn dispatch_after(&self, duration: Duration, runnable: Runnable) {
        let deadline = Instant::now() + duration;
        let mut guard = self.timer_queue.heap.lock().unwrap();
        let seq = guard.1;
        guard.1 = guard.1.wrapping_add(1);
        guard.0.push(Reverse(ScheduledTimer {
            deadline,
            seq,
            runnable,
        }));
        self.timer_queue.cv.notify_one();
    }
}
