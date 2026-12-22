//! Many scattered reads at once, through io_uring.

use io_uring::{opcode, types, IoUring};
use std::fs::File;
use std::os::fd::AsRawFd;

// Reads each thread keeps in flight.
const QD: usize = 128;
// Largest single read.
const MAX_RUN: u64 = 512 * 1024;

// Read every (offset, len) item and return f(bytes) per item, in input order (None where the read
// failed or came back short). Items are sorted by offset, split into contiguous chunks across
// `threads`, and each thread keeps QD io_uring reads in flight: deep queues are what hide
// cold random-read latency.
pub fn read_batch<T: Send>(
    file: &File,
    items: &[(u64, u32)],
    threads: usize,
    f: impl Fn(&[u8]) -> T + Sync,
) -> crate::Result<Vec<Option<T>>> {
    if items.is_empty() {
        return Ok(Vec::new());
    }
    let in_order = items.windows(2).all(|w| w[0].0 <= w[1].0);
    let mut order: Vec<u32> = Vec::new();
    let sorted: Vec<(u64, u32)> = if in_order {
        Vec::new()
    } else {
        order = (0..items.len() as u32).collect();
        order.sort_unstable_by_key(|&k| items[k as usize].0);
        order.iter().map(|&k| items[k as usize]).collect()
    };
    let sorted = if in_order { items } else { &sorted[..] };
    let chunk = sorted.len().div_ceil(threads.max(1)).max(1);
    let parts = std::thread::scope(|s| {
        let hs: Vec<_> = sorted
            .chunks(chunk)
            .map(|c| {
                let f = &f;
                s.spawn(move || read_chunk(file, c, f))
            })
            .collect();
        hs.into_iter().map(|h| h.join().unwrap()).collect::<Vec<_>>()
    });
    if in_order {
        let mut out = Vec::with_capacity(items.len());
        for part in parts {
            out.extend(part?);
        }
        return Ok(out);
    }
    let mut out: Vec<Option<T>> = (0..items.len()).map(|_| None).collect();
    let mut k = 0;
    for part in parts {
        for r in part? {
            out[order[k] as usize] = r;
            k += 1;
        }
    }
    Ok(out)
}

// One thread's share of read_batch. `c` is sorted by offset; physically contiguous items merge into
// one read up to MAX_RUN (reading across holes to merge more was slower).
fn read_chunk<T>(file: &File, c: &[(u64, u32)], f: &impl Fn(&[u8]) -> T) -> std::io::Result<Vec<Option<T>>> {
    let mut runs: Vec<(u64, u32, usize, usize)> = Vec::new(); // offset, len, items lo..hi
    let mut i = 0;
    while i < c.len() {
        let (start, lo) = (c[i].0, i);
        let mut end = start + c[i].1 as u64;
        i += 1;
        while i < c.len() && c[i].0 <= end && c[i].0 + c[i].1 as u64 - start <= MAX_RUN {
            end = end.max(c[i].0 + c[i].1 as u64);
            i += 1;
        }
        runs.push((start, (end - start) as u32, lo, i));
    }

    let mut out: Vec<Option<T>> = (0..c.len()).map(|_| None).collect();
    let qd = QD.min(runs.len());
    // Declared before the ring so the ring drops first: no in-flight read outlives its buffer.
    let mut bufs: Vec<Vec<u8>> = vec![Vec::new(); qd];
    let mut slot_run = vec![0usize; qd];
    let mut free: Vec<usize> = (0..qd).collect();
    let mut ring = IoUring::new(qd as u32)?;
    let fd = types::Fd(file.as_raw_fd());
    let (mut next, mut inflight) = (0usize, 0usize);
    loop {
        while next < runs.len() && !free.is_empty() {
            let slot = free.pop().unwrap();
            let (off, len, _, _) = runs[next];
            let buf = &mut bufs[slot];
            if buf.len() < len as usize {
                buf.resize(len as usize, 0);
            }
            let e = opcode::Read::new(fd, buf.as_mut_ptr(), len).offset(off).build().user_data(slot as u64);
            // SAFETY: bufs[slot] is not touched or resized until this slot's completion is reaped.
            while unsafe { ring.submission().push(&e) }.is_err() {
                ring.submit()?;
            }
            slot_run[slot] = next;
            next += 1;
            inflight += 1;
        }
        if inflight == 0 {
            break;
        }
        match ring.submit_and_wait(1) {
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            r => r?,
        };
        let done: Vec<(usize, i32)> =
            ring.completion().map(|e| (e.user_data() as usize, e.result())).collect();
        for (slot, res) in done {
            inflight -= 1;
            free.push(slot);
            if res <= 0 {
                continue;
            }
            let (start, _, lo, hi) = runs[slot_run[slot]];
            let data = &bufs[slot][..res as usize];
            for k in lo..hi {
                let so = (c[k].0 - start) as usize;
                let eo = so + c[k].1 as usize;
                if eo <= data.len() {
                    out[k] = Some(f(&data[so..eo]));
                }
            }
        }
    }
    Ok(out)
}
