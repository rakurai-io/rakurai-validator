use {
    solana_clock::Slot,
    solana_pubkey::Pubkey,
    solana_runtime::bank::BankId,
    std::sync::{Arc, RwLock},
};

pub trait SlotStatusNotifierInterface {
    /// Notified when a slot is optimistically confirmed
    fn notify_slot_confirmed(&self, slot: Slot, parent: Option<Slot>, bank_id: BankId);

    /// Notified when a slot is marked frozen.
    fn notify_slot_processed(&self, slot: Slot, parent: Option<Slot>, bank_id: BankId);

    /// Notified when a slot is rooted.
    fn notify_slot_rooted(&self, slot: Slot, parent: Option<Slot>, bank_id: BankId);

    /// Notified when the first shred is received for a slot.
    fn notify_first_shred_received(&self, slot: Slot);

    /// Notified when the slot is completed.
    fn notify_completed(&self, slot: Slot);

    /// Notified when the slot has bank created.
    fn notify_created_bank(&self, slot: Slot, parent: Slot, bank_id: BankId);

    /// Notified when a concrete bank is marked dead. A replacement bank at the same slot
    /// may still be replayed successfully.
    fn notify_dead_bank(&self, slot: Slot, parent: Slot, bank_id: BankId, error: String);

    /// Notified with the scheduled leader for a slot when its bank is created.
    /// Emitted before account/transaction updates for that bank.
    /// `my_leader_slot` must be computed from the live validator identity.
    fn notify_slot_leader(&self, slot: Slot, leader_pubkey: &Pubkey, my_leader_slot: bool) {
        let _ = (slot, leader_pubkey, my_leader_slot);
    }
}

pub type SlotStatusNotifier = Arc<RwLock<dyn SlotStatusNotifierInterface + Sync + Send>>;
