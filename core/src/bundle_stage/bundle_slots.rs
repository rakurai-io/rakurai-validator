//! Transaction slots for bundle storage, shared by the bundle receive thread and the bundle stage
//! thread without a lock or a copy.
//!
//! The receive thread owns the free slot ids. It writes each decoded transaction straight into a
//! free slot and hands the ids to the bundle stage thread along with the bundle. From then on the
//! bundle stage thread owns those slots, until it removes them, which sends the ids back to the
//! receive thread over a channel.
//!
//! Safety rests on two rules:
//! - A slot is only accessed by the side currently holding its id.
//! - Ids only change sides through a channel (or the scheduler's mutex for bundles held by
//!   bidding), so every write to a slot happens-before the other side's first access to it.

use {
    crate::banking_stage::transaction_scheduler::transaction_state_container::{
        RuntimeTransactionView, TransactionViewState,
    },
    crossbeam_channel::{Receiver, Sender, bounded},
    std::{
        cell::UnsafeCell,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    },
};

struct Slots {
    slots: Box<[UnsafeCell<Option<TransactionViewState>>]>,
    /// Occupied slots on both sides together.
    len: AtomicUsize,
}

// SAFETY: a slot is only accessed by the side holding its id, and ids move between sides through
// synchronizing channels (see the module docs).
unsafe impl Sync for Slots {}

/// One side's handle to the slots. Same methods as the `TransactionViewStateContainer` calls that
/// `BundleStorage` makes.
pub struct BundleSlots {
    slots: Arc<Slots>,
    /// Ids this side may write. Only the receive side (or a single-thread handle) has any.
    free_ids: Vec<usize>,
    /// Receive side: ids the bundle stage side has removed.
    freed_receiver: Option<Receiver<usize>>,
    /// Bundle stage side: where removed ids go back to the receive side.
    freed_sender: Option<Sender<usize>>,
}

impl BundleSlots {
    /// Slots used from one thread only: removed ids go straight back to the free list.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            slots: Arc::new(Slots::with_capacity(capacity)),
            free_ids: (0..capacity).rev().collect(),
            freed_receiver: None,
            freed_sender: None,
        }
    }

    /// Returns the receive side and the bundle stage side of the same slots.
    pub fn split_with_capacity(capacity: usize) -> (Self, Self) {
        let slots = Arc::new(Slots::with_capacity(capacity));
        // There are never more freed ids in flight than slots, so sends never block.
        let (freed_sender, freed_receiver) = bounded(capacity);
        let receive_side = Self {
            slots: slots.clone(),
            free_ids: (0..capacity).rev().collect(),
            freed_receiver: Some(freed_receiver),
            freed_sender: None,
        };
        let stage_side = Self {
            slots,
            free_ids: Vec::new(),
            freed_receiver: None,
            freed_sender: Some(freed_sender),
        };
        (receive_side, stage_side)
    }

    /// Writes `state` into a free slot and returns its id, or `None` when all slots are in use.
    pub fn try_insert_map_only(&mut self, state: TransactionViewState) -> Option<usize> {
        if self.free_ids.is_empty()
            && let Some(freed_receiver) = &self.freed_receiver
        {
            self.free_ids.extend(freed_receiver.try_iter());
        }
        let id = self.free_ids.pop()?;
        let slot = self.slot_mut(id);
        debug_assert!(slot.is_none(), "free slot {id} is occupied");
        *slot = Some(state);
        self.slots.len.fetch_add(1, Ordering::Relaxed);
        Some(id)
    }

    pub fn get_mut_transaction_state(&mut self, id: usize) -> Option<&mut TransactionViewState> {
        self.slot_mut(id).as_mut()
    }

    pub fn get_transaction(&self, id: usize) -> Option<&RuntimeTransactionView> {
        self.slot(id).as_ref().map(|state| state.transaction())
    }

    /// Empties the slot and frees its id. Ids that are already empty are ignored.
    pub fn remove_by_id(&mut self, id: usize) {
        if self.slot_mut(id).take().is_none() {
            return;
        }
        match &self.freed_sender {
            // The receive side is gone only at shutdown; the id is not needed then.
            Some(freed_sender) => {
                let _ = freed_sender.send(id);
            }
            None => self.free_ids.push(id),
        }
        // Only after the id is free again, so a capacity check passing on `buffer_size` always
        // finds enough free ids.
        self.slots.len.fetch_sub(1, Ordering::Relaxed);
    }

    /// Occupied slots on both sides together.
    pub fn buffer_size(&self) -> usize {
        self.slots.len.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.buffer_size() == 0
    }

    fn slot(&self, id: usize) -> &Option<TransactionViewState> {
        // SAFETY: the caller holds `id` (module docs), so the other side does not access it.
        unsafe { &*self.slots.slots[id].get() }
    }

    fn slot_mut(&mut self, id: usize) -> &mut Option<TransactionViewState> {
        // SAFETY: as in `slot`; `&mut self` rules out another borrow through this handle.
        unsafe { &mut *self.slots.slots[id].get() }
    }
}

impl Slots {
    fn with_capacity(capacity: usize) -> Self {
        Self {
            slots: (0..capacity).map(|_| UnsafeCell::new(None)).collect(),
            len: AtomicUsize::new(0),
        }
    }
}
