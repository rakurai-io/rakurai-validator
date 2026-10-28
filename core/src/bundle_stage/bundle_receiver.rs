//! Receives verified bundles on a dedicated thread and runs [`BundleStorage::insert_bundle`] there
//! (sanitize, tip lookup, checks), writing the transactions straight into slots shared
//! with the bundle stage thread. Only the bundle's slot ids and metadata are sent on.

use {
    crate::{
        bundle_stage::{
            BundleExecutionStats,
            bundle_storage::{BundleStorage, BundleStorageError, BundleTransactionId},
        },
        packet_bundle::{BlockEngineBundleOptions, VerifiedPacketBundle},
    },
    ahash::HashSet,
    crossbeam_channel::{Receiver, RecvTimeoutError, Sender},
    solana_address::Address,
    solana_hash::Hash,
    solana_pubkey::Pubkey,
    solana_runtime::bank_forks::BankForks,
    solana_signature::Signature,
    std::{
        collections::HashMap,
        sync::{
            Arc, RwLock,
            atomic::{AtomicBool, Ordering},
        },
        thread::{Builder, JoinHandle},
        time::Duration,
    },
};

/// Same capacity as the verified bundle channel feeding the receive thread, so a stalled bundle
/// stage thread pushes back on the block engine stage.
pub(crate) const RECEIVED_BUNDLE_CHANNEL_SIZE: usize = 16_384;
/// How often an idle receive thread checks `exit`.
const RECV_TIMEOUT: Duration = Duration::from_millis(100);

/// A bundle the receive thread has inserted (or dropped).
pub(crate) struct ReceivedBundle {
    pub bundle_id: String,
    pub num_packets: usize,
    pub block_engine_options: BlockEngineBundleOptions,
    /// Lifecycle stats started on receive.
    pub stats: Option<BundleExecutionStats>,
    /// The inserted bundle (bidding not started yet), or why it was dropped.
    pub result: Result<BundleTransactionId, BundleStorageError>,
}

/// Spawns `solBundleRecv`. It stops on `exit`, when the verified bundle channel disconnects, or
/// when the bundle stage thread drops the received bundle channel.
#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_bundle_receiver(
    exit: Arc<AtomicBool>,
    bank_forks: Arc<RwLock<BankForks>>,
    bundle_receiver: Receiver<VerifiedPacketBundle>,
    mut bundle_storage: BundleStorage,
    received_sender: Sender<ReceivedBundle>,
    filter_keys: HashSet<Pubkey>,
    nonce_packets: Arc<RwLock<HashMap<(Address, Hash), (Signature, u64)>>>,
    nonce_packet_sender: Sender<Signature>,
) -> JoinHandle<()> {
    Builder::new()
        .name("solBundleRecv".to_string())
        .spawn(move || {
            // Stats live here only while a bundle is inserted, then go to the bundle stage thread.
            let mut bundle_id_to_stats = HashMap::new();
            while !exit.load(Ordering::Relaxed) {
                let bundle = match bundle_receiver.recv_timeout(RECV_TIMEOUT) {
                    Ok(bundle) => bundle,
                    Err(RecvTimeoutError::Timeout) => continue,
                    Err(RecvTimeoutError::Disconnected) => break,
                };
                // Banks are read once per burst of queued bundles.
                let (root_bank, working_bank) = {
                    let bank_forks = bank_forks.read().unwrap();
                    (bank_forks.root_bank(), bank_forks.working_bank())
                };
                for bundle in std::iter::once(bundle).chain(bundle_receiver.try_iter()) {
                    let bundle_id = bundle.bundle_id.clone();
                    let num_packets = bundle.batch().len();
                    let block_engine_options = *bundle.block_engine_options();
                    let result = bundle_storage
                        .insert_bundle(
                            bundle,
                            &root_bank,
                            &working_bank,
                            &filter_keys,
                            &nonce_packets,
                            &nonce_packet_sender,
                            &mut bundle_id_to_stats,
                        )
                        .map(|()| {
                            bundle_storage
                                .pop_inserted()
                                .expect("insert_bundle queued the bundle")
                        });
                    let received = ReceivedBundle {
                        stats: bundle_id_to_stats.remove(&bundle_id),
                        bundle_id,
                        num_packets,
                        block_engine_options,
                        result,
                    };
                    if received_sender.send(received).is_err() {
                        return;
                    }
                }
            }
        })
        .unwrap()
}
