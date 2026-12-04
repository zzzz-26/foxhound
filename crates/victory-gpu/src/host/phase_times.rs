//! Sparse, fence-retired timestamp samples for the compatibility work.
//! Unlike VICTORY_GPU_TIMING this neither splits a submission nor waits
//! for its timestamps. The ordinary card-plan retirement owns the sample.
use super::*;

const QUERIES:u32=6;
const MAX_SAMPLES:usize=32;
static POOL:Mutex<Vec<Sample>>=Mutex::new(Vec::new());
static MADE:std::sync::atomic::AtomicUsize=std::sync::atomic::AtomicUsize::new(0);
static NEXT:AtomicU64=AtomicU64::new(0);
static SUMS:Mutex<[Phase;5]>=Mutex::new([Phase {n:0,ns:0,max_ns:0};5]);
#[derive(Clone,Copy)]
struct Phase {n:u64,ns:u64,max_ns:u64}
impl Phase {
    fn add(&mut self,from:u64,to:u64,frequency:u64) {
        if from==0 || to<from || frequency==0 {return;}
        let ns=((to-from) as u128*1_000_000_000/u128::from(frequency)).min(u128::from(u64::MAX)) as u64;
        self.n+=1;
        self.ns=self.ns.saturating_add(ns);
        self.max_ns=self.max_ns.max(ns);
    }
}
pub(super) struct Sample {
    heap:ID3D12QueryHeap,
    back:ID3D12Resource,
    frequency:u64,
    sync:bool,
    check:bool,
    ordinary:bool,
    #[cfg(feature = "diagnostics")]
    capture:u64,
}
impl Drop for Sample {
    fn drop(&mut self) { MADE.fetch_sub(1, Ordering::Relaxed); }
}
fn rate()->u64 {
    static RATE:OnceLock<u64>=OnceLock::new();
    *RATE.get_or_init(|| if crate::switch::on("VICTORY_GPU_PHASE_TIMING") {
        std::env::var("VICTORY_GPU_PHASE_SAMPLE").ok().and_then(|v|v.parse::<u64>().ok()).unwrap_or(32).clamp(8,1024)
    } else {0})
}
pub(super) fn take(host:&Host)->Option<Sample> {
    let rate=rate();
    // Single drawing queue only. No comparisons between different clocks.
    #[cfg(feature = "diagnostics")]
    let capture = gpu_cost::request(gpu_cost::Source::Plan);
    #[cfg(not(feature = "diagnostics"))]
    let capture = 0u64;
    if (rate == 0 && capture == 0) || two_queues::on() { return None; }
    let ordinary = rate != 0 && NEXT.fetch_add(1, Ordering::Relaxed) % rate == 0;
    if !ordinary && capture == 0 { return None; }
    let pooled = POOL.lock().unwrap_or_else(|e| e.into_inner()).pop();
    let mut s = match pooled {
        Some(s) => s,
        None => {
            MADE.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| (n < MAX_SAMPLES).then_some(n + 1)).ok()?;
            make(host).or_else(|| { MADE.fetch_sub(1, Ordering::Relaxed); None })?
        }
    };
    s.sync = false;
    s.check = false;
    s.ordinary = ordinary;
    #[cfg(feature = "diagnostics")]
    {
        s.capture = capture;
        gpu_cost::issued(capture, gpu_cost::Source::Plan);
    }
    Some(s)
}
fn make(host:&Host)->Option<Sample> {
    let mut heap:Option<ID3D12QueryHeap>=None;
    let mut back:Option<ID3D12Resource>=None;
    let props=D3D12_HEAP_PROPERTIES {Type:D3D12_HEAP_TYPE_READBACK,..Default::default()};
    let desc=D3D12_RESOURCE_DESC {
        Dimension:D3D12_RESOURCE_DIMENSION_BUFFER,Width:u64::from(QUERIES)*8,
        Height:1,DepthOrArraySize:1,MipLevels:1,
        SampleDesc:DXGI_SAMPLE_DESC {Count:1,Quality:0},Layout:D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    // SAFETY: plain object creation; the query pool is held through its flight.
    unsafe {
        let frequency=host.queue.GetTimestampFrequency().ok()?;
        if frequency==0 {return None;}
        host.device.CreateQueryHeap(&D3D12_QUERY_HEAP_DESC {Type:D3D12_QUERY_HEAP_TYPE_TIMESTAMP,Count:QUERIES,NodeMask:0},&mut heap).ok()?;
        host.device.CreateCommittedResource(&props,D3D12_HEAP_FLAG_NONE,&desc,D3D12_RESOURCE_STATE_COPY_DEST,None,&mut back).ok()?;
        Some(Sample {heap:heap?,back:back?,frequency,sync:false,check:false,ordinary:false,
            #[cfg(feature = "diagnostics")] capture:0})
    }
}
impl Sample {
    pub(super) fn stamp(&self,list:&ID3D12GraphicsCommandList,at:u32) {
        // SAFETY: the sample's unique live heap and an open direct list.
        unsafe {list.EndQuery(&self.heap,D3D12_QUERY_TYPE_TIMESTAMP,at);}
    }
    pub(super) fn begin_sync(&mut self,list:&ID3D12GraphicsCommandList) {self.sync=true;self.stamp(list,0);}
    pub(super) fn end_sync(&self,list:&ID3D12GraphicsCommandList) {self.stamp(list,2);self.resolve(list,0);}
    pub(super) fn begin_check(&mut self,list:&ID3D12GraphicsCommandList) {self.check=true;self.stamp(list,3);}
    pub(super) fn end_check(&self,list:&ID3D12GraphicsCommandList) {self.stamp(list,5);self.resolve(list,3);}
    fn resolve(&self,list:&ID3D12GraphicsCommandList,first:u32) {
        // SAFETY: three ended queries and their separate 24-byte output range.
        unsafe {list.ResolveQueryData(&self.heap,D3D12_QUERY_TYPE_TIMESTAMP,first,3,&self.back,u64::from(first)*8);}
    }
}
pub(super) fn done(s:Sample) {
    // Called only through card_done, after the ordinary flight fence.
    let mut data=std::ptr::null_mut();
    let range=D3D12_RANGE {Begin:0,End:QUERIES as usize*8};
    let no_write=D3D12_RANGE {Begin:0,End:0};
    let mut ticks = [0u64; QUERIES as usize];
    // Read only ranges resolved by this plan. A recycled sample can hold a
    // valid-looking timestamp from a different plan in its unused half.
    let read = unsafe {
        if s.back.Map(0, Some(&range), Some(&mut data)).is_ok() {
            if s.sync { std::ptr::copy_nonoverlapping(data.cast::<u64>(), ticks.as_mut_ptr(), 3); }
            if s.check { std::ptr::copy_nonoverlapping(data.cast::<u64>().add(3), ticks.as_mut_ptr().add(3), 3); }
            s.back.Unmap(0, Some(&no_write));
            true
        } else { false }
    };
    let [a,b,c,d,e,f] = ticks;
    if read && s.ordinary {
        let mut sums = SUMS.lock().unwrap_or_else(|e| e.into_inner());
        if s.sync { sums[0].add(a,b,s.frequency); sums[1].add(b,c,s.frequency); }
        if s.check { sums[2].add(d,e,s.frequency); sums[3].add(e,f,s.frequency); }
        if s.sync && s.check { sums[4].add(c,d,s.frequency); }
    }
    #[cfg(feature = "diagnostics")]
    if s.capture != 0 {
        use gpu_cost::Category::*;
        let pairs = [(Upload,a,b),(Rehash,b,c),(Compare,d,e),(Publish,e,f)];
        let selected = &pairs[if s.sync {0} else {2} .. if s.check {4} else {2}];
        gpu_cost::retired(s.capture, gpu_cost::Source::Plan, read, selected);
    }
    POOL.lock().unwrap_or_else(|e|e.into_inner()).push(s);
}
pub(super) fn line() {
    if rate()==0 {return;}
    let sums=std::mem::replace(&mut *SUMS.lock().unwrap_or_else(|e|e.into_inner()),[Phase{n:0,ns:0,max_ns:0};5]);
    for (kind,p) in ["upload_and_setup","rehash","compare_and_barrier","result_publication","between_sync_and_compare"].into_iter().zip(sums) {
        if p.n!=0 {tracing::info!(kind,samples=p.n,mean_ms=p.ns as f64/p.n as f64/1e6,max_ms=p.max_ns as f64/1e6,"stage18 sampled GPU phase time");}
    }
}
#[cfg(test)]
#[test]
fn stage18_timestamp_math() {
    let mut p=Phase{n:0,ns:0,max_ns:0};
    p.add(0,10,1000);p.add(20,10,1000);p.add(10,20,0);
    assert_eq!(p.n,0);
    p.add(10,20,1000);p.add(20,40,1000);
    assert_eq!((p.n,p.ns,p.max_ns),(2,30_000_000,20_000_000));
}
