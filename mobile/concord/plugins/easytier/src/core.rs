//! Concord as one instance sees it: the callbacks, gated so that none runs after the instance has
//! stopped, and the waiters those callbacks' [`abi::AGAIN`] leave behind.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Waker};

use concord_easytier_abi as abi;
use tokio::sync::{Notify, oneshot};

#[allow(clippy::disallowed_methods, reason = "poisoning is recovered here")]
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

const CLOSED_BIT: usize = 1 << (usize::BITS - 1);

#[derive(Default)]
struct Gate {
    state: AtomicUsize,
    idle: Mutex<()>,
    drained: Condvar,
}

struct Pass<'a>(&'a Gate);

impl Gate {
    fn enter(&self) -> Option<Pass<'_>> {
        let before = self.state.fetch_add(1, Ordering::AcqRel);
        let pass = Pass(self);
        (before & CLOSED_BIT == 0).then_some(pass)
    }

    fn close(&self) {
        self.state.fetch_or(CLOSED_BIT, Ordering::AcqRel);
        let mut guard = lock(&self.idle);
        while self.state.load(Ordering::Acquire) != CLOSED_BIT {
            guard = self
                .drained
                .wait(guard)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

impl Drop for Pass<'_> {
    fn drop(&mut self) {
        if self.0.state.fetch_sub(1, Ordering::AcqRel) == CLOSED_BIT | 1 {
            drop(lock(&self.0.idle));
            self.0.drained.notify_all();
        }
    }
}

/// Who waits for one direction of a handle: a stream's single poller, and any number of tasks
/// sharing a socket.
#[derive(Default)]
pub(crate) struct Direction {
    poller: Mutex<Option<Waker>>,
    pub(crate) sharers: Notify,
}

impl Direction {
    pub(crate) fn register(&self, cx: &Context<'_>) {
        let mut poller = lock(&self.poller);
        match poller.as_mut() {
            Some(waker) => waker.clone_from(cx.waker()),
            None => *poller = Some(cx.waker().clone()),
        }
    }

    fn wake(&self) {
        let poller = lock(&self.poller).take();
        if let Some(waker) = poller {
            waker.wake();
        }
        self.sharers.notify_waiters();
    }
}

#[derive(Default)]
pub(crate) struct Slot {
    pub(crate) read: Direction,
    pub(crate) write: Direction,
}

type Answer = Result<String, String>;

pub(crate) struct Core {
    id: i64,
    callbacks: abi::Callbacks,
    gate: Gate,
    slots: Mutex<HashMap<i64, Arc<Slot>>>,
    lookups: Mutex<HashMap<i64, oneshot::Sender<Answer>>>,
    next_lookup: AtomicI64,
    pub(crate) packets_ready: Notify,
}

// SAFETY: `Callbacks` is plain function pointers and a `user` pointer the ABI allows to be passed
// back from any thread.
unsafe impl Send for Core {}
// SAFETY: as above.
unsafe impl Sync for Core {}

impl Core {
    pub(crate) fn new(id: i64, callbacks: abi::Callbacks) -> Arc<Core> {
        Arc::new(Core {
            id,
            callbacks,
            gate: Gate::default(),
            slots: Mutex::default(),
            lookups: Mutex::default(),
            next_lookup: AtomicI64::new(1),
            packets_ready: Notify::new(),
        })
    }

    pub(crate) fn id(&self) -> i64 {
        self.id
    }

    /// Returns once no callback is running; none starts afterwards.
    pub(crate) fn close(&self) {
        self.gate.close();
    }

    pub(crate) fn ready(&self, handle: i64, direction: i32) {
        if handle == abi::PACKETS {
            self.packets_ready.notify_waiters();
            return;
        }
        let Some(slot) = lock(&self.slots).get(&handle).cloned() else {
            return;
        };
        if direction & abi::READ != 0 {
            slot.read.wake();
        }
        if direction & abi::WRITE != 0 {
            slot.write.wake();
        }
    }

    pub(crate) fn answer(&self, request: i64, answer: Answer) {
        let waiting = lock(&self.lookups).remove(&request);
        if let Some(waiting) = waiting {
            let _ = waiting.send(answer);
        }
    }

    pub(crate) fn open(
        self: &Arc<Self>,
        kind: i32,
        addr: SocketAddr,
    ) -> Option<(Handle, SocketAddr)> {
        let _pass = self.gate.enter()?;
        let asked = abi::Addr::new(addr);
        let mut local = abi::Addr::default();
        let c = &self.callbacks;
        // SAFETY: both addresses outlive the call, and the gate holds `user` valid.
        let id = unsafe { (c.open)(c.user, kind, &raw const asked, &raw mut local) };
        (id > 0).then(|| (self.adopt(id), local.get().unwrap_or(addr)))
    }

    fn adopt(self: &Arc<Self>, id: i64) -> Handle {
        let slot = Arc::new(Slot::default());
        lock(&self.slots).insert(id, slot.clone());
        Handle {
            core: self.clone(),
            id,
            slot,
        }
    }

    pub(crate) fn local_addr_for(&self, dest: SocketAddr) -> Option<SocketAddr> {
        let _pass = self.gate.enter()?;
        let dest = abi::Addr::new(dest);
        let mut local = abi::Addr::default();
        let c = &self.callbacks;
        // SAFETY: as in `open`.
        let code = unsafe { (c.local_addr_for)(c.user, &raw const dest, &raw mut local) };
        if code == abi::OK { local.get() } else { None }
    }

    pub(crate) async fn lookup(&self, kind: i32, name: &str) -> Answer {
        struct Pending<'a>(&'a Core, i64);
        impl Drop for Pending<'_> {
            fn drop(&mut self) {
                let unanswered = lock(&self.0.lookups).remove(&self.1).is_some();
                if unanswered && let Some(_pass) = self.0.gate.enter() {
                    let c = &self.0.callbacks;
                    // SAFETY: the gate holds `user` valid.
                    unsafe { (c.dns_cancel)(c.user, self.1) };
                }
            }
        }

        let request = self.next_lookup.fetch_add(1, Ordering::Relaxed);
        let (sender, answer) = oneshot::channel();
        lock(&self.lookups).insert(request, sender);
        let pending = Pending(self, request);
        let code = {
            let Some(_pass) = self.gate.enter() else {
                return Err("the instance has stopped".into());
            };
            let c = &self.callbacks;
            // SAFETY: `name` outlives the call, and the gate holds `user` valid.
            unsafe { (c.dns)(c.user, request, kind, name.as_ptr(), name.len()) }
        };
        if code != abi::OK {
            lock(&self.lookups).remove(&request);
            return Err(format!("the lookup of {name} could not start"));
        }
        let answer = answer
            .await
            .unwrap_or_else(|_| Err("the instance has stopped".into()));
        drop(pending);
        answer
    }

    pub(crate) fn packets(&self, packets: &[&[u8]]) -> i64 {
        let Some(_pass) = self.gate.enter() else {
            return abi::CLOSED;
        };
        let pointers: Vec<*const u8> = packets.iter().map(|p| p.as_ptr()).collect();
        let lens: Vec<usize> = packets.iter().map(|p| p.len()).collect();
        let c = &self.callbacks;
        // SAFETY: both arrays hold `packets.len()` entries describing slices that outlive the call.
        unsafe { (c.packets)(c.user, pointers.as_ptr(), lens.as_ptr(), packets.len()) }
    }

    pub(crate) fn event(&self, kind: i32, data: &[u8]) {
        let Some(_pass) = self.gate.enter() else {
            return;
        };
        let c = &self.callbacks;
        // SAFETY: `data` outlives the call, and the gate holds `user` valid.
        unsafe { (c.event)(c.user, kind, data.as_ptr(), data.len()) };
    }
}

