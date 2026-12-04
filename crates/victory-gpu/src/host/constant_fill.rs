//! A private volatile descriptor names the submitted version of a constant.
//! Keep the guest address in the ordinary ordered step. A detached recording
//! needs an upload representation only if a CPU consumer path is selected.
use super::*;
use crate::descriptor::{self, PrivateConstant};

pub(crate) fn eligible(size: u32) -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    if !*ON.get_or_init(|| crate::switch::on("VICTORY_STAGE37_DEMAND_CONSTANTS"))
        || !(1..=65_536).contains(&size)
        || card_steps::stage() == 0
    {
        return false;
    }
    // A replay capture can inspect descriptors while the list is recorded.
    #[cfg(feature = "diagnostics")]
    if crate::replay::record::on() {
        return false;
    }
    true
}

pub(super) enum Destination {
    Mapped(usize, Option<card_steps::FillTo>),
    Private(PrivateConstant),
}

impl Destination {
    pub(super) fn can_run_on_card(&self) -> bool {
        !matches!(self, Self::Mapped(_, None))
    }

    pub(super) fn card_target(&self) -> Option<card_steps::FillTo> {
        match self {
            Self::Mapped(_, target) => target.clone(),
            Self::Private(slot) => Some(card_steps::FillTo::Slot(*slot)),
        }
    }
}

// The step index is scoped to one recording. Cache the allocation only.
// Its contents are filled anew at the original position on every CPU path.
pub(super) struct Upload {
    buffer: ID3D12Resource,
    gpu: u64,
    cpu: usize,
}

#[derive(Default)]
pub(super) struct Counts {
    gpu: u64,
    bytes_without_upload: u64,
    cpu: u64,
    allocated: u64,
    failed: u64,
}

static TOTAL: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
impl Counts {
    pub(super) fn gpu(&mut self, index: usize, len: usize, uploads: &ByCopy<Upload>) {
        self.gpu += 1;
        if !uploads.contains_key(&index) {
            self.bytes_without_upload += len.next_multiple_of(256) as u64;
        }
    }

    pub(super) fn finish(self) {
        if self.gpu + self.cpu == 0 {
            return;
        }
        for (total, count) in TOTAL.iter().zip([
            self.gpu,
            self.bytes_without_upload,
            self.cpu,
            self.allocated,
            self.failed,
        ]) {
            total.fetch_add(count, Ordering::Relaxed);
        }
    }
}

pub(super) fn line() {
    let [
        gpu_slots,
        gpu_bytes_without_upload,
        cpu_slots,
        upload_bytes_reserved,
        failed,
    ] = std::array::from_fn(|i| TOTAL[i].load(Ordering::Relaxed));
    if gpu_slots + cpu_slots != 0 {
        tracing::info!(
            gpu_slots,
            gpu_bytes_without_upload,
            cpu_slots,
            upload_bytes_reserved,
            failed,
            "stage37 private constant materialization (cumulative decisions and aligned bytes)"
        );
    }
}

pub(super) fn cpu_destination(
    list: &HostList,
    destination: &Destination,
    index: usize,
    len: usize,
    uploads: &mut ByCopy<Upload>,
    counts: &mut Counts,
) -> Option<usize> {
    let slot = match destination {
        Destination::Mapped(address, _) => return Some(*address),
        Destination::Private(slot) => *slot,
    };
    counts.cpu += 1;
    assert!(
        (1..=65_536).contains(&len),
        "private CBV exceeds the bounded scratch path"
    );
    let upload = match uploads.entry(index) {
        std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
        std::collections::hash_map::Entry::Vacant(entry) => {
            // Eligible constants fit one list scratch chunk. This bounded
            // allocation never enters scratch_alloc's large-buffer branch,
            // which would reacquire the deferred-step lock held by the caller.
            let Some((buffer, gpu, ptr)) = list.scratch_held(len as u64) else {
                counts.failed += 1;
                descriptor::clear_constant_slot(slot);
                return None;
            };
            counts.allocated += len.next_multiple_of(256) as u64;
            entry.insert(Upload {
                buffer,
                gpu,
                cpu: ptr as usize,
            })
        }
    };
    // The last execution may have bound GPU snapshot storage here. Restore
    // both CBV and raw twin before the CPU-filled version can be consumed.
    descriptor::constant_slot(slot, &upload.buffer, upload.gpu, len as u32);
    Some(upload.cpu)
}

#[cfg(test)]
#[test]
#[ignore = "needs D3D12 and a process with VICTORY_STAGE37_DEMAND_CONSTANTS=1 and VICTORY_CARD_STEPS=2"]
fn stage37_private_constants_only_materialize_the_selected_representation() {
    let host = host().expect("D3D12 device");
    assert!(eligible(384) && !eligible(0) && !eligible(65_537));
    crate::descriptor::with_test_private_constant(|slot| {
        let mut source = vec![0x3au8; 384];
        let list = host.new_list().unwrap();
        list.defer_constants(None, source.as_ptr(), source.len(), slot);
        assert!(list.deferred().private_uploads.is_empty());
        assert_eq!(list.scratch_kept(), 0);
        list.close();
        let (out, data) = host.shared_buffer(512).unwrap();
        let mut first_gpu = None;
        for &value in &[0x3a, 0xc5] {
            source.fill(value);
            host.execute(&[&list]);
            let d = list.deferred();
            assert_eq!(d.private_uploads.len(), 1);
            let upload = d.private_uploads.get(&0).unwrap();
            assert_eq!(*first_gpu.get_or_insert(upload.gpu), upload.gpu);
            let check = host.new_list().unwrap();
            unsafe {
                check.list.CopyBufferRegion(
                    &out,
                    0,
                    &upload.buffer,
                    upload.gpu - upload.buffer.GetGPUVirtualAddress(),
                    source.len() as u64,
                );
            }
            drop(d);
            check.close();
            host.execute(&[&check]);
            assert_eq!(
                unsafe { std::slice::from_raw_parts(data, source.len()) },
                source
            );
        }
        list.reset();
        assert!(list.deferred().private_uploads.is_empty());
    });
}
