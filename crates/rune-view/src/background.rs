//! Work off the UI thread. With the `threads` feature, threads of the viewer's own; without it
//! (the browser build, which has no threads) Rune's task queue, which runs the work on the page's
//! thread after the current event, between frames.

/// Runs `work` off the UI thread; `name` names the thread.
pub fn spawn(name: &str, work: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
    #[cfg(feature = "threads")]
    return std::thread::Builder::new().name(name.into()).spawn(work).map(drop);
    #[cfg(not(feature = "threads"))]
    rune::task::spawn(name, work)
}

/// [`spawn`] after `delay`.
pub fn spawn_after(name: &str, delay: std::time::Duration, work: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
    #[cfg(feature = "threads")]
    return spawn(name, move || {
        std::thread::sleep(delay);
        work();
    });
    #[cfg(not(feature = "threads"))]
    rune::task::spawn_after(name, delay, work)
}

/// Jobs taken one at a time off the UI thread, until `each` returns false or the lane is dropped:
/// a thread of its own with `threads`, else tasks in Rune's queue. `Lane::new` takes every job in
/// order; `Lane::latest` only the newest of those waiting (a preview of what's being typed).
pub struct Lane<T> {
    #[cfg(feature = "threads")]
    tx: std::sync::mpsc::Sender<T>,
    #[cfg(not(feature = "threads"))]
    queue: std::sync::Arc<Queue<T>>,
}

#[cfg(not(feature = "threads"))]
struct Queue<T> {
    name: String,
    latest: bool,
    state: std::sync::Mutex<(std::collections::VecDeque<T>, bool)>,
    each: std::sync::Mutex<Box<dyn FnMut(T) -> bool + Send>>,
}

impl<T: Send + 'static> Lane<T> {
    pub fn new(name: &str, each: impl FnMut(T) -> bool + Send + 'static) -> std::io::Result<Lane<T>> {
        Self::start(name, false, each)
    }

    pub fn latest(name: &str, each: impl FnMut(T) -> bool + Send + 'static) -> std::io::Result<Lane<T>> {
        Self::start(name, true, each)
    }

    fn start(name: &str, latest: bool, each: impl FnMut(T) -> bool + Send + 'static) -> std::io::Result<Lane<T>> {
        #[cfg(feature = "threads")]
        {
            let (tx, rx) = std::sync::mpsc::channel::<T>();
            let mut each = each;
            spawn(name, move || {
                while let Ok(mut job) = rx.recv() {
                    if latest {
                        while let Ok(newer) = rx.try_recv() {
                            job = newer;
                        }
                    }
                    if !each(job) {
                        break;
                    }
                }
            })?;
            Ok(Lane { tx })
        }
        #[cfg(not(feature = "threads"))]
        Ok(Lane {
            queue: std::sync::Arc::new(Queue {
                name: name.into(),
                latest,
                state: std::sync::Mutex::new((std::collections::VecDeque::new(), true)),
                each: std::sync::Mutex::new(Box::new(each)),
            }),
        })
    }

    pub fn send(&self, job: T) {
        #[cfg(feature = "threads")]
        let _ = self.tx.send(job);
        #[cfg(not(feature = "threads"))]
        {
            let q = &self.queue;
            let mut st = q.state.lock().unwrap();
            if !st.1 {
                return;
            }
            if q.latest {
                st.0.clear();
            }
            st.0.push_back(job);
            drop(st);
            let q = q.clone();
            let _ = rune::task::spawn(&self.queue.name, move || {
                // One job a task; a task finding none left (a newer one replaced it) does nothing.
                let job = q.state.lock().unwrap().0.pop_front();
                if let Some(job) = job
                    && !(q.each.lock().unwrap())(job)
                {
                    let mut st = q.state.lock().unwrap();
                    st.1 = false;
                    st.0.clear();
                }
            });
        }
    }
}

/// The page renderer: a pool of threads of its own with `threads`; without, its tiles drawn one
/// a task in Rune's queue, so frames and input get their turn between tiles.
pub fn page_renderer(budget: usize) -> reader_core::PageRenderer {
    let renderer = reader_core::PageRenderer::new(0, budget);
    #[cfg(not(feature = "threads"))]
    renderer.set_spawner(|work| {
        let _ = rune::task::spawn("page-render", work);
    });
    renderer
}