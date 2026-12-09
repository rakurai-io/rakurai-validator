use {
    crate::{
        banking_stage::{
            house_keeper::get_serialized_packet_for_logging,
            scheduler_update_notifier::P2cUpdateSender,
        },
        banking_trace::{ActiveTracer, ChannelLabel, TimedTracedEvent, TracedEvent},
        packet_bundle::PacketBundle,
    },
    agave_banking_stage_ingress_types::{BankingPacketBatch, BankingPacketReceiver},
    crossbeam_channel::{Receiver, SendError, Sender, TrySendError, bounded},
    jito_protos::proto::bam_types::AtomicTxnBatch,
    solana_perf::packet::PacketBatch,
    solana_streamer::{evicting_sender::EvictingSender, streamer::ChannelSend},
    solana_transaction::versioned::VersionedTransaction,
    std::{
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        time::SystemTime,
    },
};

/// Capacity of the vote channel between sigverify and the banking-stage.
/// Sized to fit all votes from a reasonably sized cluster for 1 slot, + margin.
pub(crate) const VOTE_CHANNEL_CAPACITY: usize = 1024 * 8;

/// Capacity of the non-vote (transaction) channel between sigverify and the banking-stage.
/// Larger than the vote channel to absorb bursty TPU load.
pub(crate) const NON_VOTE_CHANNEL_CAPACITY: usize = 1024 * 16;

pub type BamBundle = Arc<AtomicTxnBatch>;
pub type BundleBatch = Arc<PacketBundle>;
pub type BundlePacketBatch = Arc<(PacketBatch, String)>;

/// A small grouping struct to temporarily hold banking packet channel senders and receivers with
/// different source labels for the banking stage setup.
pub struct Channels {
    pub non_vote_sender: BankingPacketSender,
    pub non_vote_receiver: BankingPacketReceiver,
    pub tpu_vote_sender: BankingPacketSender,
    pub tpu_vote_receiver: BankingPacketReceiver,
    pub gossip_vote_sender: BankingPacketSender,
    pub gossip_vote_receiver: BankingPacketReceiver,
}

impl Channels {
    /// Creates channels with banking trace disabled. Use
    /// `BankingTracer::create_channels()` to get channels that also record to the banking trace.
    pub fn new() -> Self {
        Self::new_with_tracer(None)
    }

    pub(crate) fn new_with_tracer(active_tracer: Option<ActiveTracer>) -> Self {
        let (non_vote_sender, non_vote_receiver) = traced_channel(
            ChannelLabel::NonVote,
            NON_VOTE_CHANNEL_CAPACITY,
            active_tracer.clone(),
        );
        let (tpu_vote_sender, tpu_vote_receiver) = traced_channel(
            ChannelLabel::TpuVote,
            VOTE_CHANNEL_CAPACITY,
            active_tracer.clone(),
        );
        let (gossip_vote_sender, gossip_vote_receiver) = traced_channel(
            ChannelLabel::GossipVote,
            VOTE_CHANNEL_CAPACITY,
            active_tracer,
        );
        Self {
            non_vote_sender,
            non_vote_receiver,
            tpu_vote_sender,
            tpu_vote_receiver,
            gossip_vote_sender,
            gossip_vote_receiver,
        }
    }
}

impl Default for Channels {
    fn default() -> Self {
        Self::new()
    }
}

pub fn channel_for_test() -> (BankingPacketSender, Receiver<BankingPacketBatch>) {
    traced_channel(ChannelLabel::Dummy, VOTE_CHANNEL_CAPACITY, None)
}

pub(crate) fn traced_channel(
    label: ChannelLabel,
    capacity: usize,
    active_tracer: Option<ActiveTracer>,
) -> (BankingPacketSender, Receiver<BankingPacketBatch>) {
    let (sender, receiver) = bounded(capacity);
    let sender = EvictingSender::new(sender, receiver.clone());
    (
        BankingPacketSender {
            label,
            sender,
            active_tracer,
        },
        receiver,
    )
}

/// Sender of banking packet batches, which evicts the oldest batch when the channel is full.
///
/// When created through `BankingTracer`, every sent batch is also recorded to the banking trace.
#[derive(Clone)]
pub struct BankingPacketSender {
    label: ChannelLabel,
    sender: EvictingSender<BankingPacketBatch>,
    active_tracer: Option<ActiveTracer>,
}