/// One socket, listener or connection Concord holds for the instance, released on drop.
pub(crate) struct Handle {
    core: Arc<Core>,
    id: i64,
    pub(crate) slot: Arc<Slot>,
}

impl Handle {
    pub(crate) fn connected(&self) -> Result<(SocketAddr, SocketAddr), i64> {
        let Some(_pass) = self.core.gate.enter() else {
            return Err(abi::CLOSED);
        };
        let (mut local, mut peer) = (abi::Addr::default(), abi::Addr::default());
        let c = &self.core.callbacks;
        // SAFETY: both addresses outlive the call, and the gate holds `user` valid.
        let code = unsafe { (c.connected)(c.user, self.id, &raw mut local, &raw mut peer) };
        match (code, local.get(), peer.get()) {
            (abi::OK, Some(local), Some(peer)) => Ok((local, peer)),
            (abi::OK, ..) => Err(abi::FAILED),
            (code, ..) => Err(code),
        }
    }

    pub(crate) fn accept(&self) -> Result<(Handle, SocketAddr, SocketAddr), i64> {
        let Some(_pass) = self.core.gate.enter() else {
            return Err(abi::CLOSED);
        };
        let (mut local, mut peer) = (abi::Addr::default(), abi::Addr::default());
        let c = &self.core.callbacks;
        // SAFETY: as in `connected`.
        let child = unsafe { (c.accept)(c.user, self.id, &raw mut local, &raw mut peer) };
        if child <= 0 {
            return Err(child);
        }
        let child = self.core.adopt(child);
        match (local.get(), peer.get()) {
            (Some(local), Some(peer)) => Ok((child, local, peer)),
            _ => Err(abi::FAILED),
        }
    }

    pub(crate) fn read(&self, buf: *mut u8, cap: usize, from: &mut abi::Addr) -> i64 {
        let Some(_pass) = self.core.gate.enter() else {
            return abi::CLOSED;
        };
        let c = &self.core.callbacks;
        // SAFETY: every caller passes a buffer it owns and its length.
        let n = unsafe { (c.read)(c.user, self.id, buf, cap, from) };
        match usize::try_from(n) {
            Ok(len) if len > cap => abi::FAILED,
            _ => n,
        }
    }

    pub(crate) fn write(&self, data: &[u8], to: &abi::Addr) -> i64 {
        let Some(_pass) = self.core.gate.enter() else {
            return abi::CLOSED;
        };
        let c = &self.core.callbacks;
        // SAFETY: `data` and `to` outlive the call, and the gate holds `user` valid.
        let n = unsafe { (c.write)(c.user, self.id, data.as_ptr(), data.len(), to) };
        match usize::try_from(n) {
            Ok(len) if len > data.len() => abi::FAILED,
            _ => n,
        }
    }

    pub(crate) fn flush(&self) -> i64 {
        let Some(_pass) = self.core.gate.enter() else {
            return abi::CLOSED;
        };
        let c = &self.core.callbacks;
        // SAFETY: the gate holds `user` valid.
        unsafe { (c.flush)(c.user, self.id) }
    }

    pub(crate) fn shutdown(&self) -> i64 {
        let Some(_pass) = self.core.gate.enter() else {
            return abi::CLOSED;
        };
        let c = &self.core.callbacks;
        // SAFETY: the gate holds `user` valid.
        unsafe { (c.shutdown)(c.user, self.id) }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        lock(&self.core.slots).remove(&self.id);
        let Some(_pass) = self.core.gate.enter() else {
            return;
        };
        let c = &self.core.callbacks;
        // SAFETY: the gate holds `user` valid.
        unsafe { (c.release)(c.user, self.id) };
    }
}