impl BankingPacketSender {
    fn trace(&self, on_trace: impl FnOnce() -> TracedEvent) {
        if let Some(ActiveTracer { trace_sender, exit }) = &self.active_tracer
            && !exit.load(Ordering::Relaxed)
        {
            // Ignore errors in sending to tracer - it is a non-critical component.
            let _ = trace_sender.try_send(TimedTracedEvent(SystemTime::now(), on_trace()));
        }
    }

    /// Send a batch on the channel. This may evict an existing batch to make
    /// room; in that case `Ok(n)` is returned where `n` is the number of
    /// evicted packets. On channel disconnect returns `Err(SendError)`.
    pub fn send(
        &self,
        batch: BankingPacketBatch,
        input_tx_signature_sender: &Option<(Sender<String>, Arc<AtomicBool>)>,
        p2c_update: &Option<P2cUpdateSender>,
    ) -> Result<usize, SendError<BankingPacketBatch>> {
        self.trace(|| TracedEvent::PacketBatch(self.label, BankingPacketBatch::clone(&batch)));

        // See tx_io_check_readme.md for details on tx_in_signature reporting.
        for packet in batch.iter() {
            if let Some(Ok(versioned_transaction)) = packet
                .data(..)
                .map(bincode::deserialize::<VersionedTransaction>)
            {
                if let Some(signature) = versioned_transaction.signatures.first() {
                    // Send to input_tx_signature if configured.
                    if let Some((input_tx_signature_sender, exit)) = input_tx_signature_sender
                        && !exit.load(Ordering::Relaxed)
                    {
                        let _ = input_tx_signature_sender.try_send(signature.to_string());
                    }
                    // Send to P2C independently (packet + txn Signature; proof/hash added later).
                    if let Some(p2c) = p2c_update {
                        let forward_state = p2c.gates.tpu.load(Ordering::Relaxed);
                        if forward_state || p2c.gates.tpu_leader.load(Ordering::Relaxed) {
                            let _ = p2c.sender.try_send((packet.clone(), *signature, forward_state));
                        }
                    }
                }
            } else if let Some((input_tx_signature_sender, exit)) = input_tx_signature_sender
                && !exit.load(Ordering::Relaxed)
            {
                // Only send logging data if input_tx_signature is configured.
                let _ =
                    input_tx_signature_sender.try_send(get_serialized_packet_for_logging(&packet));
            }
        }

        if let Some((_, exit)) = input_tx_signature_sender
            && exit.load(Ordering::Relaxed)
        {
            return Err(SendError(batch));
        }

        match self.sender.try_send(batch) {
            Ok(()) => Ok(0),
            Err(TrySendError::Full(b)) => Ok(b.len()),
            Err(TrySendError::Disconnected(b)) => Err(SendError(b)),
        }
    }

    /// Records a bundle to the banking trace (no-op when tracing is disabled).
    pub fn send_bundle(
        &self,
        bundle: BundlePacketBatch,
    ) -> Result<(), SendError<BundlePacketBatch>> {
        self.trace(|| TracedEvent::Bundles(BundlePacketBatch::clone(&bundle)));
        Ok(())
    }

    /// Records a BAM batch to the banking trace (no-op when tracing is disabled).
    pub fn send_bam_batch(&self, batch: BamBundle) -> Result<(), SendError<BamBundle>> {
        self.trace(|| TracedEvent::BamBatch(BamBundle::clone(&batch)));
        Ok(())
    }

    pub fn len(&self) -> usize {
        self.sender.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use {
        super::*, agave_banking_stage_ingress_types::to_banking_packet_batch,
        solana_perf::test_tx::test_tx,
    };

    #[test]
    fn test_send_evicts_oldest_batch_when_full() {
        let (sender, receiver) = traced_channel(ChannelLabel::Dummy, 1, None);
        let first = to_banking_packet_batch(&vec![test_tx(); 4]);
        let second = to_banking_packet_batch(&vec![test_tx(); 2]);

        assert_eq!(sender.send(first, &None, &None).unwrap(), 0);
        assert_eq!(
            sender
                .send(BankingPacketBatch::clone(&second), &None, &None)
                .unwrap(),
            4
        );
        assert_eq!(sender.len(), 1);
        assert_eq!(receiver.try_recv().unwrap().len(), second.len());
        assert!(sender.is_empty());
    }
}
